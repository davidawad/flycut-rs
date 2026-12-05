//! macOS daemon loop: native pasteboard, bezel, hotkey, paste and control socket.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::{UnixListener, UnixStream},
    sync::{
        mpsc::{self, Sender},
        OnceLock,
    },
    thread,
    time::{Duration, Instant},
};

use flycut_core::{
    api::{Request as ApiRequest, Response as ApiResponse, API_VERSION},
    bezel::{Bezel, Effect, Input, State, Step},
    config::Config,
    history::History,
    hooks::{apply_hooks, entry_view, HookEvent, HookOutcome},
};
use flycut_macos::{
    parse_hotkey, HotKeyChord, MacHotKey, MacPlatform, MacStatusItem, NamedKey, PasteboardItem,
    PasteboardWatcher, StatusMenuAction,
};
use flycut_ui::{Appearance, Platform, Theme};
use objc2::MainThreadMarker;
use serde_json::{json, Value};

static NATIVE_EVENTS: OnceLock<Sender<Event>> = OnceLock::new();

fn api_index(params: &Value) -> Result<usize> {
    let index = params["index"]
        .as_u64()
        .ok_or("non-negative index is required")?;
    Ok(usize::try_from(index)?)
}

fn transform_file_paths(
    config: &Config,
    paths: &[String],
    pipeline: &[String],
    event: HookEvent,
    apply_transforms: bool,
) -> Result<Option<Vec<String>>> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_FILE: AtomicU64 = AtomicU64::new(0);
    let mut transformed_paths = Vec::with_capacity(paths.len());
    for path in paths {
        let file_path = std::path::Path::new(path);
        let name = file_path
            .file_name()
            .map(|value| value.to_string_lossy().into_owned());
        let kind = if file_path
            .extension()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
        {
            "pdf"
        } else {
            "file"
        };
        let mime = (kind == "pdf").then(|| "application/pdf".to_owned());
        let entry = flycut_core::transforms::TransformEntry {
            kind: kind.into(),
            mime,
            name,
            path: Some(file_path.to_path_buf()),
            ..Default::default()
        };
        let hooked = flycut_core::transforms::apply_entry_hooks(config, event, entry, None, None);
        let flycut_core::transforms::TransformOutcome::Keep(entry) = hooked else {
            return Ok(None);
        };
        let outcome = if apply_transforms {
            flycut_core::transforms::apply_entry_pipeline(config, entry, pipeline, None, None)
        } else {
            flycut_core::transforms::TransformOutcome::Keep(entry)
        };
        let flycut_core::transforms::TransformOutcome::Keep(result) = outcome else {
            return Ok(None);
        };
        let outcome = flycut_core::transforms::apply_entry_hooks(config, event, result, None, None);
        let flycut_core::transforms::TransformOutcome::Keep(result) = outcome else {
            return Ok(None);
        };
        if let Some(bytes) = result.bytes {
            let dir = crate::data_dir().join("transformed");
            std::fs::create_dir_all(&dir)?;
            let name = file_path.file_name().map_or_else(
                || "entry".to_owned(),
                |value| value.to_string_lossy().into_owned(),
            );
            let stored = dir.join(format!(
                "sanitized-{}-{}-{name}",
                std::process::id(),
                NEXT_FILE.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::write(&stored, bytes)?;
            transformed_paths.push(stored.to_string_lossy().into_owned());
        } else {
            transformed_paths.push(path.clone());
        }
    }
    Ok(Some(transformed_paths))
}

fn notify_file_paths(config: &Config, paths: &[String], event: HookEvent) {
    for path in paths {
        let file_path = std::path::Path::new(path);
        let kind = if file_path
            .extension()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
        {
            "pdf"
        } else {
            "file"
        };
        let mime = (kind == "pdf").then(|| "application/pdf".to_owned());
        let _ = flycut_core::transforms::apply_entry_hooks(
            config,
            event,
            flycut_core::transforms::TransformEntry {
                kind: kind.into(),
                mime,
                name: file_path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned()),
                path: Some(file_path.to_path_buf()),
                ..Default::default()
            },
            None,
            None,
        );
    }
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

enum Event {
    Control {
        request: Value,
        reply: Sender<Value>,
    },
    ClipboardPrepared {
        text: String,
        source_app: Option<String>,
    },
    ClipboardImage {
        mime: String,
        bytes: Vec<u8>,
    },
    ClipboardRepresentation {
        mime: String,
        bytes: Vec<u8>,
    },
    ClipboardFiles(Vec<String>),
    PastePrepared {
        index: usize,
        text: Option<String>,
    },
    Subscribe {
        events: Sender<Value>,
        reply: Sender<Value>,
    },
    Hotkey,
    Key {
        key_code: u16,
        flags: u64,
    },
    ModifiersReleased,
    Cancel,
    Menu(StatusMenuAction),
}

extern "C" fn hotkey_pressed() {
    if let Some(events) = NATIVE_EVENTS.get() {
        let _ = events.send(Event::Hotkey);
    }
}

extern "C" fn modifiers_released() {
    if let Some(events) = NATIVE_EVENTS.get() {
        let _ = events.send(Event::ModifiersReleased);
    }
}

extern "C" fn key_pressed(key_code: u16, flags: u64) {
    if let Some(events) = NATIVE_EVENTS.get() {
        let _ = events.send(Event::Key { key_code, flags });
    }
}

extern "C" fn escape_pressed() {
    if let Some(events) = NATIVE_EVENTS.get() {
        let _ = events.send(Event::Cancel);
    }
}

pub(crate) fn daemon() -> Result<()> {
    let loaded = crate::load_config();
    let config = loaded.as_ref().cloned().unwrap_or_default();
    crate::init_logging(&config.log);
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        "flycut-rs macOS daemon starting"
    );
    if let Err(error) = &loaded {
        tracing::warn!(%error, "config file unreadable; using defaults");
    }
    let mtm = MainThreadMarker::new().ok_or("macOS daemon must start on the main thread")?;
    flycut_macos::prepare_application(mtm);
    log_permissions(flycut_macos::check_permissions());

    let socket = crate::socket_path();
    if let Some(parent) = socket.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if socket.exists() {
        std::fs::remove_file(&socket)?;
    }
    let listener = UnixListener::bind(&socket)?;
    let history = crate::load_history()?;
    let (events, inbox) = mpsc::channel();
    NATIVE_EVENTS
        .set(events.clone())
        .map_err(|_| "native callbacks already initialized")?;
    spawn_listener(listener, events.clone());
    crate::http_api::start(&config.api.http, &config.mcp);

    let chord = parse_hotkey(&config.hotkey.macos)
        .map_err(|error| format!("invalid hotkey.macos {:?}: {error}", config.hotkey.macos))?;
    let _hotkey = MacHotKey::register(
        chord,
        hotkey_pressed,
        modifiers_released,
        escape_pressed,
        key_pressed,
    )?;
    let mut pasteboard = PasteboardWatcher::new(mtm);
    let platform = MacPlatform::new(mtm, &config);
    let (status_actions, status_inbox) = mpsc::channel();
    let menu_events = events.clone();
    thread::spawn(move || {
        for action in status_inbox {
            if menu_events.send(Event::Menu(action)).is_err() {
                break;
            }
        }
    });
    let mut status_item = MacStatusItem::new(
        mtm,
        status_actions,
        config.bezel.display_num,
        config.bezel.display_len,
    );
    status_item.update_history(history.entries());
    let bezel = Bezel::new(config.bezel.wraparound)
        .with_unheld(config.bezel.unheld)
        .with_stealth(config.bezel.stealth);
    let mut daemon = Daemon {
        config,
        events: events.clone(),
        chord,
        history,
        bezel,
        platform,
        status_item,
        subscribers: Vec::new(),
    };
    tracing::info!("macOS pasteboard watcher, Carbon hotkey and NSPanel bezel running");

    let mut last_theme_check = Instant::now();
    loop {
        flycut_macos::pump_events(mtm);
        if last_theme_check.elapsed() >= Duration::from_millis(250) {
            if daemon.platform.refresh_effective_theme() {
                tracing::info!("macOS effective appearance or accent changed");
            }
            last_theme_check = Instant::now();
        }
        if let Some(item) = pasteboard.poll(
            daemon.config.images.enabled,
            &daemon.config.images.mime_types,
        ) {
            match item {
                PasteboardItem::Text(text) => daemon.enqueue_capture(text),
                PasteboardItem::Image { mime, bytes } => {
                    let _ = events.send(Event::ClipboardImage { mime, bytes });
                }
                PasteboardItem::Representation { mime, bytes } => {
                    let _ = events.send(Event::ClipboardRepresentation { mime, bytes });
                }
                PasteboardItem::Files(paths) => {
                    let _ = events.send(Event::ClipboardFiles(paths));
                }
            }
        }
        if pasteboard.take_secret_hint() {
            daemon.enqueue_secret_hint();
        }
        match inbox.recv_timeout(Duration::from_millis(10)) {
            Ok(event) => {
                if daemon.handle(event)? {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = std::fs::remove_file(socket);
    Ok(())
}

fn log_permissions(permissions: flycut_macos::Permissions) {
    tracing::info!(
        accessibility = permissions.accessibility,
        post_events = permissions.post_events,
        input_monitoring = permissions.listen_events,
        "macOS privacy permissions"
    );
    if !permissions.accessibility {
        tracing::warn!("FlyCut-rs is not trusted for Accessibility: the hotkey's modifier release and paste will not work; enable FlyCut-rs in System Settings > Privacy & Security > Accessibility, then restart it");
    }
    if !permissions.post_events {
        tracing::warn!("FlyCut-rs may not post keyboard events: paste will not reach the frontmost app; enable it in System Settings > Privacy & Security > Accessibility, then restart it");
    }
    if !permissions.listen_events {
        tracing::warn!("FlyCut-rs may not monitor input: modifier release in other apps will not paste; enable it in System Settings > Privacy & Security > Input Monitoring, then restart it");
    }
}

fn spawn_listener(listener: UnixListener, events: Sender<Event>) {
    thread::spawn(move || {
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

fn serve(mut stream: UnixStream, events: &Sender<Event>) -> Result<()> {
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line)?;
    let request: Value = serde_json::from_str(&line)?;
    if request.get("version").is_some()
        && serde_json::from_value::<ApiRequest>(request.clone())
            .is_ok_and(|api_request| api_request.method == "events.subscribe")
    {
        let (reply, response) = mpsc::channel();
        let (event_sender, event_receiver) = mpsc::channel();
        events.send(Event::Subscribe {
            events: event_sender,
            reply,
        })?;
        writeln!(stream, "{}", response.recv()?)?;
        for event in event_receiver {
            writeln!(stream, "{event}")?;
        }
        return Ok(());
    }
    let (reply, response) = mpsc::channel();
    events.send(Event::Control { request, reply })?;
    writeln!(stream, "{}", response.recv()?)?;
    Ok(())
}

struct Daemon {
    config: Config,
    events: Sender<Event>,
    chord: HotKeyChord,
    history: History,
    bezel: Bezel,
    platform: MacPlatform,
    status_item: MacStatusItem,
    subscribers: Vec<Sender<Value>>,
}

impl Daemon {
    fn enqueue_secret_hint(&self) {
        let config = self.config.clone();
        thread::spawn(move || {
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
        let events = self.events.clone();
        let source_app = flycut_macos::frontmost_application_identifier();
        thread::spawn(move || {
            let view = flycut_core::hooks::HookEntry {
                text: &text,
                mime: Some("text/plain"),
                image_ref: None,
                source_app: source_app.as_deref(),
                window_class: None,
                secret_hint: false,
            };
            if let HookOutcome::Keep(text) = apply_hooks(&config, HookEvent::PreCopy, &view) {
                let _ = events.send(Event::ClipboardPrepared { text, source_app });
            }
        });
    }

    fn handle(&mut self, event: Event) -> Result<bool> {
        match event {
            Event::Control { request, reply } => {
                if request.get("version").is_some() {
                    let result = match serde_json::from_value::<ApiRequest>(request) {
                        Ok(api_request) if api_request.version == API_VERSION => {
                            match self.api(&api_request.method, &api_request.params) {
                                Ok(result) => serde_json::to_value(ApiResponse::success(&api_request, result))
                                    .unwrap_or_else(|_| json!({"version": API_VERSION, "error": "response serialization failed"})),
                                Err(error) => serde_json::to_value(ApiResponse::failure(&api_request, error.to_string()))
                                    .unwrap_or_else(|_| json!({"version": API_VERSION, "error": "request failed"})),
                            }
                        }
                        Ok(api_request) => serde_json::to_value(ApiResponse::failure(
                            &api_request,
                            "unsupported API version",
                        ))
                        .unwrap_or_else(
                            |_| json!({"version": API_VERSION, "error": "unsupported API version"}),
                        ),
                        Err(_) => json!({"version": API_VERSION, "error": "invalid API request"}),
                    };
                    let _ = reply.send(result);
                    return Ok(false);
                }
                let action = request["action"].as_str().unwrap_or("help");
                let result = self
                    .control(action, &request["payload"])
                    .unwrap_or_else(|error| json!({"error": error.to_string()}));
                let _ = reply.send(result);
            }
            Event::ClipboardPrepared { text, source_app } => {
                self.capture(text, source_app)?;
            }
            Event::ClipboardImage { mime, bytes } => {
                self.capture_image(&mime, &bytes)?;
            }
            Event::ClipboardRepresentation { mime, bytes } => {
                self.capture_representation(&mime, &bytes)?;
            }
            Event::ClipboardFiles(paths) => {
                self.capture_files(&paths)?;
            }
            Event::PastePrepared {
                index,
                text: Some(text),
            } => {
                self.paste_ready(index, text)?;
            }
            Event::PastePrepared { text: None, .. } => {}
            Event::Subscribe { events, reply } => {
                self.subscribers.push(events);
                let _ = reply.send(json!({"version": API_VERSION, "result": {"subscribed": true}}));
            }
            Event::Hotkey => {
                tracing::debug!(state = ?self.bezel.state(), "macOS hotkey pressed");
                let effect = self.bezel.show_step(
                    self.history.entries().len(),
                    self.config.bezel.sticky,
                    Step::Older,
                );
                self.apply(effect)?;
            }
            Event::Key { key_code, flags } => {
                self.key(key_code, flags)?;
            }
            Event::ModifiersReleased => {
                self.input(Input::ModifiersReleased)?;
            }
            Event::Cancel => {
                self.bezel.hide();
                self.hide()?;
            }
            Event::Menu(StatusMenuAction::Paste(index)) => {
                self.paste(index)?;
            }
            Event::Menu(StatusMenuAction::ClearHistory) => {
                self.history = History::new();
                crate::persist_history(&self.history)?;
                self.status_item.update_history(self.history.entries());
                self.bezel.hide();
                self.hide()?;
            }
            Event::Menu(StatusMenuAction::Quit) => return Ok(true),
        }
        Ok(false)
    }

    fn control(&mut self, action: &str, payload: &Value) -> Result<Value> {
        Ok(match action {
            "capture" => {
                let text = payload["text"].as_str().unwrap_or_default().to_owned();
                self.enqueue_capture(text);
                json!({"queued": true})
            }
            "history" => json!({"entries": self.history.entries()}),
            "clear" => {
                self.history = History::new();
                crate::persist_history(&self.history)?;
                self.hide()?;
                json!({"cleared": true})
            }
            "show" | "prev" => {
                let reverse = action == "prev" || payload["reverse"].as_bool() == Some(true);
                let step = if reverse { Step::Newer } else { Step::Older };
                let was_hidden = self.bezel.state() == State::Hidden;
                let effect = self.bezel.show_step(
                    self.history.entries().len(),
                    self.config.bezel.sticky,
                    step,
                );
                let result = self.apply(effect)?;
                // A show from a script or launcher has no hotkey held to release.
                let held =
                    flycut_macos::current_modifier_flags() & self.chord.event_modifier_flags();
                if was_hidden && held == 0 && self.bezel.state() != State::Hidden {
                    self.input(Input::Unheld)?;
                }
                result
            }
            "key" => {
                let name = payload["key"].as_str().unwrap_or_default();
                match name.parse::<NamedKey>()? {
                    NamedKey::Press { key_code, flags } => self.key(key_code, flags)?,
                    NamedKey::ModifiersReleased => self.input(Input::ModifiersReleased)?,
                }
            }
            "hide" | "cancel" => {
                self.bezel.hide();
                self.hide()?;
                json!({"hidden": true})
            }
            "next" => self.input(Input::Older)?,
            "previous" => self.input(Input::Newer)?,
            "home" => self.input(Input::Home)?,
            "end" => self.input(Input::End)?,
            "number" => self.input(Input::Number(usize::try_from(
                payload["index"].as_u64().unwrap_or_default(),
            )?))?,
            "delete" => self.input(Input::Delete)?,
            "paste" => self.input(Input::Commit)?,
            "favorite" => {
                let index = usize::try_from(payload["index"].as_u64().unwrap_or_default())?;
                let favorite = self
                    .history
                    .entries()
                    .get(index)
                    .is_some_and(|entry| !entry.favorite);
                let updated = self.history.set_favorite(index, favorite);
                crate::persist_history(&self.history)?;
                json!({"updated": updated, "favorite": favorite})
            }
            _ => json!({"error": "unknown action"}),
        })
    }

    fn api(&mut self, method: &str, params: &Value) -> Result<Value> {
        Ok(match method {
            "history.list" | "mcp.resources.recent" => {
                let limit = params["limit"].as_u64().unwrap_or(100).min(500) as usize;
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
                let entries: Vec<_> = self
                    .history
                    .entries()
                    .iter()
                    .filter(|entry| entry.text.to_lowercase().contains(&query))
                    .take(params["limit"].as_u64().unwrap_or(100).min(500) as usize)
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
            "clipboard.get" => json!({"entry": self.history.entries().first()}),
            "clipboard.set" => {
                let Some(text) = params["text"].as_str() else {
                    return Err("text is required".into());
                };
                self.platform.set_clipboard(text)?;
                let recorded = self.capture(text.to_owned(), None)?;
                json!({"copied": recorded})
            }
            "paste.entry" => self.paste(api_index(params)?)?,
            "history.delete" => {
                let removed = self.history.remove(api_index(params)?).is_some();
                if removed {
                    crate::persist_history(&self.history)?;
                    self.status_item.update_history(self.history.entries());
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
                    crate::persist_history(&self.history)?;
                    self.status_item.update_history(self.history.entries());
                }
                json!({"updated": updated, "favorite": favorite})
            }
            "history.clear" => {
                self.history = History::new();
                crate::persist_history(&self.history)?;
                self.hide()?;
                json!({"cleared": true})
            }
            "stats.get" => {
                let entries = self.history.entries();
                json!({"entries": entries.len(), "favorites": entries.iter().filter(|entry| entry.favorite).count(), "images": entries.iter().filter(|entry| entry.image.is_some()).count(), "text_bytes": entries.iter().map(|entry| entry.text.len()).sum::<usize>()})
            }
            _ => return Err(format!("unknown API method: {method}").into()),
        })
    }

    /// Apply a bezel key press, using the same mapping as the native key monitor.
    fn key(&mut self, key_code: u16, flags: u64) -> Result<Value> {
        let input = flycut_macos::input_for_key_code_with_bindings(
            key_code,
            flags,
            self.chord.holds_shift(),
            &self.config.ui.keys,
        );
        tracing::debug!(key_code, flags, ?input, "macOS bezel key");
        match input {
            Some(input) => self.input(input),
            None => Ok(json!({"effect": "None"})),
        }
    }

    fn input(&mut self, input: Input) -> Result<Value> {
        let effect = self.bezel.input(input, self.history.entries().len());
        self.apply(effect)
    }

    fn apply(&mut self, effect: Effect) -> Result<Value> {
        match effect {
            Effect::SelectionChanged(_) => self.render(),
            Effect::HiddenSelectionChanged(_) => {}
            Effect::Remove(index) => {
                self.history.remove(index);
                crate::persist_history(&self.history)?;
                self.status_item.update_history(self.history.entries());
                if matches!(self.bezel.state(), State::Visible { .. }) {
                    self.render();
                } else {
                    self.hide()?;
                }
            }
            Effect::Favorite(index) => {
                let favorite = self
                    .history
                    .entries()
                    .get(index)
                    .is_some_and(|entry| entry.favorite);
                let updated = self.history.set_favorite(index, !favorite);
                crate::persist_history(&self.history)?;
                self.status_item.update_history(self.history.entries());
                if matches!(self.bezel.state(), State::Visible { .. }) {
                    self.render();
                }
                return Ok(json!({"favorite": updated && !favorite}));
            }
            Effect::Paste(index) => return self.paste(index),
            Effect::Hide => self.hide()?,
            Effect::None => {}
        }
        Ok(json!({"effect": format!("{effect:?}")}))
    }

    fn render(&mut self) {
        if let State::Visible { selected, .. } = self.bezel.state() {
            if let Some(mut entry) = self.history.entries().get(selected).cloned() {
                if let Some(image) = entry.image.as_mut() {
                    let store =
                        flycut_core::image_store::ImageStore::new(crate::data_dir().join("images"));
                    let _ = store.load_thumbnail(image);
                }
                if let Some(file) = entry.file.as_mut() {
                    if file.preview_png.is_empty() {
                        if let Some(path) = file.paths.first() {
                            file.preview_png =
                                flycut_macos::quicklook_thumbnail(path).unwrap_or_default();
                        }
                    }
                }
                let theme = Theme {
                    appearance: Appearance::Dark,
                    ..Theme::default()
                };
                if let Err(error) =
                    self.platform
                        .show_bezel(&entry, selected, self.history.entries().len(), &theme)
                {
                    tracing::warn!(%error, "could not show macOS bezel");
                }
            }
        }
    }

    fn hide(&mut self) -> Result<()> {
        self.platform.hide_bezel().map_err(Into::into)
    }

    fn paste(&mut self, index: usize) -> Result<Value> {
        let Some(entry) = self.history.entries().get(index).cloned() else {
            return Ok(json!({"effect": "None"}));
        };
        self.hide()?;
        let config = self.config.clone();
        let events = self.events.clone();
        thread::spawn(move || {
            let text = if entry.image.is_some()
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
            let _ = events.send(Event::PastePrepared { index, text });
        });
        Ok(json!({"paste": "pending"}))
    }

    fn paste_ready(&mut self, index: usize, text: String) -> Result<()> {
        let text = if self.config.transforms.pipeline_on_paste {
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
        let file = self
            .history
            .entries()
            .get(index)
            .and_then(|entry| entry.file.clone());
        let image = self
            .history
            .entries()
            .get(index)
            .and_then(|entry| entry.image.clone());
        let representation = self
            .history
            .entries()
            .get(index)
            .and_then(|entry| entry.representations.first().cloned());
        let is_file = file.is_some();
        let is_representation = representation.is_some();
        let is_image = image.is_some();
        self.history
            .pasted(index, self.config.history.paste_moves_to_top);
        crate::persist_history(&self.history)?;
        self.status_item.update_history(self.history.entries());
        self.hide()?;
        self.broadcast("paste", index);
        if let Some(file) = file.filter(|_| !is_representation) {
            let Some(paths) = transform_file_paths(
                &self.config,
                &file.paths,
                &self.config.transforms.paste_pipeline,
                HookEvent::PrePaste,
                self.config.transforms.pipeline_on_paste,
            )?
            else {
                return Ok(());
            };
            self.platform.paste_files(
                &paths,
                Duration::from_millis(self.config.paste.settle_delay_ms),
            )?;
            notify_file_paths(&self.config, &paths, HookEvent::PostPaste);
        } else if let Some(representation) = representation {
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
            let input = flycut_core::transforms::TransformEntry {
                kind: kind.into(),
                mime: Some(representation.mime.clone()),
                bytes: Some(bytes),
                ..Default::default()
            };
            let flycut_core::transforms::TransformOutcome::Keep(mut entry) =
                flycut_core::transforms::apply_entry_hooks(
                    &self.config,
                    HookEvent::PrePaste,
                    input,
                    None,
                    None,
                )
            else {
                return Ok(());
            };
            if self.config.transforms.pipeline_on_paste {
                let result = flycut_core::transforms::apply_entry_pipeline(
                    &self.config,
                    entry,
                    &self.config.transforms.paste_pipeline,
                    None,
                    None,
                );
                let flycut_core::transforms::TransformOutcome::Keep(updated) = result else {
                    return Ok(());
                };
                entry = updated;
            }
            let mime = entry.mime.unwrap_or(representation.mime);
            let bytes = entry.bytes.unwrap_or_default();
            self.platform.set_representation_clipboard(&mime, &bytes)?;
            self.platform
                .paste_current_clipboard(Duration::from_millis(
                    self.config.paste.settle_delay_ms,
                ))?;
            let _ = flycut_core::transforms::apply_entry_hooks(
                &self.config,
                HookEvent::PostPaste,
                flycut_core::transforms::TransformEntry {
                    kind: kind.into(),
                    mime: Some(mime),
                    bytes: Some(bytes),
                    ..Default::default()
                },
                None,
                None,
            );
        } else if let Some(image) = image {
            thread::sleep(Duration::from_millis(self.config.paste.settle_delay_ms));
            let store = flycut_core::image_store::ImageStore::new(crate::data_dir().join("images"));
            let mut bytes = store.get(&image)?;
            let mut mime = image.mime.clone();
            let hook_result = flycut_core::transforms::apply_entry_hooks(
                &self.config,
                HookEvent::PrePaste,
                flycut_core::transforms::TransformEntry {
                    kind: "image".into(),
                    mime: Some(mime.clone()),
                    bytes: Some(bytes),
                    ..Default::default()
                },
                None,
                None,
            );
            let flycut_core::transforms::TransformOutcome::Keep(hooked) = hook_result else {
                return Ok(());
            };
            bytes = hooked.bytes.unwrap_or_default();
            mime = hooked.mime.unwrap_or(mime);
            if self.config.transforms.pipeline_on_paste {
                let result = flycut_core::transforms::apply_entry_pipeline(
                    &self.config,
                    flycut_core::transforms::TransformEntry {
                        kind: "image".into(),
                        mime: Some(mime.clone()),
                        bytes: Some(bytes),
                        ..Default::default()
                    },
                    &self.config.transforms.paste_pipeline,
                    None,
                    None,
                );
                let flycut_core::transforms::TransformOutcome::Keep(result) = result else {
                    return Ok(());
                };
                bytes = result.bytes.unwrap_or_default();
                mime = result.mime.unwrap_or(mime);
            }
            self.platform.paste_image(
                &mime,
                &bytes,
                Duration::from_millis(self.config.paste.settle_delay_ms),
            )?;
            let _ = flycut_core::transforms::apply_entry_hooks(
                &self.config,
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
            thread::sleep(Duration::from_millis(self.config.paste.settle_delay_ms));
            self.platform.paste(&text, "CMD V")?;
        }
        if !is_file && !is_representation && !is_image {
            let config = self.config.clone();
            thread::spawn(move || {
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
        Ok(())
    }

    fn capture(&mut self, text: String, source_app: Option<String>) -> Result<bool> {
        let timestamp = u64::try_from(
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
                None,
            )
        } else {
            text
        };
        let post_copy_text = text.clone();
        let recorded = self.history.capture(
            text,
            timestamp,
            self.config.history.remember_num,
            self.config.history.remove_duplicates,
        );
        if recorded {
            crate::persist_history(&self.history)?;
            self.status_item.update_history(self.history.entries());
            let config = self.config.clone();
            thread::spawn(move || {
                let view = flycut_core::hooks::HookEntry {
                    text: &post_copy_text,
                    mime: Some("text/plain"),
                    image_ref: None,
                    source_app: source_app.as_deref(),
                    window_class: None,
                    secret_hint: false,
                };
                let _ = apply_hooks(&config, HookEvent::PostCopy, &view);
            });
            self.broadcast("copy", 0);
        }
        Ok(recorded)
    }

    fn capture_image(&mut self, mime: &str, bytes: &[u8]) -> Result<bool> {
        if !self.config.images.enabled
            || !self.config.images.accepts_mime(mime)
            || bytes.len() > self.config.images.max_bytes
        {
            return Ok(false);
        }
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
        let timestamp = u64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_millis(),
        )?;
        let recorded = self.history.capture_image(
            image,
            timestamp,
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
            crate::persist_history(&self.history)?;
            self.status_item.update_history(self.history.entries());
            tracing::info!(mime, bytes = bytes.len(), "captured image entry");
            self.broadcast("copy", 0);
        }
        Ok(recorded)
    }

    fn capture_representation(&mut self, mime: &str, bytes: &[u8]) -> Result<bool> {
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
            return Ok(false);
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
                return Ok(false);
            }
        };
        if mime == "application/pdf" {
            let directory = crate::data_dir().join("clipboard-pdfs");
            std::fs::create_dir_all(&directory)?;
            let timestamp = u64::try_from(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_millis(),
            )?;
            let path = directory.join(format!("{}-{timestamp}.pdf", std::process::id()));
            std::fs::write(&path, &bytes)?;
            let preview_png =
                flycut_macos::quicklook_thumbnail(&path.to_string_lossy()).unwrap_or_default();
            let file = flycut_core::history::FileEntry {
                paths: vec![path.to_string_lossy().into_owned()],
                name: "Clipboard PDF".to_owned(),
                kind: "pdf".to_owned(),
                size_bytes: bytes.len() as u64,
                preview_png,
            };
            let recorded = self.history.capture_files(
                file,
                timestamp,
                self.config.history.remember_num,
                self.config.history.remember_num,
                self.config.history.remove_duplicates,
            );
            if recorded {
                self.history.attach_representation(0, representation);
                crate::persist_history(&self.history)?;
                self.status_item.update_history(self.history.entries());
                self.broadcast("copy", 0);
            }
            return Ok(recorded);
        }
        let name = "Clipboard PDF".to_owned();
        let timestamp = u64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_millis(),
        )?;
        let recorded = self.history.capture(
            name,
            timestamp,
            self.config.history.remember_num,
            self.config.history.remove_duplicates,
        );
        if recorded {
            self.history.attach_representation(0, representation);
            crate::persist_history(&self.history)?;
            self.status_item.update_history(self.history.entries());
            self.broadcast("copy", 0);
        }
        Ok(recorded)
    }

    fn capture_files(&mut self, paths: &[String]) -> Result<bool> {
        let Some(paths) = transform_file_paths(
            &self.config,
            paths,
            &self.config.transforms.copy_pipeline,
            HookEvent::PreCopy,
            self.config.transforms.pipeline_on_copy,
        )?
        else {
            return Ok(false);
        };
        let Some(first_path) = paths.first() else {
            return Ok(false);
        };
        let mut size_bytes = 0_u64;
        for path in &paths {
            if let Ok(metadata) = std::fs::metadata(path) {
                size_bytes = size_bytes.saturating_add(metadata.len());
            }
        }
        let first = std::path::Path::new(first_path);
        let name = first.file_name().map_or_else(
            || first_path.clone(),
            |value| value.to_string_lossy().into_owned(),
        );
        let kind = if first.is_dir() {
            "Folder".to_owned()
        } else {
            first.extension().map_or_else(
                || "File".to_owned(),
                |value| value.to_string_lossy().to_string(),
            )
        };
        let previews: Vec<Vec<u8>> = paths
            .iter()
            .take(4)
            .filter_map(|path| flycut_macos::quicklook_thumbnail(path).ok())
            .collect();
        let preview_png = flycut_render::compose_thumbnail_grid(&previews).unwrap_or_default();
        let file = flycut_core::history::FileEntry {
            paths: paths.clone(),
            name,
            kind,
            size_bytes,
            preview_png,
        };
        let timestamp = u64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_millis(),
        )?;
        let recorded = self.history.capture_files(
            file,
            timestamp,
            self.config.history.remember_num,
            self.config.history.remember_num,
            self.config.history.remove_duplicates,
        );
        if recorded {
            crate::persist_history(&self.history)?;
            self.status_item.update_history(self.history.entries());
            self.broadcast("copy", 0);
            notify_file_paths(&self.config, &paths, HookEvent::PostCopy);
        }
        Ok(recorded)
    }

    fn broadcast(&mut self, event: &str, index: usize) {
        self.subscribers.retain(|subscriber| {
            subscriber
                .send(json!({"version": API_VERSION, "event": event, "index": index}))
                .is_ok()
        });
    }
}
