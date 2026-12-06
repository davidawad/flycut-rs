use flycut_core::bezel::Input;
use flycut_core::{
    bezel::{Bezel, Effect, Step},
    config::Config,
    history::Entry,
};
use flycut_x11::{input_for_keysym, Command, ModifierTracker};
use std::{
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use x11rb::{
    connection::Connection,
    protocol::xproto::{
        self, AtomEnum, ChangeWindowAttributesAux, ConnectionExt, CreateWindowAux, EventMask,
        PropMode, WindowClass,
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as WrapperConnectionExt,
};

#[test]
fn x11_keysym_navigation_matches_shared_bezel_actions() {
    assert_eq!(input_for_keysym(0x76, false), Some(Input::Older));
    assert_eq!(input_for_keysym(0x76, true), Some(Input::Newer));
    assert_eq!(input_for_keysym(0xff54, false), Some(Input::Older));
    assert_eq!(input_for_keysym(0xff52, false), Some(Input::Newer));
    assert_eq!(input_for_keysym(0xff1b, false), Some(Input::Cancel));
    assert_eq!(input_for_keysym(0xff0d, false), Some(Input::Commit));
}

#[test]
fn x11_modifier_release_is_emitted_once_after_a_held_chord() {
    let mut tracker = ModifierTracker::default();
    assert_eq!(tracker.update(0), None);
    assert_eq!(tracker.update(0x40), None);
    assert_eq!(tracker.update(0x01), None);
    assert_eq!(tracker.update(0), Some(Input::ModifiersReleased));
    assert_eq!(tracker.update(0), None);
}

#[test]
fn xvfb_clipboard_cycle_and_paste_round_trip() {
    let Ok(display) = std::env::var("DISPLAY") else {
        eprintln!("X11 round-trip skipped: DISPLAY is unset (run with Xvfb)");
        return;
    };
    let _display_guard = display;
    let (connection, screen_num) = RustConnection::connect(None).expect("X server is reachable");
    let screen = &connection.setup().roots[screen_num];
    let root = screen.root;
    let clipboard = atom(&connection, b"CLIPBOARD");
    let utf8 = atom(&connection, b"UTF8_STRING");
    let targets = atom(&connection, b"TARGETS");
    let property = atom(&connection, b"FLYCUT_TEST_SELECTION");
    let client = window(&connection, root, screen.root_depth, screen.root_visual);
    connection
        .change_property8(
            PropMode::REPLACE,
            client,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            b"roundtrip\0TestClient\0",
        )
        .expect("set test client class");
    connection
        .change_window_attributes(
            client,
            &ChangeWindowAttributesAux::new()
                .event_mask(EventMask::KEY_PRESS | EventMask::PROPERTY_CHANGE),
        )
        .expect("select test client events");
    connection.map_window(client).expect("map test client");
    connection
        .set_input_focus(xproto::InputFocus::PARENT, client, 0_u32)
        .expect("focus test client");

    let sources = [
        window(&connection, root, screen.root_depth, screen.root_visual),
        window(&connection, root, screen.root_depth, screen.root_visual),
        window(&connection, root, screen.root_depth, screen.root_visual),
    ];
    let clipboard_events = Arc::new(Mutex::new(Vec::<String>::new()));
    let clipboard_sink = Arc::clone(&clipboard_events);
    let (activation_tx, activation_rx) = mpsc::channel();
    let entries = Arc::new(vec![entry("newest"), entry("middle"), entry("oldest")]);
    let entries_for_activation = Arc::clone(&entries);
    let state = Arc::new(Mutex::new(Bezel::new(false)));
    let state_for_activation = Arc::clone(&state);
    let frontend_slot = Arc::new(Mutex::new(None));
    let activation_slot = Arc::clone(&frontend_slot);
    let frontend = flycut_x11::spawn(
        &Config::default(),
        move || {
            let _ = activation_tx.send(());
            let effect = state_for_activation
                .lock()
                .expect("bezel state lock")
                .show_step(entries_for_activation.len(), false, Step::Older);
            send_effect(&activation_slot, &entries_for_activation, effect);
        },
        {
            let state = Arc::clone(&state);
            let entries = Arc::clone(&entries);
            let input_slot = Arc::clone(&frontend_slot);
            move |input| {
                let effect = state
                    .lock()
                    .expect("bezel state lock")
                    .input(input, entries.len());
                send_effect(&input_slot, &entries, effect);
            }
        },
        move |text| {
            clipboard_sink
                .lock()
                .expect("clipboard event lock")
                .push(text)
        },
    )
    .expect("X11 frontend starts under Xvfb");
    *frontend_slot.lock().expect("frontend handle lock") = Some(frontend.clone());

    for (source, text) in sources.into_iter().zip(["oldest", "middle", "newest"]) {
        connection
            .set_selection_owner(source, clipboard, 0_u32)
            .expect("own CLIPBOARD");
        connection.flush().expect("flush selection owner");
        wait_for(&connection, Duration::from_secs(2), || {
            service_selection_requests(
                &connection,
                &sources,
                &["oldest", "middle", "newest"],
                clipboard,
                targets,
                utf8,
            )
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if clipboard_events
                .lock()
                .expect("clipboard event lock")
                .last()
                .is_some_and(|value| value == text)
            {
                break;
            }
            service_selection_requests(
                &connection,
                &sources,
                &["oldest", "middle", "newest"],
                clipboard,
                targets,
                utf8,
            );
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            clipboard_events
                .lock()
                .expect("clipboard event lock")
                .last()
                .map(String::as_str),
            Some(text)
        );
    }
    assert_eq!(
        clipboard_events.lock().expect("clipboard event lock").len(),
        3
    );

    let key_v = keycode(&connection, 0x56);
    let key_shift = keycode(&connection, 0xffe1);
    let key_super = keycode(&connection, 0xffeb);
    fake_key(&connection, xproto::KEY_PRESS_EVENT, key_super);
    fake_key(&connection, xproto::KEY_PRESS_EVENT, key_shift);
    fake_key(&connection, xproto::KEY_PRESS_EVENT, key_v);
    fake_key(&connection, xproto::KEY_RELEASE_EVENT, key_v);
    connection.flush().expect("trigger global shortcut");
    activation_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("global shortcut activates bezel");
    thread::sleep(Duration::from_millis(30));
    for _ in 0..2 {
        fake_key(&connection, xproto::KEY_PRESS_EVENT, key_v);
        fake_key(&connection, xproto::KEY_RELEASE_EVENT, key_v);
    }
    fake_key(&connection, xproto::KEY_RELEASE_EVENT, key_shift);
    fake_key(&connection, xproto::KEY_RELEASE_EVENT, key_super);
    connection.flush().expect("cycle and release modifiers");

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut pasted = false;
    while Instant::now() < deadline && !pasted {
        while let Some(event) = connection.poll_for_event().expect("poll X events") {
            if let x11rb::protocol::Event::KeyPress(event) = event {
                if event.detail == key_v
                    && u16::from(event.state) & u16::from(xproto::KeyButMask::CONTROL) != 0
                {
                    pasted = true;
                }
            }
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(pasted, "test client received the synthesized paste chord");
    connection
        .convert_selection(client, clipboard, utf8, property, 0_u32)
        .expect("request pasted clipboard text");
    connection.flush().expect("flush clipboard read request");
    let pasted_text = wait_for_property(&connection, client, property, Duration::from_secs(2));
    assert_eq!(pasted_text, "oldest");
}

fn entry(text: &str) -> Entry {
    Entry {
        id: Default::default(),
        revision: 1,
        metadata: Default::default(),
        text: text.into(),
        captured_at_ms: 0,
        favorite: false,
        image: None,
        file: None,
        representations: Vec::new(),
    }
}

fn send_effect(
    slot: &Arc<Mutex<Option<flycut_x11::FrontendHandle>>>,
    entries: &[Entry],
    effect: Effect,
) {
    let handle = slot.lock().expect("frontend handle lock").clone();
    let Some(handle) = handle else {
        return;
    };
    match effect {
        Effect::SelectionChanged(selected) => {
            let _ = handle.send(Command::Show {
                entries: entries.to_vec(),
                selected,
                sticky: false,
            });
        }
        Effect::Paste(selected) => {
            if let Some(entry) = entries.get(selected) {
                let _ = handle.send(Command::Paste {
                    text: entry.text.clone(),
                    chord: "CTRL V".into(),
                    settle_delay: Duration::from_millis(10),
                    primary: false,
                });
            }
        }
        Effect::Hide => {
            let _ = handle.send(Command::Hide);
        }
        Effect::Remove(_)
        | Effect::Favorite(_)
        | Effect::HiddenSelectionChanged(_)
        | Effect::None => {}
    }
}

fn atom(connection: &RustConnection, name: &[u8]) -> u32 {
    connection
        .intern_atom(false, name)
        .expect("intern atom")
        .reply()
        .expect("atom reply")
        .atom
}

fn window(connection: &RustConnection, root: u32, depth: u8, visual: u32) -> u32 {
    let id = connection.generate_id().expect("allocate window");
    connection
        .create_window(
            depth,
            id,
            root,
            0,
            0,
            20,
            20,
            0,
            WindowClass::INPUT_OUTPUT,
            visual,
            &CreateWindowAux::new(),
        )
        .expect("create X11 test window");
    connection.map_window(id).expect("map X11 test window");
    id
}

fn keycode(connection: &RustConnection, keysym: u32) -> u8 {
    let setup = connection.setup();
    let count = setup.max_keycode - setup.min_keycode + 1;
    let mapping = connection
        .get_keyboard_mapping(setup.min_keycode, count)
        .expect("keyboard map")
        .reply()
        .expect("keyboard map reply");
    let width = usize::from(mapping.keysyms_per_keycode);
    let offset = mapping
        .keysyms
        .chunks(width)
        .position(|values| values.contains(&keysym))
        .expect("keysym is mapped");
    setup.min_keycode + u8::try_from(offset).expect("keycode offset fits")
}

fn fake_key(connection: &RustConnection, event_type: u8, keycode: u8) {
    use x11rb::protocol::xtest::ConnectionExt as XTestConnectionExt;
    connection
        .xtest_fake_input(event_type, keycode, 0, 0, 0, 0, 0)
        .expect("synthesize X key");
}

fn service_selection_requests(
    connection: &RustConnection,
    owners: &[u32; 3],
    texts: &[&str; 3],
    clipboard: u32,
    targets: u32,
    utf8: u32,
) -> bool {
    let mut handled = false;
    while let Some(event) = connection.poll_for_event().expect("poll selection events") {
        if let x11rb::protocol::Event::SelectionRequest(request) = event {
            if request.selection != clipboard {
                continue;
            }
            let Some(index) = owners.iter().position(|owner| *owner == request.owner) else {
                continue;
            };
            let property = if request.property == 0 {
                request.target
            } else {
                request.property
            };
            if request.target == targets {
                connection
                    .change_property32(
                        PropMode::REPLACE,
                        request.requestor,
                        property,
                        AtomEnum::ATOM,
                        &[targets, utf8, u32::from(AtomEnum::STRING)],
                    )
                    .expect("provide target list");
            } else {
                connection
                    .change_property8(
                        PropMode::REPLACE,
                        request.requestor,
                        property,
                        request.target,
                        texts[index].as_bytes(),
                    )
                    .expect("provide clipboard text");
            }
            let notify = xproto::SelectionNotifyEvent {
                response_type: xproto::SELECTION_NOTIFY_EVENT,
                sequence: 0,
                time: request.time,
                requestor: request.requestor,
                selection: request.selection,
                target: request.target,
                property,
            };
            connection
                .send_event(false, request.requestor, EventMask::NO_EVENT, notify)
                .expect("send selection notification");
            connection.flush().expect("flush clipboard response");
            handled = true;
        }
    }
    handled
}

fn wait_for(connection: &RustConnection, timeout: Duration, mut poll: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if poll() {
            return;
        }
        while connection
            .poll_for_event()
            .expect("poll X events")
            .is_some()
        {}
        thread::sleep(Duration::from_millis(2));
    }
}

fn wait_for_property(
    connection: &RustConnection,
    window: u32,
    property: u32,
    timeout: Duration,
) -> String {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        while let Some(event) = connection.poll_for_event().expect("poll X events") {
            if matches!(event, x11rb::protocol::Event::SelectionNotify(_)) {
                let reply = connection
                    .get_property(true, window, property, AtomEnum::ANY, 0, u32::MAX)
                    .expect("read clipboard property")
                    .reply()
                    .expect("clipboard property reply");
                return String::from_utf8(reply.value).expect("clipboard text is UTF-8");
            }
        }
        thread::sleep(Duration::from_millis(2));
    }
    panic!("timed out waiting for pasted clipboard data");
}
