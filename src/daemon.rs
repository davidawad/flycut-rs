//! Daemon event loop: control socket, clipboard capture, bezel, tray, and paste.
//!
//! All history and bezel state lives on the daemon thread. Other threads (the
//! socket listener, clipboard watcher, Wayland frontend, and tray) only send
//! [`Event`]s into it, so every state change happens in one place.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

use flycut_core::{
    api::{Response as ApiResponse, API_VERSION},
    bezel::{Bezel, Effect, Input, State, Step},
    config::Config,
    events::{EventLog, MAX_PAGE},
    history::History,
    hooks::{apply_hooks, entry_view, HookEvent, HookOutcome},
    input::DepressedKeys,
    paste::{PasteContent, PasteOutput, RecordStore},
    providers::ProviderCache,
    registry::Platform,
    stats::{StatsEvent, StatsStore},
};
use flycut_linux::{
    backend::Backend,
    clipboard::{ClipboardEvent, ClipboardHandle},
    frontend::{Command, FrontendHandle as WaylandFrontendHandle},
    tray::{TrayAction, TrayHandle},
    KeyReport,
};

use crate::live_glue::LiveBezel;
use serde_json::{json, Value};

type DaemonResult<T> = Result<T, Box<dyn std::error::Error>>;

/// Something the daemon thread must react to.
enum Event {
    /// A control-socket request and the channel that carries its one-line reply.
    Control {
        request: Value,
        reply: Sender<Value>,
    },
    /// Register a copy/paste event stream for a versioned API connection.
    Subscribe {
        events: Sender<Value>,
        reply: Sender<Value>,
        cursor: Option<String>,
    },
    /// New clipboard text from another application.
    Clipboard(String),
    /// New clipboard image from another application.
    Image { mime: String, bytes: Vec<u8> },
    /// Opaque non-text clipboard representation from a Wayland data offer.
    Representation { mime: String, bytes: Vec<u8> },
    /// Files copied from a Linux file manager as a URI list.
    Files(String),
    /// Clipboard item explicitly marked sensitive; hooks receive metadata only.
    SecretHint,
    /// Copy hook result ready to record on the daemon thread.
    ClipboardPrepared {
        text: String,
        source_app: Option<String>,
        window_class: Option<String>,
    },
    /// Pre-paste hook result ready to dispatch.
    PastePrepared {
        index: usize,
        text: Option<String>,
        mode: String,
    },
    /// A key or modifier release while the bezel has keyboard focus.
    Input(Input),
    /// A raw key transition for live modifier tracking while the bezel is mapped.
    Key(KeyReport),
    /// The configured global X11 shortcut was pressed.
    Activate,
    /// A tray menu activation.
    Tray(TrayAction),
}

/// Whether the daemon keeps running after an event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Flow {
    Continue,
    Quit,
}

pub(crate) fn daemon() -> DaemonResult<()> {
    let loaded = crate::load_config();
    let config: Config = loaded.as_ref().cloned().unwrap_or_default();
    // A previous daemon may have exited while its temporary keybinding map was active.
    set_hyprland_submap(&config, false);
    crate::init_logging(&config.log);
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        "flycut-rs daemon starting"
    );
    if let Err(error) = &loaded {
        tracing::warn!(%error, "config file unreadable; using defaults");
    }

    let socket = crate::socket_path();
    if let Some(parent) = socket.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if socket.exists() {
        std::fs::remove_file(&socket)?;
    }
    let listener = UnixListener::bind(&socket)?;
    tracing::info!(socket = %socket.display(), "control daemon listening");
    let history = crate::load_history()?;
    tracing::info!(entries = history.entries().len(), "history loaded");
    let backend = flycut_linux::backend::detect(&config.linux.backend)?;
    tracing::info!(?backend, "selected Linux desktop backend");

    let (events, inbox) = mpsc::channel();
    spawn_listener(listener, events.clone());
    crate::http_api::start(&config.api.http, &config.mcp);
    let frontend = start_capture(backend, &config, &events);
    if let Some(frontend) = &frontend {
        start_theme(&config, frontend.clone());
    }
    let tray = start_tray(&history, &config, &events);
    let stats = if config.stats.enabled {
        crate::load_stats()?
    } else {
        StatsStore::default()
    };

    // Live modifiers need key transitions, which only the Wayland layer-shell
    // and X11 frontends deliver.
    let live_backend = match &frontend {
        Some(FrontendHandle::Wayland(_)) => Some("wayland"),
        Some(FrontendHandle::X11(_)) => Some("x11"),
        None => None,
    };
    let live = live_backend.and_then(|name| {
        crate::live_glue::start(&config, Platform::Linux, name)
            .map(|live| LiveBezel::new(live, DepressedKeys::default(), name))
    });
    if config.modifiers.enabled && live_backend.is_none() {
        tracing::warn!(
            ?backend,
            "live paste modifiers need the Wayland layer-shell or X11 frontend"
        );
    }

    let mut records = crate::live_glue::record_store();
    crate::live_glue::prune_records(&mut records, &history);
    let mut daemon = Daemon {
        live,
        records,
        bezel: Bezel::new(config.bezel.wraparound)
            .with_unheld(config.bezel.unheld)
            .with_stealth(config.bezel.stealth),
        backend,
        config,
        history,
        stats,
        events,
        frontend,
        tray,
        subscribers: Vec::new(),
        event_log: EventLog::default(),
        provider_cache: ProviderCache::default(),
    };
    daemon.event_log.seed(daemon.history.entries());
    for event in inbox {
        if daemon.handle(event)? == Flow::Quit {
            break;
        }
    }
    set_hyprland_submap(&daemon.config, false);
    let _ = std::fs::remove_file(&socket);
    Ok(())
}

/// Start Wayland data-control capture and the frontend, or fall back to polling.
fn start_capture(
    backend: Backend,
    config: &Config,
    events: &Sender<Event>,
) -> Option<FrontendHandle> {
    if backend == Backend::Wayland {
        let sender = events.clone();
        let watcher = flycut_linux::clipboard::spawn_watcher(move |event| match event {
            ClipboardEvent::NewText(text) => {
                let _ = sender.send(Event::Clipboard(text));
            }
            ClipboardEvent::NewImage { mime, bytes } => {
                let _ = sender.send(Event::Image { mime, bytes });
            }
            ClipboardEvent::NewRepresentation { mime, bytes } => {
                let _ = sender.send(Event::Representation { mime, bytes });
            }
            ClipboardEvent::NewFiles(uris) => {
                let _ = sender.send(Event::Files(uris));
            }
            ClipboardEvent::SecretHint => {
                let _ = sender.send(Event::SecretHint);
            }
            _ => {}
        });
        match watcher {
            Ok(clipboard) => {
                tracing::info!("Wayland data-control clipboard watcher running");
                return start_wayland_frontend(config, clipboard, events);
            }
            Err(error) => {
                tracing::warn!(%error, "data-control unavailable; polling wl-paste instead");
            }
        }
    }
    if backend == Backend::X11 {
        let activate = events.clone();
        let input_sender = events.clone();
        let clipboard = events.clone();
        let keys = events.clone();
        match flycut_x11::spawn_with_keys(
            config,
            move || {
                let _ = activate.send(Event::Activate);
            },
            move |bezel_input| {
                let _ = input_sender.send(Event::Input(bezel_input));
            },
            move |text| {
                let _ = clipboard.send(Event::Clipboard(text));
            },
            move |report| {
                let _ = keys.send(Event::Key(report));
            },
        ) {
            Ok(frontend) => {
                tracing::info!("X11 frontend, clipboard watcher, and global shortcut running");
                return Some(FrontendHandle::X11(frontend));
            }
            Err(error) => tracing::warn!(%error, "X11 frontend unavailable; polling xclip instead"),
        }
    }
    spawn_polling_watcher(backend, config.images.clone(), events.clone());
    None
}

fn start_wayland_frontend(
    config: &Config,
    clipboard: ClipboardHandle,
    events: &Sender<Event>,
) -> Option<FrontendHandle> {
    let sender = events.clone();
    let keys = events.clone();
    match flycut_linux::frontend::spawn_with_keys(
        config,
        clipboard,
        move |input| {
            let _ = sender.send(Event::Input(input));
        },
        move |report| {
            let _ = keys.send(Event::Key(report));
        },
    ) {
        Ok(frontend) => {
            tracing::info!("Wayland layer-shell frontend running");
            Some(FrontendHandle::Wayland(frontend))
        }
        Err(error) => {
            tracing::warn!(%error, "Wayland frontend unavailable; bezel is control-only");
            None
        }
    }
}

/// Forward live theme changes to the frontend.
fn start_theme(config: &Config, frontend: FrontendHandle) {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    match flycut_linux::theme_watch::watch(home, &config.bezel) {
        Ok(themes) => {
            std::thread::spawn(move || {
                for theme in themes {
                    tracing::info!(source = theme.source, appearance = ?theme.appearance, "theme changed");
                    if frontend.send(Command::Theme(theme)).is_err() {
                        break;
                    }
                }
            });
        }
        Err(error) => tracing::warn!(%error, "theme watcher unavailable"),
    }
}

fn start_tray(history: &History, config: &Config, events: &Sender<Event>) -> Option<TrayHandle> {
    let (actions, requests) = mpsc::channel();
    match flycut_linux::tray::start_tray(history, config, actions) {
        Ok(handle) => {
            let sender = events.clone();
            std::thread::spawn(move || {
                for action in requests {
                    if sender.send(Event::Tray(action)).is_err() {
                        break;
                    }
                }
            });
            tracing::info!("tray icon running");
            Some(handle)
        }
        Err(error) => {
            tracing::warn!(%error, "tray unavailable (no session bus)");
            None
        }
    }
}

fn spawn_listener(listener: UnixListener, events: Sender<Event>) {
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            match connection {
                Ok(stream) => {
                    if let Err(error) = serve(stream, &events) {
                        tracing::debug!(%error, "control connection failed");
                    }
                }
                Err(error) => tracing::warn!(%error, "control socket accept failed"),
            }
        }
    });
}

fn serve(mut stream: UnixStream, events: &Sender<Event>) -> DaemonResult<()> {
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line)?;
    let request: Value = serde_json::from_str(&line)?;
    if request.get("version").is_some() {
        let api = flycut_core::service::parse_value(request.clone());
        if let Some(api) = api.ok().filter(|api| api.method == "events.subscribe") {
            let (reply, response) = mpsc::channel();
            let (event_sender, event_receiver) = mpsc::channel();
            events.send(Event::Subscribe {
                events: event_sender,
                reply,
                cursor: api.params["cursor"].as_str().map(str::to_owned),
            })?;
            let first = response.recv()?;
            writeln!(stream, "{first}")?;
            if first.get("error").is_some() {
                return Ok(());
            }
            for event in event_receiver {
                writeln!(stream, "{event}")?;
            }
            return Ok(());
        }
    }
    let (reply, response) = mpsc::channel();
    events.send(Event::Control { request, reply })?;
    writeln!(stream, "{}", response.recv()?)?;
    Ok(())
}

/// Poll `wl-paste`/`xclip` for sessions without the data-control protocol.
fn spawn_polling_watcher(
    backend: Backend,
    images: flycut_core::config::ImagesConfig,
    events: Sender<Event>,
) {
    std::thread::spawn(move || {
        let mut previous = None;
        let mut previous_image = None;
        loop {
            let has_text = match flycut_linux::backend::read_clipboard(backend) {
                Ok(text) if !text.is_empty() => {
                    previous_image = None;
                    if previous.as_deref() != Some(text.as_str()) {
                        previous = Some(text.clone());
                        if events.send(Event::Clipboard(text)).is_err() {
                            return;
                        }
                    }
                    true
                }
                Ok(text) => {
                    previous = Some(text);
                    false
                }
                Err(error) => {
                    tracing::debug!(%error, "clipboard text read failed");
                    false
                }
            };
            if !has_text && images.enabled {
                if let Some((mime, bytes)) = read_clipboard_image(backend, &images) {
                    let digest = {
                        use std::hash::{Hash, Hasher};
                        let mut hasher = std::collections::hash_map::DefaultHasher::new();
                        bytes.hash(&mut hasher);
                        hasher.finish()
                    };
                    if Some(digest) != previous_image {
                        previous_image = Some(digest);
                        if events.send(Event::Image { mime, bytes }).is_err() {
                            return;
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(750));
        }
    });
}

fn read_clipboard_image(
    backend: Backend,
    config: &flycut_core::config::ImagesConfig,
) -> Option<(String, Vec<u8>)> {
    for mime in ["image/png", "image/jpeg", "image/tiff", "image/bmp"] {
        if !config.accepts_mime(mime) {
            continue;
        }
        let result = match backend {
            Backend::Wayland | Backend::Gnome => std::process::Command::new("wl-paste")
                .args(["--no-newline", "--type", mime])
                .output(),
            Backend::X11 => std::process::Command::new("xclip")
                .args(["-selection", "clipboard", "-o", "-target", mime])
                .output(),
        };
        if let Ok(output) = result {
            if output.status.success()
                && !output.stdout.is_empty()
                && output.stdout.len() <= config.max_bytes
            {
                return Some((mime.to_owned(), output.stdout));
            }
        }
    }
    None
}

struct Daemon {
    config: Config,
    backend: Backend,
    history: History,
    stats: StatsStore,
    bezel: Bezel,
    frontend: Option<FrontendHandle>,
    tray: Option<TrayHandle>,
    events: Sender<Event>,
    subscribers: Vec<Sender<Value>>,
    event_log: EventLog,
    provider_cache: ProviderCache,
    live: Option<LiveBezel<DepressedKeys>>,
    records: RecordStore,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

fn api_index(params: &Value) -> DaemonResult<usize> {
    let index = params["index"]
        .as_u64()
        .ok_or("non-negative index is required")?;
    Ok(usize::try_from(index)?)
}

fn run_clipboard_writer(program: &str, text: &str) -> DaemonResult<bool> {
    use std::io::Write as _;
    let mut child = std::process::Command::new(program)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }
    Ok(child.wait()?.success())
}

fn prepare_image_paste(
    config: &Config,
    image: flycut_core::history::ImageEntry,
) -> DaemonResult<Option<(String, Vec<u8>)>> {
    let store = flycut_core::image_store::ImageStore::new(crate::data_dir().join("images"));
    let bytes = store.get(&image)?;
    let outcome = flycut_core::transforms::apply_entry_hooks(
        config,
        HookEvent::PrePaste,
        flycut_core::transforms::TransformEntry {
            kind: "image".into(),
            mime: Some(image.mime.clone()),
            bytes: Some(bytes),
            ..Default::default()
        },
        None,
        None,
    );
    let flycut_core::transforms::TransformOutcome::Keep(entry) = outcome else {
        return Ok(None);
    };
    let mut entry = entry;
    if config.transforms.pipeline_on_paste {
        let outcome = flycut_core::transforms::apply_entry_pipeline(
            config,
            entry,
            &config.transforms.paste_pipeline,
            None,
            None,
        );
        let flycut_core::transforms::TransformOutcome::Keep(updated) = outcome else {
            return Ok(None);
        };
        entry = updated;
    }
    Ok(Some((
        entry.mime.unwrap_or(image.mime),
        entry.bytes.unwrap_or_default(),
    )))
}

fn run_post_paste_hook(config: Config, text: String, image: Option<(String, Vec<u8>)>) {
    if let Some((mime, bytes)) = image {
        let _ = flycut_core::transforms::apply_entry_hooks(
            &config,
            HookEvent::PostPaste,
            flycut_core::transforms::TransformEntry {
                kind: "image".into(),
                mime: Some(mime),
                bytes: Some(bytes),
                ..Default::default()
            },
            None,
            None,
        );
    } else {
        std::thread::spawn(move || {
            let view = flycut_core::hooks::HookEntry {
                text: &text,
                mime: Some("text/plain"),
                image_ref: None,
                source_app: None,
                window_class: None,
                secret_hint: false,
            };
            let _ = apply_hooks(&config, HookEvent::PostPaste, &view);
        });
    }
}

fn run_image_clipboard_writer(program: &str, mime: &str, bytes: &[u8]) -> DaemonResult<bool> {
    use std::io::Write as _;
    let mut command = std::process::Command::new(program);
    if program == "wl-copy" {
        command.args(["--type", mime]);
    } else {
        command.args(["-selection", "clipboard", "-target", mime, "-i"]);
    }
    let mut child = command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(bytes)?;
    }
    Ok(child.wait()?.success())
}

fn path_to_file_uri(path: &str) -> String {
    let encoded = path
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' | b':' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect::<String>();
    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

fn file_paths_uri_list(paths: &[String]) -> String {
    paths.iter().fold(String::new(), |mut list, path| {
        list.push_str(&path_to_file_uri(path));
        list.push_str("\r\n");
        list
    })
}

fn set_entry_clipboard_payload(
    backend: Backend,
    file: Option<flycut_core::history::FileEntry>,
    representation: Option<flycut_core::file_store::RepresentationEntry>,
    image: Option<flycut_core::history::ImageEntry>,
) -> DaemonResult<bool> {
    let writer = match backend {
        Backend::Wayland | Backend::Gnome => "wl-copy",
        Backend::X11 => "xclip",
    };
    if let Some(representation) = representation {
        let store = flycut_core::file_store::RepresentationStore::new(
            crate::data_dir().join("representations"),
        );
        let bytes = store.get(&representation)?;
        return run_image_clipboard_writer(writer, &representation.mime, &bytes);
    }
    if let Some(file) = file {
        let uri_list = file_paths_uri_list(&file.paths);
        return run_image_clipboard_writer(writer, "text/uri-list", uri_list.as_bytes());
    }
    if let Some(image) = image {
        let store = flycut_core::image_store::ImageStore::new(crate::data_dir().join("images"));
        let bytes = store.get(&image)?;
        return run_image_clipboard_writer(writer, &image.mime, &bytes);
    }
    Ok(false)
}

fn unix_time_ms() -> DaemonResult<u64> {
    Ok(u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis(),
    )?)
}

#[derive(Clone)]
enum FrontendHandle {
    Wayland(WaylandFrontendHandle),
    X11(flycut_x11::FrontendHandle),
}

impl FrontendHandle {
    fn send(&self, command: Command) -> Result<(), String> {
        match (self, command) {
            (Self::Wayland(frontend), command) => {
                frontend.send(command).map_err(|error| error.to_string())
            }
            (
                Self::X11(frontend),
                Command::Show {
                    entries,
                    selected,
                    sticky,
                },
            ) => frontend
                .send(flycut_x11::Command::Show {
                    entries,
                    selected,
                    sticky,
                })
                .map_err(|error| error.to_string()),
            (Self::X11(frontend), Command::Hide) => frontend
                .send(flycut_x11::Command::Hide)
                .map_err(|error| error.to_string()),
            (
                Self::X11(frontend),
                Command::PasteChord {
                    chord,
                    settle_delay,
                },
            ) => frontend
                .send(flycut_x11::Command::PasteChord {
                    chord,
                    settle_delay,
                })
                .map_err(|error| error.to_string()),
            (Self::X11(frontend), Command::Theme(theme)) => frontend
                .send(flycut_x11::Command::Theme(theme))
                .map_err(|error| error.to_string()),
            (
                Self::X11(frontend),
                Command::Paste {
                    text,
                    chord,
                    settle_delay,
                    primary,
                },
            ) => frontend
                .send(flycut_x11::Command::Paste {
                    text,
                    chord,
                    settle_delay,
                    primary,
                })
                .map_err(|error| error.to_string()),
        }
    }
}

impl Daemon {
    fn enqueue_secret_hint(&self) {
        let config = self.config.clone();
        std::thread::spawn(move || {
            let entry = flycut_core::hooks::HookEntry {
                text: "",
                mime: None,
                image_ref: None,
                source_app: None,
                window_class: None,
                secret_hint: true,
            };
            let _ = apply_hooks(&config, HookEvent::ContentMatch, &entry);
        });
    }

    fn enqueue_capture(&self, text: String) {
        let config = self.config.clone();
        let sender = self.events.clone();
        let backend = self.backend;
        std::thread::spawn(move || {
            let window = if backend == Backend::X11 {
                flycut_x11::active_window()
            } else {
                flycut_linux::hyprland_active_window().unwrap_or_default()
            };
            let source_app = (!window.class.is_empty()).then(|| window.class.clone());
            let window_class = source_app.clone();
            let view = flycut_core::hooks::HookEntry {
                text: &text,
                mime: Some("text/plain"),
                image_ref: None,
                source_app: source_app.as_deref(),
                window_class: window_class.as_deref(),
                secret_hint: false,
            };
            if let HookOutcome::Keep(text) = apply_hooks(&config, HookEvent::PreCopy, &view) {
                let _ = sender.send(Event::ClipboardPrepared {
                    text,
                    source_app,
                    window_class,
                });
            }
        });
    }

    fn handle(&mut self, event: Event) -> DaemonResult<Flow> {
        match event {
            Event::Control { request, reply } => {
                if request.get("version").is_some() {
                    let context = crate::service_context(&self.config);
                    let config = self.config.clone();
                    let result = flycut_core::service::handle_value_with(
                        &context,
                        &config,
                        request,
                        |method, params| self.api(method, params),
                    );
                    let _ = reply.send(result);
                    return Ok(Flow::Continue);
                }
                let action = request["action"].as_str().unwrap_or("help").to_owned();
                tracing::debug!(action, "control request received");
                let result = self
                    .control(&action, &request["payload"])
                    .unwrap_or_else(|error| json!({"error": error.to_string()}));
                let _ = reply.send(result);
            }
            Event::Subscribe {
                events,
                reply,
                cursor,
            } => self.subscribe(events, &reply, cursor.as_deref()),
            Event::Clipboard(text) => {
                self.enqueue_capture(text);
            }
            Event::Image { mime, bytes } => {
                self.capture_linux_image(&mime, &bytes)?;
            }
            Event::Representation { mime, bytes } => {
                self.capture_linux_representation(&mime, &bytes)?;
            }
            Event::Files(uris) => {
                self.capture_linux_files(&uris)?;
            }
            Event::SecretHint => self.enqueue_secret_hint(),
            Event::ClipboardPrepared {
                text,
                source_app,
                window_class,
            } => {
                self.capture(text, source_app, window_class)?;
            }
            Event::PastePrepared {
                index,
                text: Some(text),
                mode,
            } => {
                self.paste_ready(index, text, &mode, None)?;
            }
            Event::PastePrepared { text: None, .. } => {}
            Event::Input(input) => {
                self.input(input)?;
            }
            Event::Key(report) => self.live_key(report),
            Event::Activate => {
                let effect = self.bezel.show_step(
                    self.history.entries().len(),
                    self.config.bezel.sticky,
                    Step::Older,
                );
                self.apply(effect)?;
            }
            Event::Tray(TrayAction::Paste(text)) => {
                if let Some(index) = self.history.entries().iter().position(|e| e.text == text) {
                    self.paste(index, "tray");
                }
            }
            Event::Tray(TrayAction::ClearHistory) => self.clear()?,
            Event::Tray(TrayAction::Quit) => return Ok(Flow::Quit),
        }
        Ok(Flow::Continue)
    }

    fn control(&mut self, action: &str, payload: &Value) -> DaemonResult<Value> {
        Ok(match action {
            "capture" => {
                let text = payload["text"].as_str().unwrap_or_default().to_owned();
                self.enqueue_capture(text);
                json!({"queued": true})
            }
            "history" => json!({"entries": self.history.entries()}),
            "clear" => {
                self.clear()?;
                json!({"cleared": true})
            }
            "show" | "prev" => {
                let reverse = action == "prev" || payload["reverse"].as_bool() == Some(true);
                let step = if reverse { Step::Newer } else { Step::Older };
                let effect = self.bezel.show_step(
                    self.history.entries().len(),
                    self.config.bezel.sticky,
                    step,
                );
                self.apply(effect)?
            }
            "hide" | "cancel" => {
                let effect = self.bezel.hide();
                self.apply(effect)?
            }
            "next" => self.input(Input::Older)?,
            "previous" => self.input(Input::Newer)?,
            "home" => self.input(Input::Home)?,
            "end" => self.input(Input::End)?,
            "number" => {
                let position = usize::try_from(payload["index"].as_u64().unwrap_or_default())?;
                self.input(Input::Number(position))?
            }
            "delete" => self.input(Input::Delete)?,
            "paste" => self.input(Input::Commit)?,
            "paste_record" => json!({
                "enabled": self.live.is_some(),
                "record": self.live.as_ref().and_then(|live| live.last_paste.as_ref()),
            }),
            "favorite" => {
                let index = usize::try_from(payload["index"].as_u64().unwrap_or_default())?;
                let favorite = self
                    .history
                    .entries()
                    .get(index)
                    .is_some_and(|entry| !entry.favorite);
                let updated = self.history.set_favorite(index, favorite);
                self.history_changed()?;
                json!({"updated": updated, "favorite": favorite})
            }
            _ => json!({"error": "unknown action"}),
        })
    }

    #[expect(clippy::too_many_lines, reason = "one match arm per API method")]
    fn api(&mut self, method: &str, params: &Value) -> DaemonResult<Value> {
        if let Some(result) = self.records.serve(method, params, now_ms()) {
            return Ok(result?);
        }
        Ok(match method {
            "history.list" | "mcp.resources.recent" => {
                let default_limit = if method == "history.list" { 100 } else { 20 };
                let limit = params["limit"].as_u64().unwrap_or(default_limit).min(500) as usize;
                let favorites_only = params["favorites_only"].as_bool().unwrap_or(false);
                let entries: Vec<_> = self
                    .history
                    .entries()
                    .iter()
                    .filter(|entry| !favorites_only || entry.favorite)
                    .take(limit)
                    .collect();
                json!({"entries": entries})
            }
            "history.search" => {
                let query = params["query"].as_str().unwrap_or_default().to_lowercase();
                let limit = params["limit"].as_u64().unwrap_or(100).min(500) as usize;
                let entries: Vec<_> = self
                    .history
                    .entries()
                    .iter()
                    .filter(|entry| entry.text.to_lowercase().contains(&query))
                    .take(limit)
                    .collect();
                json!({"entries": entries})
            }
            "history.get" => {
                let index = api_index(params)?;
                let Some(entry) = self.history.entries().get(index) else {
                    return Err("history index out of range".into());
                };
                let image_base64 = entry
                    .image
                    .as_ref()
                    .map(|image| {
                        flycut_core::image_store::ImageStore::new(crate::data_dir().join("images"))
                            .get(image)
                            .map(|bytes| {
                                base64::Engine::encode(
                                    &base64::engine::general_purpose::STANDARD,
                                    bytes,
                                )
                            })
                    })
                    .transpose()?;
                json!({"entry": entry, "image_base64": image_base64})
            }
            "history.delete" => {
                let index = api_index(params)?;
                let removed = self.history.remove(index).is_some();
                if removed {
                    self.history_changed()?;
                }
                json!({"deleted": removed})
            }
            "history.favorite" => {
                let index = api_index(params)?;
                let favorite = params["favorite"].as_bool().unwrap_or_else(|| {
                    self.history
                        .entries()
                        .get(index)
                        .is_some_and(|entry| !entry.favorite)
                });
                let updated = self.history.set_favorite(index, favorite);
                if updated {
                    self.history_changed()?;
                }
                json!({"updated": updated, "favorite": favorite})
            }
            "history.clear" => {
                self.clear()?;
                json!({"cleared": true})
            }
            "stats.get" | "history.stats" => {
                let entries = self.history.entries();
                let mut summary = self.stats.snapshot(entries.len());
                summary["entries"] = json!(entries.len());
                summary["favorites"] = json!(entries.iter().filter(|entry| entry.favorite).count());
                summary["text_bytes"] =
                    json!(entries.iter().map(|entry| entry.text.len()).sum::<usize>());
                summary
            }
            "stats.reset" => {
                self.stats.reset();
                if self.config.stats.enabled {
                    crate::persist_stats(&self.stats)?;
                }
                json!({"reset": true})
            }
            "clipboard.get" => json!({"entry": self.history.entries().first()}),
            "clipboard.set" | "copy" => {
                let Some(text) = params["text"].as_str() else {
                    return Err("text is required".into());
                };
                let copied = match self.backend {
                    Backend::Wayland | Backend::Gnome => run_clipboard_writer("wl-copy", text)?,
                    Backend::X11 => run_clipboard_writer("xclip", text)?,
                };
                if copied {
                    self.capture(text.to_owned(), None, None)?;
                }
                json!({"copied": copied})
            }
            "paste.entry" | "paste" => self.paste(api_index(params)?, "hotkey"),
            "events.since" => self.event_log.since_params(params)?,
            "bezel.state" => {
                crate::live_glue::bezel_state(self.bezel.state(), &self.history, self.live.as_ref())
            }
            _ => return Err(format!("unknown API method: {method}").into()),
        })
    }

    /// Register a subscriber, first replaying retained events after `cursor`.
    ///
    /// Replay and registration happen together on the daemon thread, so a
    /// resumed stream has no duplicate or skipped sequence numbers.
    fn subscribe(&mut self, events: Sender<Value>, reply: &Sender<Value>, cursor: Option<&str>) {
        let mut backlog = Vec::new();
        if let Some(mut cursor) = cursor.map(str::to_owned) {
            loop {
                match self.event_log.since(Some(&cursor), MAX_PAGE) {
                    Ok(batch) => {
                        backlog.extend(batch.events);
                        cursor = batch.cursor;
                        if !batch.more {
                            break;
                        }
                    }
                    Err(error) => {
                        let response = ApiResponse::error(None, error);
                        let _ = reply.send(serde_json::to_value(response).unwrap_or_default());
                        return;
                    }
                }
            }
        }
        let _ = reply.send(json!({
            "version": API_VERSION,
            "result": {"subscribed": true, "cursor": self.event_log.head_cursor()},
        }));
        for event in backlog {
            if events
                .send(serde_json::to_value(event).unwrap_or_default())
                .is_err()
            {
                return;
            }
        }
        self.subscribers.push(events);
    }

    /// Append history diffs (and a paste record) to the event log and fan them out.
    fn broadcast(&mut self, event: &str, index: usize) {
        let now = now_ms();
        let mut fresh = self.event_log.observe(self.history.entries(), now);
        if event == "paste" {
            let position = if self.config.history.paste_moves_to_top {
                0
            } else {
                index
            };
            if let Some(entry) = self.history.entries().get(position) {
                fresh.push(self.event_log.record_paste(entry, position, now));
            }
        }
        self.publish(&fresh);
    }

    fn publish(&mut self, fresh: &[flycut_core::events::StreamEvent]) {
        if fresh.is_empty() {
            return;
        }
        let values: Vec<Value> = fresh
            .iter()
            .map(|event| serde_json::to_value(event).unwrap_or_default())
            .collect();
        self.subscribers.retain(|subscriber| {
            values
                .iter()
                .all(|value| subscriber.send(value.clone()).is_ok())
        });
    }

    fn input(&mut self, input: Input) -> DaemonResult<Value> {
        let effect = self.bezel.input(input, self.history.entries().len());
        self.apply(effect)
    }

    /// Carry out a bezel effect and describe it for the control reply.
    fn apply(&mut self, effect: Effect) -> DaemonResult<Value> {
        match effect {
            Effect::SelectionChanged(_) => self.render(),
            Effect::HiddenSelectionChanged(_) | Effect::None => {}
            Effect::Remove(index) => {
                let removed = self.history.remove(index).is_some();
                self.history_changed()?;
                if matches!(self.bezel.state(), State::Visible { .. }) {
                    self.render();
                } else {
                    set_hyprland_submap(&self.config, false);
                    self.sync_live();
                    self.send(Command::Hide);
                }
                return Ok(json!({"removed": removed}));
            }
            Effect::Favorite(index) => {
                let favorite = self
                    .history
                    .entries()
                    .get(index)
                    .is_some_and(|entry| entry.favorite);
                let updated = self.history.set_favorite(index, !favorite);
                self.history_changed()?;
                if matches!(self.bezel.state(), State::Visible { .. }) {
                    self.render();
                }
                return Ok(json!({"favorite": updated && !favorite}));
            }
            Effect::Paste(index) => {
                let mode = if self.config.bezel.sticky {
                    "sticky"
                } else {
                    "hotkey"
                };
                return Ok(self.paste(index, mode));
            }
            Effect::Hide => {
                set_hyprland_submap(&self.config, false);
                self.sync_live();
                self.send(Command::Hide);
            }
        }
        Ok(json!({"effect": format!("{effect:?}")}))
    }

    /// Start, re-select, or end the live modifier session to match the bezel.
    fn sync_live(&mut self) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        let selected = match self.bezel.state() {
            State::Visible { selected, .. } => self.history.entries().get(selected),
            State::Hidden => None,
        };
        // Until the frontend reports focus, the chord modifiers are assumed held.
        live.sync(selected, || (DepressedKeys::default(), Vec::new()));
    }

    /// Feed a raw key report to the live session and redraw on a new preview.
    fn live_key(&mut self, report: KeyReport) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        let State::Visible { selected, .. } = self.bezel.state() else {
            return;
        };
        let Some(entry) = self.history.entries().get(selected) else {
            return;
        };
        let adapted = match report {
            KeyReport::Enter { keys } => {
                live.adapter = DepressedKeys::new(&keys);
                return;
            }
            KeyReport::Key {
                code,
                pressed,
                time,
            } => live.adapter.key(code, pressed, time),
            KeyReport::Modifiers { depressed } => live.adapter.modifiers(depressed),
            KeyReport::Lost { reason } => {
                live.input_lost(reason);
                return;
            }
        };
        if live.apply(entry, &adapted) {
            self.render();
        }
    }

    fn render(&mut self) {
        self.sync_live();
        if let State::Visible { selected, sticky } = self.bezel.state() {
            set_hyprland_submap(&self.config, true);
            let mut entries = self.history.entries().to_vec();
            if let (Some(live), Some(entry)) = (&self.live, entries.get_mut(selected)) {
                *entry = live.display(entry);
            }
            let store = flycut_core::image_store::ImageStore::new(crate::data_dir().join("images"));
            for entry in &mut entries {
                if let Some(image) = entry.image.as_mut() {
                    let _ = store.load_thumbnail(image);
                }
            }
            self.send(Command::Show {
                entries,
                selected,
                sticky,
            });
        }
    }

    fn paste(&mut self, index: usize, mode: &str) -> Value {
        set_hyprland_submap(&self.config, false);
        let Some(entry) = self.history.entries().get(index).cloned() else {
            return json!({"effect": "None"});
        };
        if let Some(mut output) = self.live.as_mut().and_then(|live| live.commit(&entry)) {
            match output.content {
                PasteContent::Formats(_) => {
                    let text = output.plain_text().unwrap_or_default().to_owned();
                    return match self.paste_ready(index, text, mode, Some(output)) {
                        Ok(()) => json!({"paste": "planned"}),
                        Err(error) => json!({"error": error.to_string()}),
                    };
                }
                PasteContent::Blocked => {
                    if let Some(live) = self.live.as_mut() {
                        live.finish(&mut output, &mut self.records);
                    }
                    tracing::warn!("a required modifier step failed; paste blocked");
                    self.send(Command::Hide);
                    return json!({"paste": "blocked"});
                }
                // Nothing toggled: the base path below re-offers the entry unchanged.
                PasteContent::Base => {
                    if let Some(live) = self.live.as_mut() {
                        live.finish(&mut output, &mut self.records);
                    }
                }
            }
        }
        let config = self.config.clone();
        let sender = self.events.clone();
        let mode = mode.to_owned();
        std::thread::spawn(move || {
            let result = if entry.image.is_some()
                || entry.file.is_some()
                || !entry.representations.is_empty()
            {
                Some(entry.text.clone())
            } else {
                let view = entry_view(&entry, None, false);
                match apply_hooks(&config, HookEvent::PrePaste, &view) {
                    HookOutcome::Keep(text) => Some(text),
                    HookOutcome::Drop => None,
                }
            };
            let _ = sender.send(Event::PastePrepared {
                index,
                text: result,
                mode,
            });
        });
        json!({"paste": "pending"})
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one paste path per entry representation"
    )]
    fn paste_ready(
        &mut self,
        index: usize,
        text: String,
        mode: &str,
        mut planned: Option<PasteOutput>,
    ) -> DaemonResult<()> {
        // Hyprland reports the focused window; elsewhere the default chord applies.
        let window = if self.backend == Backend::X11 {
            flycut_x11::active_window()
        } else {
            flycut_linux::hyprland_active_window().unwrap_or_default()
        };
        // A live plan is pasted exactly as previewed; the paste pipeline and
        // captured representations apply only to the base path.
        let text = if planned.is_none() && self.config.transforms.pipeline_on_paste {
            flycut_core::transforms::apply_pipeline(
                &self.config,
                &text,
                &self.config.transforms.paste_pipeline,
                None,
                None,
            )
        } else {
            text
        };
        let (image, file, representation) = if planned.is_some() {
            (None, None, None)
        } else {
            self.history
                .entries()
                .get(index)
                .map_or((None, None, None), |entry| {
                    (
                        entry.image.clone(),
                        entry.file.clone(),
                        entry.representations.first().cloned(),
                    )
                })
        };
        let is_image = image.is_some();
        let mut post_image_bytes = None;
        self.history
            .pasted(index, self.config.history.paste_moves_to_top);
        self.history_changed()?;
        self.broadcast("paste", index);
        let Some(frontend) = &self.frontend else {
            return Ok(());
        };
        let chord = flycut_linux::paste_chord(&window, &self.config.paste).to_owned();
        // Never log entry text: only its position, the target, and the chord.
        tracing::info!(
            index,
            class = window.class,
            tags = ?window.tags,
            chord,
            primary = self.config.paste.set_primary,
            "pasting selected entry"
        );
        let settle_delay = Duration::from_millis(self.config.paste.settle_delay_ms);
        let binary_payload = if let Some(representation) = representation {
            let Some((mime, bytes)) = prepare_representation_paste(&self.config, representation)?
            else {
                return Ok(());
            };
            let writer = match self.backend {
                Backend::Wayland | Backend::Gnome => "wl-copy",
                Backend::X11 => "xclip",
            };
            run_image_clipboard_writer(writer, &mime, &bytes)?
        } else if let Some(file) = file {
            set_entry_clipboard_payload(self.backend, Some(file), None, None)?
        } else if let Some(image) = image {
            let Some((mime, bytes)) = prepare_image_paste(&self.config, image)? else {
                return Ok(());
            };
            let writer = match self.backend {
                Backend::Wayland | Backend::Gnome => "wl-copy",
                Backend::X11 => "xclip",
            };
            post_image_bytes = Some((mime.clone(), bytes.clone()));
            run_image_clipboard_writer(writer, &mime, &bytes)?
        } else {
            set_entry_clipboard_payload(self.backend, file, representation, None)?
        };
        let sent = if binary_payload {
            frontend
                .send(Command::PasteChord {
                    chord,
                    settle_delay,
                })
                .is_ok()
        } else {
            frontend
                .send(Command::Paste {
                    text: text.clone(),
                    chord,
                    settle_delay,
                    primary: self.config.paste.set_primary,
                })
                .is_ok()
        };
        if let (Some(output), Some(live)) = (planned.as_mut(), self.live.as_mut()) {
            live.finish(output, &mut self.records);
        }
        if sent {
            if self.config.stats.enabled {
                let now = unix_time_ms()?;
                self.stats.record(
                    &StatsEvent {
                        at_ms: now,
                        action: "paste".into(),
                        item_type: if is_image { "image" } else { "text" }.into(),
                        source_app: None,
                        target_app: Some(window.class),
                        depth: u32::try_from(index).ok(),
                        mode: Some(mode.to_owned()),
                        hash: Some(flycut_core::stats::content_hash(text.as_bytes())),
                    },
                    self.config.stats.retention_days,
                );
                self.record_hook_activity(&["pre_paste", "post_paste"], now);
                crate::persist_stats(&self.stats)?;
            }
            run_post_paste_hook(self.config.clone(), text, post_image_bytes);
        }
        Ok(())
    }

    fn capture(
        &mut self,
        text: String,
        source_app: Option<String>,
        window_class: Option<String>,
    ) -> DaemonResult<bool> {
        let now = u64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_millis(),
        )?;
        let text = if self.config.transforms.pipeline_on_copy {
            flycut_core::transforms::apply_pipeline(
                &self.config,
                &text,
                &self.config.transforms.copy_pipeline,
                source_app.as_deref(),
                window_class.as_deref(),
            )
        } else {
            text
        };
        let post_copy_text = text.clone();
        let recorded = self.history.capture(
            text,
            now,
            self.config.history.remember_num,
            self.config.history.remove_duplicates,
        );
        if recorded {
            let captured = self.event_log.observe(self.history.entries(), now_ms());
            self.publish(&captured);
            // Source context and enabled pack providers (law citations, tickers).
            if let Some(id) = self.history.entries().first().map(|entry| entry.id.clone()) {
                if let Some(entry) = self.history.entry_mut(&id) {
                    flycut_core::packs::enrich_capture(
                        entry,
                        &self.config,
                        source_app.as_deref(),
                        Platform::Linux,
                    );
                    flycut_core::providers::enrich_external(
                        entry,
                        &self.config.providers.external,
                        &mut self.provider_cache,
                    );
                }
            }
            if self.config.stats.enabled {
                self.record_hook_activity(&["pre_copy", "post_copy"], now);
                let stat_source_app = source_app.clone().or_else(|| {
                    let window = if self.backend == Backend::X11 {
                        flycut_x11::active_window()
                    } else {
                        flycut_linux::hyprland_active_window().unwrap_or_default()
                    };
                    (!window.class.is_empty()).then_some(window.class)
                });
                self.stats.record(
                    &StatsEvent {
                        at_ms: now,
                        action: "copy".into(),
                        item_type: "text".into(),
                        source_app: stat_source_app,
                        target_app: None,
                        depth: None,
                        mode: None,
                        hash: Some(flycut_core::stats::content_hash(post_copy_text.as_bytes())),
                    },
                    self.config.stats.retention_days,
                );
                crate::persist_stats(&self.stats)?;
            }
            tracing::debug!(
                entries = self.history.entries().len(),
                "clipboard entry captured"
            );
            self.history_changed()?;
            let config = self.config.clone();
            std::thread::spawn(move || {
                let view = flycut_core::hooks::HookEntry {
                    text: &post_copy_text,
                    mime: Some("text/plain"),
                    image_ref: None,
                    source_app: source_app.as_deref(),
                    window_class: window_class.as_deref(),
                    secret_hint: false,
                };
                let _ = apply_hooks(&config, HookEvent::PostCopy, &view);
            });
            self.broadcast("copy", 0);
        }
        Ok(recorded)
    }

    fn capture_linux_preview(
        &mut self,
        source_mime: &str,
        source_size: usize,
        png: &[u8],
        display_text: String,
    ) -> DaemonResult<bool> {
        if !self.config.images.enabled
            || !self.config.images.accepts_mime(source_mime)
            || source_size > self.config.images.max_bytes
            || png.len() > self.config.images.max_bytes
        {
            return Ok(false);
        }
        self.store_image_entry("image/png", png, display_text)
    }

    fn capture_linux_image(&mut self, mime: &str, bytes: &[u8]) -> DaemonResult<()> {
        match flycut_linux::preview::preview_image(mime, bytes, self.config.images.thumbnail_px) {
            Ok(preview) => {
                let label = format!("{mime} · {} B", bytes.len());
                self.capture_linux_preview(mime, bytes.len(), &preview, label)?;
            }
            Err(error) => tracing::debug!(%error, mime, "ignoring unsupported clipboard image"),
        }
        Ok(())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "file capture validates, stores, and records each URI in one pass"
    )]
    fn capture_linux_files(&mut self, uris: &str) -> DaemonResult<()> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_TRANSFORMED_FILE: AtomicU64 = AtomicU64::new(0);
        let paths = flycut_linux::preview::parse_file_uris(uris);
        if paths.is_empty() {
            return Ok(());
        }
        let mut captured_paths = Vec::with_capacity(paths.len());
        for path in &paths {
            let kind = if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
            {
                "pdf"
            } else {
                "file"
            };
            let mime = (kind == "pdf").then(|| "application/pdf".to_owned());
            let mut entry = flycut_core::transforms::TransformEntry {
                kind: kind.into(),
                mime,
                name: path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned()),
                path: Some(path.clone()),
                ..Default::default()
            };
            if let flycut_core::transforms::TransformOutcome::Keep(updated) =
                flycut_core::transforms::apply_entry_hooks(
                    &self.config,
                    HookEvent::PreCopy,
                    entry.clone(),
                    None,
                    None,
                )
            {
                entry = updated;
            } else {
                return Ok(());
            }
            if let Some(bytes) = entry.bytes {
                let stored_dir = crate::data_dir().join("transformed-files");
                std::fs::create_dir_all(&stored_dir)?;
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let stored = stored_dir.join(format!(
                    "{}-{}-{name}",
                    std::process::id(),
                    NEXT_TRANSFORMED_FILE.fetch_add(1, Ordering::Relaxed)
                ));
                std::fs::write(&stored, bytes)?;
                captured_paths.push(stored);
            } else {
                captured_paths.push(path.clone());
            }
        }
        let preview = flycut_linux::preview::preview_files(&captured_paths, self.config.images.thumbnail_px)
            .unwrap_or_else(|error| {
                tracing::debug!(%error, files = captured_paths.len(), "file previews unavailable; recording generic file card");
                Vec::new()
            });
        let name = captured_paths
            .first()
            .and_then(|path| path.file_name())
            .map_or_else(
                || "File".to_owned(),
                |name| name.to_string_lossy().into_owned(),
            );
        let kind = captured_paths.first().map_or_else(
            || "File".to_owned(),
            |path| {
                if path.is_dir() {
                    "Folder".to_owned()
                } else {
                    path.extension().map_or_else(
                        || "File".to_owned(),
                        |ext| ext.to_string_lossy().to_string(),
                    )
                }
            },
        );
        let size_bytes = captured_paths
            .iter()
            .filter_map(|path| std::fs::metadata(path).ok())
            .fold(0_u64, |total, meta| total.saturating_add(meta.len()));
        let file = flycut_core::history::FileEntry {
            paths: captured_paths
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
            name,
            kind,
            size_bytes,
            preview_png: preview,
        };
        let now = unix_time_ms()?;
        if self.history.capture_files(
            file,
            now,
            self.config.history.remember_num,
            self.config.history.remember_num,
            self.config.history.remove_duplicates,
        ) {
            self.history_changed()?;
            self.broadcast("copy", 0);
        }
        Ok(())
    }

    fn capture_linux_representation(&mut self, mime: &str, bytes: &[u8]) -> DaemonResult<()> {
        let kind = if mime == "application/pdf" {
            "pdf"
        } else {
            "binary"
        };
        let input = flycut_core::transforms::TransformEntry {
            kind: kind.into(),
            mime: Some(mime.to_owned()),
            bytes: Some(bytes.to_vec()),
            ..Default::default()
        };
        let flycut_core::transforms::TransformOutcome::Keep(mut entry) =
            flycut_core::transforms::apply_entry_hooks(
                &self.config,
                HookEvent::PreCopy,
                input,
                None,
                None,
            )
        else {
            return Ok(());
        };
        let mime = entry.mime.take().unwrap_or_else(|| mime.to_owned());
        let bytes = entry.bytes.take().unwrap_or_else(|| bytes.to_vec());
        let store = flycut_core::file_store::RepresentationStore::new(
            crate::data_dir().join("representations"),
        );
        let representation = match store.put(&mime, &bytes, self.config.images.max_bytes) {
            Ok(representation) => representation,
            Err(error) => {
                tracing::debug!(%error, mime, bytes = bytes.len(), "ignoring oversized clipboard representation");
                return Ok(());
            }
        };
        if mime == "application/pdf" {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT_PDF: AtomicU64 = AtomicU64::new(0);
            let directory = crate::data_dir().join("clipboard-pdfs");
            std::fs::create_dir_all(&directory)?;
            let path = directory.join(format!(
                "{}-{}.pdf",
                std::process::id(),
                NEXT_PDF.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::write(&path, &bytes)?;
            // Preview the unlocked bytes and retain both the file card and MIME payload.
            let preview = flycut_linux::preview::preview_files(
                std::slice::from_ref(&path),
                self.config.images.thumbnail_px,
            )
            .unwrap_or_default();
            let file = flycut_core::history::FileEntry {
                paths: vec![path.to_string_lossy().into_owned()],
                name: "Clipboard PDF".to_owned(),
                kind: "pdf".to_owned(),
                size_bytes: bytes.len() as u64,
                preview_png: preview,
            };
            let now = unix_time_ms()?;
            if self.history.capture_files(
                file,
                now,
                self.config.history.remember_num,
                self.config.history.remember_num,
                self.config.history.remove_duplicates,
            ) {
                self.history.attach_representation(0, representation);
                self.history_changed()?;
                self.broadcast("copy", 0);
            }
            return Ok(());
        }
        let name = format!("Clipboard item ({mime})");
        let now = unix_time_ms()?;
        if self.history.capture(
            name,
            now,
            self.config.history.remember_num,
            self.config.history.remove_duplicates,
        ) {
            self.history.attach_representation(0, representation);
            self.history_changed()?;
            self.broadcast("copy", 0);
        }
        Ok(())
    }

    fn store_image_entry(
        &mut self,
        mime: &str,
        bytes: &[u8],
        display_text: String,
    ) -> DaemonResult<bool> {
        let transformed = if self.config.transforms.pipeline_on_copy {
            flycut_core::transforms::apply_entry_pipeline(
                &self.config,
                flycut_core::transforms::TransformEntry {
                    kind: "image".into(),
                    mime: Some(mime.to_owned()),
                    bytes: Some(bytes.to_vec()),
                    ..Default::default()
                },
                &self.config.transforms.copy_pipeline,
                None,
                None,
            )
        } else {
            flycut_core::transforms::TransformOutcome::Keep(
                flycut_core::transforms::TransformEntry {
                    kind: "image".into(),
                    mime: Some(mime.to_owned()),
                    bytes: Some(bytes.to_vec()),
                    ..Default::default()
                },
            )
        };
        let flycut_core::transforms::TransformOutcome::Keep(transformed) = transformed else {
            return Ok(false);
        };
        let mime = transformed.mime.as_deref().unwrap_or(mime);
        let bytes = transformed.bytes.as_deref().unwrap_or(bytes);
        let hook_result = flycut_core::transforms::apply_entry_hooks(
            &self.config,
            HookEvent::PreCopy,
            flycut_core::transforms::TransformEntry {
                kind: "image".into(),
                mime: Some(mime.to_owned()),
                bytes: Some(bytes.to_vec()),
                ..Default::default()
            },
            None,
            None,
        );
        let flycut_core::transforms::TransformOutcome::Keep(hooked) = hook_result else {
            return Ok(false);
        };
        let mime = hooked.mime.as_deref().unwrap_or(mime);
        let bytes = hooked.bytes.as_deref().unwrap_or(bytes);
        let store = flycut_core::image_store::ImageStore::new(crate::data_dir().join("images"));
        let image = match store.put(
            bytes,
            mime,
            self.config.images.max_bytes,
            self.config.images.thumbnail_px,
        ) {
            Ok(image) => image,
            Err(error) => {
                tracing::debug!(%error, mime, "ignoring invalid clipboard image");
                return Ok(false);
            }
        };
        let recorded = self.history.capture_image_with_text(
            display_text,
            image,
            u64::try_from(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_millis(),
            )?,
            self.config.history.remember_num,
            self.config.images.max_entries,
            self.config.history.remove_duplicates,
        );
        if recorded {
            let _ = flycut_core::transforms::apply_entry_hooks(
                &self.config,
                HookEvent::PostCopy,
                flycut_core::transforms::TransformEntry {
                    kind: "image".into(),
                    mime: Some(mime.to_owned()),
                    bytes: Some(bytes.to_vec()),
                    ..Default::default()
                },
                None,
                None,
            );
            self.history_changed()?;
            tracing::info!(mime, bytes = bytes.len(), "captured image entry");
            self.broadcast("copy", 0);
        }
        Ok(recorded)
    }

    fn clear(&mut self) -> DaemonResult<()> {
        self.history = History::new();
        if matches!(self.bezel.state(), State::Visible { .. }) {
            self.bezel.hide();
            set_hyprland_submap(&self.config, false);
            self.sync_live();
            self.send(Command::Hide);
        }
        self.history_changed()
    }

    fn history_changed(&mut self) -> DaemonResult<()> {
        let fresh = self.event_log.observe(self.history.entries(), now_ms());
        self.publish(&fresh);
        crate::persist_history(&self.history)?;
        crate::live_glue::prune_records(&mut self.records, &self.history);
        if let Some(tray) = &self.tray {
            flycut_linux::tray::update_history(tray, &self.history);
        }
        Ok(())
    }

    fn record_hook_activity(&mut self, events: &[&str], at_ms: u64) {
        for rule in &self.config.hooks.rules {
            if !rule.enabled
                || rule.executable.trim().is_empty()
                || !events.contains(&rule.event.as_str())
            {
                continue;
            }
            let action = if matches!(rule.event.as_str(), "pre_copy" | "pre_paste") {
                "transform"
            } else {
                "hook"
            };
            self.stats.record(
                &StatsEvent {
                    at_ms,
                    action: action.into(),
                    item_type: String::new(),
                    source_app: None,
                    target_app: None,
                    depth: None,
                    mode: None,
                    hash: None,
                },
                self.config.stats.retention_days,
            );
        }
    }

    fn send(&self, command: Command) {
        if let Some(frontend) = &self.frontend {
            if frontend.send(command).is_err() {
                tracing::warn!("Wayland frontend has exited");
            }
        }
    }
}

fn prepare_representation_paste(
    config: &Config,
    representation: flycut_core::file_store::RepresentationEntry,
) -> DaemonResult<Option<(String, Vec<u8>)>> {
    let store = flycut_core::file_store::RepresentationStore::new(
        crate::data_dir().join("representations"),
    );
    let bytes = store.get(&representation)?;
    let kind = if representation.mime.starts_with("image/") {
        "image"
    } else if representation.mime == "application/pdf" {
        "pdf"
    } else {
        "binary"
    };
    let outcome = flycut_core::transforms::apply_entry_hooks(
        config,
        HookEvent::PrePaste,
        flycut_core::transforms::TransformEntry {
            kind: kind.into(),
            mime: Some(representation.mime.clone()),
            bytes: Some(bytes),
            ..Default::default()
        },
        None,
        None,
    );
    let flycut_core::transforms::TransformOutcome::Keep(mut entry) = outcome else {
        return Ok(None);
    };
    if config.transforms.pipeline_on_paste {
        let outcome = flycut_core::transforms::apply_entry_pipeline(
            config,
            entry,
            &config.transforms.paste_pipeline,
            None,
            None,
        );
        let flycut_core::transforms::TransformOutcome::Keep(updated) = outcome else {
            return Ok(None);
        };
        entry = updated;
    }
    Ok(Some((
        entry.mime.unwrap_or(representation.mime),
        entry.bytes.unwrap_or_default(),
    )))
}

#[cfg(test)]
mod pdf_capture_tests {
    use super::*;
    use lopdf::{dictionary, EncryptionState, EncryptionVersion, Object, Stream};

    fn encrypted_pdf(owner: &str, password: &str) -> Vec<u8> {
        let mut document = lopdf::Document::new();
        document.version = "1.5".into();
        document.trailer.set(
            "ID",
            Object::Array(vec![
                Object::string_literal(b"0123456789abcdef"),
                Object::string_literal(b"fedcba9876543210"),
            ]),
        );
        let pages_id = document.new_object_id();
        let leaf_page_id = document.new_object_id();
        let content_id = document.add_object(Stream::new(
            dictionary! {},
            b"BT /F1 12 Tf (test) Tj ET".to_vec(),
        ));
        let font_id = document.add_object(
            dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" },
        );
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => vec![Object::Reference(leaf_page_id)], "Count" => 1
            }),
        );
        document.objects.insert(leaf_page_id, Object::Dictionary(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id), "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Contents" => Object::Reference(content_id), "Resources" => dictionary! { "Font" => dictionary! { "F1" => Object::Reference(font_id) } }
        }));
        let catalog_id = document.add_object(
            dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) },
        );
        document.trailer.set("Root", catalog_id);
        let state = EncryptionState::try_from(EncryptionVersion::V2 {
            document: &document,
            owner_password: owner,
            user_password: password,
            key_length: 128,
            permissions: lopdf::Permissions::all(),
        })
        .expect("test PDF encryption parameters are valid");
        document.encrypt(&state).expect("test PDF encrypts");
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("test PDF serializes");
        bytes
    }

    #[test]
    fn encrypted_pdf_capture_unlocks_before_preview_and_persists_unlocked_bytes() {
        let root = std::env::temp_dir().join(format!("flycut-pdf-capture-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("test data directory is created");
        let old_data_home = std::env::var_os("XDG_DATA_HOME");
        std::env::set_var("XDG_DATA_HOME", &root);
        let config = Config {
            plugins: flycut_core::config::PluginsConfig {
                pdf_unlock: flycut_core::config::PdfUnlockConfig {
                    enabled: true,
                    passwords: vec!["hunter2".into()],
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        };
        let (events, _) = mpsc::channel();
        let mut daemon = Daemon {
            bezel: Bezel::new(config.bezel.wraparound).with_unheld(config.bezel.unheld),
            config,
            backend: Backend::Wayland,
            history: History::new(),
            stats: StatsStore::default(),
            frontend: None,
            tray: None,
            events,
            subscribers: Vec::new(),
            event_log: EventLog::default(),
            provider_cache: flycut_core::providers::ProviderCache::default(),
            live: None,
            records: RecordStore::in_memory(),
        };
        daemon
            .capture_linux_representation("application/pdf", &encrypted_pdf("owner", "hunter2"))
            .expect("encrypted PDF capture succeeds");

        let item = daemon.history.entries().first().expect("PDF is in history");
        assert!(item.file.is_some(), "PDF has a generic file card");
        let representation = item
            .representations
            .first()
            .expect("unlocked PDF MIME representation is retained");
        let stored = flycut_core::file_store::RepresentationStore::new(
            root.join("flycut-rs/representations"),
        )
        .get(representation)
        .expect("PDF representation loads from history storage");
        assert!(
            !lopdf::Document::load_mem(&stored)
                .expect("stored PDF parses")
                .is_encrypted(),
            "captured representation is unlocked"
        );
        let preview_path = item.file.as_ref().expect("file card exists").paths[0].clone();
        assert!(
            std::path::Path::new(&preview_path).exists(),
            "unlocked preview source is retained"
        );

        if let Some(old_data_home) = old_data_home {
            std::env::set_var("XDG_DATA_HOME", old_data_home);
        } else {
            std::env::remove_var("XDG_DATA_HOME");
        }
        let _ = std::fs::remove_dir_all(root);
    }
}

/// Switch Hyprland's keybinding submap while the bezel is active.
///
/// The packaged Hyprland snippets define the configured submap and its key
/// bindings. This is best-effort so Flycut remains usable on other compositors
/// and when `hyprctl` is unavailable.
fn set_hyprland_submap(config: &Config, active: bool) {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none()
        || (active && config.hyprland.submap.is_empty())
    {
        return;
    }
    let submap = if active {
        config.hyprland.submap.as_str()
    } else {
        "reset"
    };
    // Lua-config Hyprland (Omarchy) rejects `dispatch submap X` (exit 7) and
    // needs `eval hl.dispatch(...)`; hyprlang configs take the classic form.
    let attempts = hyprland_submap_requests(submap);
    let mut last_status = None;
    for args in &attempts {
        match std::process::Command::new("hyprctl").args(args).output() {
            Ok(output) if output.status.success() && !hyprctl_reported_error(&output.stdout) => {
                return;
            }
            Ok(output) => last_status = Some(output.status),
            Err(error) => {
                tracing::warn!(%error, submap, "could not run hyprctl submap dispatch");
                return;
            }
        }
    }
    if let Some(status) = last_status {
        tracing::warn!(submap, %status, "Hyprland submap dispatch failed");
    }
}

/// `hyprctl` argument lists that switch to `submap`, Lua form first.
#[must_use]
pub(crate) fn hyprland_submap_requests(submap: &str) -> [Vec<String>; 2] {
    let quoted = submap.replace('\\', "\\\\").replace('"', "\\\"");
    [
        vec![
            "eval".to_owned(),
            format!("hl.dispatch(hl.dsp.submap(\"{quoted}\"))"),
        ],
        vec![
            "dispatch".to_owned(),
            "submap".to_owned(),
            submap.to_owned(),
        ],
    ]
}

/// `hyprctl` can exit 0 while printing an error for a rejected request.
fn hyprctl_reported_error(stdout: &[u8]) -> bool {
    let text = String::from_utf8_lossy(stdout);
    let text = text.trim();
    !(text.is_empty() || text == "ok")
}

#[cfg(test)]
mod submap_tests {
    use super::hyprland_submap_requests;

    #[test]
    fn lua_eval_is_tried_before_the_classic_dispatch() {
        let [lua, classic] = hyprland_submap_requests("flycut");
        assert_eq!(lua, ["eval", "hl.dispatch(hl.dsp.submap(\"flycut\"))"]);
        assert_eq!(classic, ["dispatch", "submap", "flycut"]);
    }

    #[test]
    fn submap_names_are_escaped_inside_the_lua_string() {
        let [lua, _] = hyprland_submap_requests(r#"a"b\c"#);
        assert_eq!(lua[1], r#"hl.dispatch(hl.dsp.submap("a\"b\\c"))"#);
    }
}

#[cfg(test)]
mod api_tests {
    use std::io::{BufRead, BufReader, Write};
    use std::sync::mpsc;

    use super::{file_paths_uri_list, path_to_file_uri, serve, Daemon, Event, UnixStream};
    use flycut_core::{bezel::Bezel, config::Config, history::History};
    use serde_json::{json, Value};

    #[test]
    fn file_urls_escape_path_bytes_for_uri_list_paste() {
        assert_eq!(path_to_file_uri("/tmp/a b.txt"), "file:///tmp/a%20b.txt");
        assert_eq!(path_to_file_uri("relative/file"), "file:///relative/file");
        assert_eq!(
            file_paths_uri_list(&["/tmp/one".into(), "/tmp/two".into()]),
            "file:///tmp/one\r\nfile:///tmp/two\r\n"
        );
    }

    fn daemon_with_history() -> Daemon {
        let mut history = History::new();
        history.capture("alpha secret sk-12345678901234567890".into(), 1, 10, true);
        history.capture("beta".into(), 2, 10, true);
        Daemon {
            config: Config::default(),
            backend: flycut_linux::backend::Backend::Wayland,
            history,
            stats: flycut_core::stats::StatsStore::default(),
            bezel: Bezel::new(false),
            frontend: None,
            tray: None,
            events: mpsc::channel().0,
            subscribers: Vec::new(),
            event_log: flycut_core::events::EventLog::default(),
            provider_cache: flycut_core::providers::ProviderCache::default(),
            live: None,
            records: flycut_core::paste::RecordStore::in_memory(),
        }
    }

    #[test]
    fn unix_transport_request_reaches_the_live_daemon_service() {
        let mut daemon = daemon_with_history();
        let (events, inbox) = mpsc::channel();
        let (mut client, server) = UnixStream::pair().expect("socket pair");
        let transport =
            std::thread::spawn(move || serve(server, &events).map_err(|error| error.to_string()));
        writeln!(
            client,
            "{}",
            json!({
                "version": 1,
                "id": "daemon-wire",
                "method": "history.get",
                "params": {"index": 0}
            })
        )
        .expect("request written");
        let Event::Control { request, reply } = inbox.recv().expect("daemon receives request")
        else {
            panic!("expected a control request from the socket transport");
        };
        daemon
            .handle(Event::Control { request, reply })
            .expect("daemon handles request");
        let mut line = String::new();
        BufReader::new(client)
            .read_line(&mut line)
            .expect("response read");
        transport
            .join()
            .expect("transport thread joins")
            .expect("transport succeeds");
        let response: Value = serde_json::from_str(&line).expect("typed response JSON");
        assert_eq!(response["id"], "daemon-wire");
        assert_eq!(response["result"]["entry"]["text"], "beta");
    }

    #[test]
    fn history_methods_filter_lookup_mutate_and_count_entries() {
        let mut daemon = daemon_with_history();
        let listed = daemon
            .api("history.list", &json!({"limit": 1}))
            .expect("list succeeds");
        assert_eq!(listed["entries"].as_array().map(Vec::len), Some(1));
        assert_eq!(listed["entries"][0]["text"], "beta");
        let searched = daemon
            .api("history.search", &json!({"query": "ALPHA"}))
            .expect("search succeeds");
        assert_eq!(searched["entries"].as_array().map(Vec::len), Some(1));
        let got = daemon
            .api("history.get", &json!({"index": 0}))
            .expect("get succeeds");
        assert_eq!(got["entry"]["text"], "beta");
        assert_eq!(got["image_base64"], serde_json::Value::Null);
        daemon
            .api("history.favorite", &json!({"index": 1, "favorite": true}))
            .expect("favorite succeeds");
        let stats = daemon.api("stats.get", &json!({})).expect("stats succeeds");
        assert_eq!(stats["favorites"], 1);
        daemon
            .api("history.delete", &json!({"index": 1}))
            .expect("delete succeeds");
        assert_eq!(daemon.history.entries().len(), 1);
        daemon
            .api("history.clear", &json!({}))
            .expect("clear succeeds");
        assert!(daemon.history.is_empty());
    }

    fn control(daemon: &mut Daemon, request: serde_json::Value) -> serde_json::Value {
        let (reply, response) = mpsc::channel();
        daemon
            .handle(super::Event::Control { request, reply })
            .expect("control request handled");
        response.recv().expect("one reply")
    }

    #[test]
    fn typed_dispatch_and_event_stream_use_stable_ids_and_sequences() {
        let mut daemon = daemon_with_history();
        daemon.event_log.seed(daemon.history.entries());
        let start = daemon.event_log.head_cursor();
        let (events, stream) = mpsc::channel();
        let (reply, first) = mpsc::channel();
        daemon.subscribe(events, &reply, Some(&start));
        let first = first.recv().expect("subscribe reply");
        assert_eq!(first["result"]["subscribed"], true);
        assert_eq!(first["result"]["cursor"], json!(start));

        let favorite = control(
            &mut daemon,
            json!({"version": 1, "method": "history.favorite", "params": {"index": 1, "favorite": true}, "id": "f"}),
        );
        assert_eq!(favorite["id"], "f");
        assert_eq!(favorite["result"]["favorite"], true);
        let event = stream.try_recv().expect("favorite event streamed");
        assert_eq!(event["seq"], 1);
        assert_eq!(event["event"], "entry.favorite");
        assert_eq!(event["entry_id"], json!(daemon.history.entries()[1].id));
        assert_eq!(event["revision"], 1);
        assert!(
            !event.to_string().contains("alpha"),
            "events omit clipboard text"
        );

        let invalid = control(
            &mut daemon,
            json!({"version": 1, "method": "history.get", "params": {}}),
        );
        assert_eq!(invalid["code"], "invalid_params");
        assert_eq!(invalid["fields"][0]["path"], "params.index");
        let alias = control(
            &mut daemon,
            json!({"version": 1, "method": "history.stats"}),
        );
        assert_eq!(
            alias["result"]["favorites"], 1,
            "aliases reach canonical handlers"
        );

        let since = control(
            &mut daemon,
            json!({"version": 1, "method": "events.since", "params": {"cursor": start}}),
        );
        assert_eq!(since["result"]["events"][0], event, "pull and push agree");
        let caps = control(&mut daemon, json!({"version": 1, "method": "capabilities"}));
        assert_eq!(caps["result"]["platform"], "linux");
        assert_eq!(caps["result"]["features"]["event_stream"], true);

        // Resuming from the start replays exactly the missed event, then goes live.
        let (events, resumed) = mpsc::channel();
        let (reply, _first) = mpsc::channel();
        daemon.subscribe(events, &reply, Some(&start));
        assert_eq!(resumed.try_recv().expect("replayed")["seq"], 1);
        assert!(resumed.try_recv().is_err(), "no duplicates");
        daemon.history.set_favorite(1, false);
        daemon.history_changed().expect("history persisted");
        assert_eq!(resumed.try_recv().expect("live")["seq"], 2);
        assert_eq!(stream.try_recv().expect("live")["seq"], 2);

        let (events, _never) = mpsc::channel();
        let (reply, rejected) = mpsc::channel();
        daemon.subscribe(events, &reply, Some("ev1.elsewhere.4"));
        assert_eq!(
            rejected.recv().expect("error reply")["code"],
            "cursor_expired"
        );
    }

    #[test]
    fn wayland_key_reports_drive_the_live_preview_and_a_planned_paste() {
        use flycut_core::{
            bezel::{Input, Step},
            config::{ModifierItemConfig, ModifierSlotConfig},
            input::{evdev, DepressedKeys},
            registry::Platform,
        };
        use flycut_linux::KeyReport;

        const URL: &str = "example.com/page?utm_source=news&id=3";
        let mut daemon = daemon_with_history();
        daemon.history.capture(URL.into(), 3, 10, true);
        daemon.config.hotkey.linux = "SUPER SHIFT V".into();
        daemon.config.modifiers.enabled = true;
        daemon.config.modifiers.slots = vec![ModifierSlotConfig {
            id: "format".into(),
            key: "shift".into(),
            allow_chord_modifier: true,
            ..ModifierSlotConfig::default()
        }];
        daemon.config.modifiers.items = vec![ModifierItemConfig {
            id: "url.complete_scheme".into(),
            slot: "format".into(),
            ..ModifierItemConfig::default()
        }];
        let live = crate::live_glue::start(&daemon.config, Platform::Linux, "wayland")
            .expect("live modifiers start on wayland");
        daemon.live = Some(super::LiveBezel::new(
            live,
            DepressedKeys::default(),
            "wayland",
        ));

        let shown = daemon
            .bezel
            .show_step(daemon.history.entries().len(), false, Step::Older);
        daemon.apply(shown).expect("show");
        daemon.input(Input::Home).expect("select newest");
        daemon.live_key(KeyReport::Enter {
            keys: vec![evdev::LEFT_META, evdev::LEFT_SHIFT],
        });
        for (pressed, time) in [(false, 1), (true, 2)] {
            daemon.live_key(KeyReport::Key {
                code: evdev::LEFT_SHIFT,
                pressed,
                time,
            });
        }
        let entry = daemon.history.entries()[0].clone();
        let live = daemon.live.as_ref().expect("live");
        assert_eq!(
            live.display(&entry).text,
            format!("https://{URL}"),
            "the bezel draws the plan text"
        );
        assert_eq!(entry.text, URL, "history keeps the captured text");
        let state = daemon.api("bezel.state", &json!({})).expect("bezel state");
        assert_eq!(state["visible"], true);
        assert_eq!(state["entry_id"], entry.id.as_str());
        assert_eq!(state["modifiers"], json!(["url.complete_scheme"]));
        assert!(!state.to_string().contains("example.com"), "no entry text");

        let pasted = daemon
            .input(Input::ModifiersReleased)
            .expect("release pastes");
        assert_eq!(pasted["paste"], "planned", "the live plan is pasted");
        assert_eq!(daemon.history.entries()[0].text, URL);
    }

    #[test]
    fn paste_records_are_served_and_pruned_with_their_entries() {
        let mut daemon = daemon_with_history();
        let entry = daemon.history.entries()[0].clone();
        let plan = flycut_core::modifiers::preview(&flycut_core::modifiers::PreviewRequest {
            entry: &entry,
            config: &daemon.config,
            modifiers: &[],
            mode: flycut_core::modifiers::PreviewMode::Commit,
            resolvers: &[],
            pinned: &[],
        });
        let output = flycut_core::paste::PasteOutput::from_plan(&entry, &daemon.config, plan);
        let stored = daemon
            .api(
                "paste.records.append",
                &json!({"origin": "live", "record": output.record}),
            )
            .expect("append");
        let listed = daemon.api("paste.records", &json!({})).expect("list");
        assert_eq!(listed["records"][0]["id"], stored["id"]);
        assert_eq!(listed["records"][0]["entry_id"], entry.id.as_str());
        let record = daemon.api("paste.record", &json!({})).expect("latest");
        assert_eq!(record["origin"], "live");

        // `history_changed` prunes the same way; it is not called here because
        // it also persists history to the data directory.
        daemon.history = History::new();
        crate::live_glue::prune_records(&mut daemon.records, &daemon.history);
        let listed = daemon.api("paste.records", &json!({})).expect("list");
        assert_eq!(
            listed["records"],
            json!([]),
            "records leave with their entries"
        );
    }

    #[test]
    fn statistics_api_returns_aggregates_and_reset_clears_them() {
        let mut daemon = daemon_with_history();
        daemon.config.stats.enabled = true;
        daemon.stats.record(
            &flycut_core::stats::StatsEvent {
                at_ms: 86_400_000,
                action: "paste".into(),
                item_type: "text".into(),
                source_app: None,
                target_app: Some("editor".into()),
                depth: Some(2),
                mode: Some("tray".into()),
                hash: Some("digest".into()),
            },
            90,
        );
        let stats = daemon.api("stats.get", &json!({})).expect("stats succeeds");
        assert_eq!(stats["pastes"], 1);
        assert_eq!(stats["top_targets"][0][0], "editor");
        assert_eq!(stats["tray"], 1);
        assert!(!stats.to_string().contains("alpha secret"));
        daemon
            .api("stats.reset", &json!({}))
            .expect("reset succeeds");
        assert_eq!(
            daemon.api("stats.get", &json!({})).expect("stats succeeds")["pastes"],
            0
        );
    }
}
