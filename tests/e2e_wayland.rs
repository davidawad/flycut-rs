//! Headless Wayland end-to-end test of copy, bezel cycling, and paste on release.
//!
//! Runs sway with the headless wlroots backend, the real daemon, an xdg-shell
//! test client that pastes on Ctrl+V, and a virtual keyboard that plays the
//! user. Skips when `sway` is not installed unless `FLYCUT_E2E_REQUIRE=1`;
//! `ci/e2e-wayland.sh` provides sway and requires the test to run.
//!
//! Scenarios: V taps delivered to the bezel; repeated `ctl show` while the
//! modifiers stay held, as Hyprland's bind delivers them, with `--reverse`;
//! `ctl show` with nothing held stays open until Return; Escape cancels. Every
//! paste must carry the entry on both the clipboard and the primary selection,
//! and the daemon's default (info) log must never contain entry text.

#![cfg(target_os = "linux")]

use std::{
    error::Error,
    fs,
    io::Read,
    os::{
        fd::AsFd,
        unix::{fs::PermissionsExt, net::UnixStream},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

use flycut_linux::paste::{parse_chord, VirtualKeyboardSink, WaylandKeyboard};
use wayland_client::{
    globals::{registry_queue_init, GlobalListContents},
    protocol::{
        wl_buffer::{self, WlBuffer},
        wl_compositor::{self, WlCompositor},
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::{self, WlDataDeviceManager},
        wl_data_offer::{self, WlDataOffer},
        wl_keyboard::{self, KeyState, WlKeyboard},
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
        wl_shm::{self, WlShm},
        wl_shm_pool::{self, WlShmPool},
        wl_surface::{self, WlSurface},
    },
    Connection, Dispatch, QueueHandle, WEnum,
};
use wayland_protocols::{
    wp::primary_selection::zv1::client::{
        zwp_primary_selection_device_manager_v1::{self, ZwpPrimarySelectionDeviceManagerV1},
        zwp_primary_selection_device_v1::{self, ZwpPrimarySelectionDeviceV1},
        zwp_primary_selection_offer_v1::{self, ZwpPrimarySelectionOfferV1},
    },
    xdg::shell::client::{
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::{self, XdgToplevel},
        xdg_wm_base::{self, XdgWmBase},
    },
};

type TestResult<T> = Result<T, Box<dyn Error>>;

const KEY_ESC: u32 = 1;
const KEY_ENTER: u32 = 28;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_V: u32 = 47;
const KEY_LEFTMETA: u32 = 125;
const SHIFT: u32 = 1;
const CONTROL: u32 = 1 << 2;
const SUPER: u32 = 1 << 6;
const TIMEOUT: Duration = Duration::from_secs(10);

#[test]
fn bezel_cycles_and_pastes_third_newest_on_modifier_release() {
    let Some(sway) = find_sway() else {
        let required = std::env::var_os("FLYCUT_E2E_REQUIRE").is_some_and(|value| value == "1");
        assert!(!required, "FLYCUT_E2E_REQUIRE=1 but sway is not installed");
        eprintln!("skipping: sway not found (set FLYCUT_E2E_SWAY or run ci/e2e-wayland.sh)");
        return;
    };
    let result = run(&sway);
    assert!(result.is_ok(), "end-to-end run failed: {result:?}");
    assert_eq!(
        result.ok(),
        Some(vec!["alpha", "gamma", "alpha"]),
        "pastes: third-newest by V taps, then by repeated show and --reverse, then sticky Return"
    );
}

fn run(sway: &Path) -> TestResult<Vec<&'static str>> {
    let session = Session::start(sway)?;
    // The headless seat has no keyboard until this virtual one plays the user.
    let mut keyboard = WaylandKeyboard::connect()?;
    let (_, keymap) = parse_chord("SUPER V").map_err(|error| format!("{error:?}"))?;
    keyboard.try_keymap(keymap)?;

    let (client_events, client_inbox) = mpsc::channel();
    spawn_test_client(client_events)?;
    wait_for(&client_inbox, |event| *event == ClientEvent::Focus(true))?;

    let daemon = session.spawn_daemon()?;
    session.wait_until(|| session.history().is_ok())?;

    let clipboard = flycut_linux::clipboard::spawn_watcher(|_| {})?;
    for text in ["alpha", "beta", "gamma"] {
        clipboard.set_selection(text.to_owned())?;
        session.wait_until(|| {
            session
                .history()
                .is_ok_and(|entries| entries.first().map(String::as_str) == Some(text))
        })?;
    }
    let mut pasted = Vec::new();

    // 1. V taps reach the bezel (compositors that deliver keys to it).
    // Hold the default SUPER SHIFT V hotkey's modifiers, as Hyprland's bind would.
    hold(&mut keyboard, true);
    expect_reply(&session.ctl(&["show"])?, "SelectionChanged(0)")?;
    wait_for(&client_inbox, |event| *event == ClientEvent::Focus(false))?;
    for _ in 0..2 {
        tap(&mut keyboard, KEY_V);
    }
    hold(&mut keyboard, false);
    pasted.push(expect_paste(&client_inbox, &session, "alpha")?);

    // 2. Hyprland's bind wins over the bezel's keyboard: every further V tap
    //    arrives as another `ctl show`, which steps older; --reverse steps newer.
    hold(&mut keyboard, true);
    expect_reply(&session.ctl(&["show"])?, "SelectionChanged(0)")?;
    wait_for(&client_inbox, |event| *event == ClientEvent::Focus(false))?;
    expect_reply(&session.ctl(&["show"])?, "SelectionChanged(1)")?;
    expect_reply(&session.ctl(&["show"])?, "SelectionChanged(2)")?;
    expect_reply(&session.ctl(&["show", "--reverse"])?, "SelectionChanged(1)")?;
    hold(&mut keyboard, false);
    // History was alpha, gamma, beta; entry 1 is gamma.
    pasted.push(expect_paste(&client_inbox, &session, "gamma")?);

    // 3. `ctl show` with nothing held (launcher, terminal) must not paste at
    //    once: bezel.unheld = sticky keeps it open until Return.
    expect_reply(&session.ctl(&["show"])?, "SelectionChanged(0)")?;
    wait_for(&client_inbox, |event| *event == ClientEvent::Focus(false))?;
    if let Ok(event) = client_inbox.recv_timeout(Duration::from_millis(500)) {
        return Err(format!("unheld show should stay open, client saw {event:?}").into());
    }
    expect_reply(&session.ctl(&["show"])?, "SelectionChanged(1)")?;
    tap(&mut keyboard, KEY_ENTER);
    // History was gamma, alpha, beta; entry 1 is alpha.
    pasted.push(expect_paste(&client_inbox, &session, "alpha")?);
    let history = session.history()?;

    // 4. Escape dismisses the bezel without pasting, even after cycling.
    keyboard.key(KEY_LEFTMETA, 1);
    keyboard.modifiers(SUPER);
    session.ctl(&["show"])?;
    wait_for(&client_inbox, |event| *event == ClientEvent::Focus(false))?;
    tap(&mut keyboard, KEY_V);
    tap(&mut keyboard, KEY_ESC);
    wait_for(&client_inbox, |event| *event == ClientEvent::Focus(true))?;
    keyboard.key(KEY_LEFTMETA, 0);
    keyboard.modifiers(0);
    if let Ok(event) = client_inbox.recv_timeout(Duration::from_millis(500)) {
        return Err(format!("escape should not paste, client saw {event:?}").into());
    }
    if session.history()? != history {
        return Err("escape changed history".into());
    }

    // 5. Without RUST_LOG the daemon logs at info, and never entry text.
    drop(daemon);
    let log = fs::read_to_string(session.root.join("daemon.log"))?;
    for wanted in ["control daemon listening", "pasting selected entry"] {
        if !log.contains(wanted) {
            return Err(format!("default log lacks {wanted:?}:\n{log}").into());
        }
    }
    if let Some(text) = ["alpha", "beta", "gamma"]
        .iter()
        .find(|text| log.contains(*text))
    {
        return Err(format!("daemon log contains entry text {text:?}:\n{log}").into());
    }
    Ok(pasted)
}

/// Press (or release, in reverse order) the SUPER SHIFT hotkey modifiers.
fn hold(keyboard: &mut WaylandKeyboard, down: bool) {
    if down {
        keyboard.key(KEY_LEFTMETA, 1);
        keyboard.modifiers(SUPER);
        keyboard.key(KEY_LEFTSHIFT, 1);
        keyboard.modifiers(SUPER | SHIFT);
        thread::sleep(Duration::from_millis(100));
    } else {
        keyboard.key(KEY_LEFTSHIFT, 0);
        keyboard.modifiers(SUPER);
        keyboard.key(KEY_LEFTMETA, 0);
        keyboard.modifiers(0);
    }
}

fn tap(keyboard: &mut WaylandKeyboard, key: u32) {
    keyboard.key(key, 1);
    thread::sleep(Duration::from_millis(30));
    keyboard.key(key, 0);
    thread::sleep(Duration::from_millis(30));
}

fn expect_reply(reply: &str, wanted: &str) -> TestResult<()> {
    if reply.contains(wanted) {
        Ok(())
    } else {
        Err(format!("ctl replied {reply}, wanted {wanted}").into())
    }
}

/// Wait for a paste and check the clipboard, the primary selection, and history.
fn expect_paste(
    inbox: &Receiver<ClientEvent>,
    session: &Session,
    wanted: &'static str,
) -> TestResult<&'static str> {
    let event = wait_for(inbox, |event| matches!(event, ClientEvent::Pasted { .. }))?;
    let ClientEvent::Pasted { clipboard, primary } = event else {
        return Err("unexpected client event".into());
    };
    if clipboard != wanted {
        return Err(format!("pasted {clipboard:?}, wanted {wanted:?}").into());
    }
    if primary.as_deref() != Some(wanted) {
        return Err(format!("primary selection is {primary:?}, wanted {wanted:?}").into());
    }
    let history = session.history()?;
    if history.first().map(String::as_str) != Some(wanted) {
        return Err(format!("pasted entry was not moved to top: {history:?}").into());
    }
    Ok(wanted)
}

fn find_sway() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("FLYCUT_E2E_SWAY") {
        return Some(PathBuf::from(path));
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|directory| directory.join("sway"))
        .find(|candidate| candidate.is_file())
}

fn wait_for(
    inbox: &Receiver<ClientEvent>,
    wanted: impl Fn(&ClientEvent) -> bool,
) -> TestResult<ClientEvent> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let event = inbox
            .recv_timeout(remaining)
            .map_err(|error| format!("waiting for test client: {error}"))?;
        if wanted(&event) {
            return Ok(event);
        }
    }
}

/// A headless sway instance with private runtime, config, and data directories.
struct Session {
    root: PathBuf,
    compositor: Child,
}

impl Session {
    fn start(sway: &Path) -> TestResult<Self> {
        let root = std::env::temp_dir().join(format!("flycut-e2e-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for directory in ["run", "config/flycut-rs", "data", "home"] {
            fs::create_dir_all(root.join(directory))?;
        }
        fs::set_permissions(root.join("run"), fs::Permissions::from_mode(0o700))?;
        fs::write(root.join("sway.conf"), "xwayland disable\n")?;
        fs::write(
            root.join("config/flycut-rs/config.json"),
            r#"{"linux":{"backend":"wayland"},"paste":{"settle_delay_ms":200}}"#,
        )?;
        let compositor = Command::new(sway)
            .arg("-c")
            .arg(root.join("sway.conf"))
            .env("XDG_RUNTIME_DIR", root.join("run"))
            .env("WLR_BACKENDS", "headless")
            .env("WLR_RENDERER", "pixman")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .env_remove("SWAYSOCK")
            .stdout(Stdio::null())
            .stderr(fs::File::create(root.join("sway.log"))?)
            .spawn()?;
        let session = Self { root, compositor };
        session.wait_until(|| session.wayland_display().is_some())?;
        let display = session
            .wayland_display()
            .ok_or("sway did not create a Wayland socket")?;
        // In-process clients (test window, clipboard, keyboard) connect through the environment.
        std::env::set_var("XDG_RUNTIME_DIR", session.root.join("run"));
        std::env::set_var("WAYLAND_DISPLAY", display);
        Ok(session)
    }

    fn wayland_display(&self) -> Option<String> {
        fs::read_dir(self.root.join("run"))
            .ok()?
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .find(|name| name.starts_with("wayland-") && Path::new(name).extension().is_none())
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_flycut-rs"));
        command
            .env("XDG_RUNTIME_DIR", self.root.join("run"))
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("XDG_DATA_HOME", self.root.join("data"))
            .env("HOME", self.root.join("home"))
            .env_remove("DISPLAY")
            .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
            .env_remove("DBUS_SESSION_BUS_ADDRESS");
        command
    }

    fn spawn_daemon(&self) -> TestResult<ChildGuard> {
        let child = self
            .command()
            .arg("daemon")
            .env_remove("RUST_LOG")
            .stdout(fs::File::create(self.root.join("daemon.log"))?)
            .stderr(Stdio::null())
            .spawn()?;
        Ok(ChildGuard(child))
    }

    fn ctl(&self, args: &[&str]) -> TestResult<String> {
        let output = self.command().arg("ctl").args(args).output()?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
        }
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    }

    fn history(&self) -> TestResult<Vec<String>> {
        let reply: serde_json::Value = serde_json::from_str(&self.ctl(&["history"])?)?;
        Ok(reply["entries"]
            .as_array()
            .ok_or("history reply has no entries")?
            .iter()
            .filter_map(|entry| entry["text"].as_str().map(str::to_owned))
            .collect())
    }

    fn wait_until(&self, mut ready: impl FnMut() -> bool) -> TestResult<()> {
        let deadline = Instant::now() + TIMEOUT;
        while !ready() {
            if Instant::now() > deadline {
                let log = fs::read_to_string(self.root.join("daemon.log")).unwrap_or_default();
                return Err(format!("timed out; daemon log:\n{log}").into());
            }
            thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.compositor.kill();
        let _ = self.compositor.wait();
        if std::env::var_os("FLYCUT_E2E_KEEP").is_none() {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// What the xdg-shell test client observed.
#[derive(Clone, Debug, Eq, PartialEq)]
enum ClientEvent {
    /// Keyboard focus entered (`true`) or left (`false`) the client window.
    Focus(bool),
    /// Ctrl+V arrived; the client read the clipboard and the primary selection.
    Pasted {
        clipboard: String,
        primary: Option<String>,
    },
}

/// A toplevel window that reads the clipboard when it receives Ctrl+V.
struct TestClient {
    events: Sender<ClientEvent>,
    shm: WlShm,
    surface: WlSurface,
    data_device_manager: WlDataDeviceManager,
    data_device: Option<WlDataDevice>,
    keyboard: Option<WlKeyboard>,
    selection: Option<WlDataOffer>,
    primary_device: Option<ZwpPrimarySelectionDeviceV1>,
    primary: Option<ZwpPrimarySelectionOfferV1>,
    depressed: u32,
    buffer: Option<WlBuffer>,
    root: PathBuf,
}

fn spawn_test_client(events: Sender<ClientEvent>) -> TestResult<()> {
    let connection = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<TestClient>(&connection)?;
    let qh = queue.handle();
    let compositor: WlCompositor = globals.bind(&qh, 4..=4, ())?;
    let wm_base: XdgWmBase = globals.bind(&qh, 1..=1, ())?;
    let seat: WlSeat = globals.bind(&qh, 1..=5, ())?;
    let surface = compositor.create_surface(&qh, ());
    let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg_surface.get_toplevel(&qh, ());
    toplevel.set_title("flycut-e2e-target".into());
    surface.commit();
    let mut client = TestClient {
        events,
        shm: globals.bind(&qh, 1..=1, ())?,
        surface,
        data_device_manager: globals.bind(&qh, 3..=3, ())?,
        data_device: None,
        keyboard: None,
        selection: None,
        primary_device: None,
        primary: None,
        depressed: 0,
        buffer: None,
        root: PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").ok_or("no XDG_RUNTIME_DIR")?),
    };
    client.data_device = Some(client.data_device_manager.get_data_device(&seat, &qh, ()));
    let primary_manager: ZwpPrimarySelectionDeviceManagerV1 = globals.bind(&qh, 1..=1, ())?;
    client.primary_device = Some(primary_manager.get_device(&seat, &qh, ()));
    thread::spawn(move || {
        // Keep the window objects alive for the life of the dispatch loop.
        let _objects = (wm_base, xdg_surface, toplevel, seat, primary_manager);
        while queue.blocking_dispatch(&mut client).is_ok() {}
    });
    Ok(())
}

impl TestClient {
    fn draw(&mut self, qh: &QueueHandle<Self>) -> TestResult<()> {
        const SIZE: i32 = 64;
        let path = self.root.join("e2e-client-buffer");
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)?;
        file.set_len(u64::try_from(SIZE * SIZE * 4)?)?;
        fs::remove_file(&path)?;
        let pool = self.shm.create_pool(file.as_fd(), SIZE * SIZE * 4, qh, ());
        let buffer = pool.create_buffer(0, SIZE, SIZE, SIZE * 4, wl_shm::Format::Argb8888, qh, ());
        pool.destroy();
        self.surface.attach(Some(&buffer), 0, 0);
        self.surface.damage(0, 0, SIZE, SIZE);
        self.surface.commit();
        self.buffer = Some(buffer);
        Ok(())
    }

    fn paste(&self, connection: &Connection) -> TestResult<String> {
        let offer = self.selection.as_ref().ok_or("no clipboard selection")?;
        let (mut reader, writer) = UnixStream::pair()?;
        offer.receive("text/plain;charset=utf-8".into(), writer.as_fd());
        drop(writer);
        connection.flush()?;
        let mut text = String::new();
        reader.read_to_string(&mut text)?;
        Ok(text)
    }

    /// Read the primary selection, as Alacritty's Shift+Insert does.
    fn paste_primary(&self, connection: &Connection) -> TestResult<Option<String>> {
        let Some(offer) = self.primary.as_ref() else {
            return Ok(None);
        };
        let (mut reader, writer) = UnixStream::pair()?;
        offer.receive("text/plain;charset=utf-8".into(), writer.as_fd());
        drop(writer);
        connection.flush()?;
        let mut text = String::new();
        reader.read_to_string(&mut text)?;
        Ok(Some(text))
    }
}

impl Dispatch<WlKeyboard, ()> for TestClient {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        connection: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter { .. } => {
                let _ = state.events.send(ClientEvent::Focus(true));
            }
            wl_keyboard::Event::Leave { .. } => {
                let _ = state.events.send(ClientEvent::Focus(false));
            }
            wl_keyboard::Event::Modifiers { mods_depressed, .. } => {
                state.depressed = mods_depressed;
            }
            wl_keyboard::Event::Key {
                key: KEY_V,
                state: WEnum::Value(KeyState::Pressed),
                ..
            } if state.depressed & CONTROL != 0 => {
                match (state.paste(connection), state.paste_primary(connection)) {
                    (Ok(clipboard), Ok(primary)) => {
                        let _ = state
                            .events
                            .send(ClientEvent::Pasted { clipboard, primary });
                    }
                    (Err(error), _) | (_, Err(error)) => {
                        eprintln!("test client paste failed: {error}");
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, ()> for TestClient {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        {
            if capabilities.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
        }
    }
}

impl Dispatch<XdgWmBase, ()> for TestClient {
    fn event(
        _: &mut Self,
        wm_base: &XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for TestClient {
    fn event(
        state: &mut Self,
        xdg_surface: &XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            if let Err(error) = state.draw(qh) {
                eprintln!("test client draw failed: {error}");
            }
        }
    }
}

impl Dispatch<WlDataDevice, ()> for TestClient {
    fn event(
        state: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_device::Event::Selection { id } = event {
            if let Some(previous) = std::mem::replace(&mut state.selection, id) {
                previous.destroy();
            }
        }
    }

    wayland_client::event_created_child!(TestClient, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

impl Dispatch<ZwpPrimarySelectionDeviceV1, ()> for TestClient {
    fn event(
        state: &mut Self,
        _: &ZwpPrimarySelectionDeviceV1,
        event: zwp_primary_selection_device_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_primary_selection_device_v1::Event::Selection { id } = event {
            if let Some(previous) = std::mem::replace(&mut state.primary, id) {
                previous.destroy();
            }
        }
    }

    wayland_client::event_created_child!(TestClient, ZwpPrimarySelectionDeviceV1, [
        zwp_primary_selection_device_v1::EVT_DATA_OFFER_OPCODE => (ZwpPrimarySelectionOfferV1, ()),
    ]);
}

/// Implement `Dispatch` for objects whose events the test client ignores.
macro_rules! ignore_events {
    ($($interface:ty => $event:ty),* $(,)?) => {
        $(
            impl Dispatch<$interface, ()> for TestClient {
                fn event(
                    _: &mut Self,
                    _: &$interface,
                    _: $event,
                    (): &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                }
            }
        )*
    };
}

ignore_events!(
    WlCompositor => wl_compositor::Event,
    WlSurface => wl_surface::Event,
    WlShm => wl_shm::Event,
    WlShmPool => wl_shm_pool::Event,
    WlBuffer => wl_buffer::Event,
    XdgToplevel => xdg_toplevel::Event,
    WlDataDeviceManager => wl_data_device_manager::Event,
    WlDataOffer => wl_data_offer::Event,
    ZwpPrimarySelectionDeviceManagerV1 => zwp_primary_selection_device_manager_v1::Event,
    ZwpPrimarySelectionOfferV1 => zwp_primary_selection_offer_v1::Event,
);

impl Dispatch<WlRegistry, GlobalListContents> for TestClient {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
