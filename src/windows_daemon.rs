//! Windows daemon event loop, native desktop adapters, and named-pipe control.

use std::{
    sync::{
        mpsc::{self, Sender},
        OnceLock,
    },
    thread,
    time::{Duration, Instant},
};

use flycut_core::{
    api::{Request as ApiRequest, API_VERSION},
    bezel::{Bezel, Effect, Input, State, Step},
    config::Config,
    events::{EventLog, MAX_PAGE},
    history::History,
    hooks::{apply_hooks, entry_view, HookEvent, HookOutcome},
    paste::RecordStore,
};
use flycut_ui::{Platform, Theme};
use flycut_windows::{
    ClipboardListener, ClipboardPayload, KeyboardHook, RegisteredHotkey, WindowsPlatform,
    WindowsTray, WindowsTrayAction,
};
use serde_json::{json, Value};
use windows::{
    core::w,
    Win32::{
        Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE},
        Storage::FileSystem::{
            CreateFileW, ReadFile, WriteFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_MODE,
            OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
        },
        System::Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
            PIPE_TYPE_BYTE, PIPE_WAIT,
        },
    },
};

type ResultValue<T> = Result<T, Box<dyn std::error::Error>>;
const PIPE_NAME: windows::core::PCWSTR = w!("\\\\.\\pipe\\flycut-rs");
static HOOK_EVENTS: OnceLock<Sender<Event>> = OnceLock::new();

#[derive(Debug)]
enum Event {
    Control(Value, Sender<Value>),
    Subscribe(Sender<Value>, Sender<Value>, Option<String>),
    Tray(WindowsTrayAction),
    ClipboardPrepared {
        text: String,
        source_app: Option<String>,
        window_class: Option<String>,
    },
    PastePrepared {
        index: usize,
        text: Option<String>,
    },
}

#[expect(
    clippy::too_many_lines,
    reason = "The Windows polling loop keeps native message pumping, input ordering, and daemon events on one owning thread."
)]
pub(crate) fn daemon() -> ResultValue<()> {
    let config = load_config()?;
    init_logging(&config);
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        "flycut-rs Windows daemon starting"
    );
    let mut history = load_history()?;
    let mut provider_cache = flycut_core::providers::ProviderCache::default();
    let (events, inbox) = mpsc::channel();
    HOOK_EVENTS
        .set(events.clone())
        .map_err(|_| "hook event channel already initialized")?;
    let (tray_sender, tray_receiver) = mpsc::channel();
    let tray = match WindowsTray::new(tray_sender) {
        Ok(tray) => Some(tray),
        Err(error) => {
            tracing::warn!(%error, "Windows tray unavailable");
            None
        }
    };
    if let Some(tray) = &tray {
        tray.update_history(
            history.entries(),
            config.bezel.display_num,
            config.bezel.display_len,
        );
    }
    let tray_events = events.clone();
    thread::spawn(move || {
        for action in tray_receiver {
            if tray_events.send(Event::Tray(action)).is_err() {
                break;
            }
        }
    });
    thread::Builder::new()
        .name("flycut-control-pipe".into())
        .spawn(move || pipe_server(&events))?;
    crate::http_api::start(&config.api.http, &config.mcp);
    let (inputs, input_rx) = mpsc::channel();
    let mut clipboard = ClipboardListener::new()?;
    let hotkey = RegisteredHotkey::new(&config.hotkey.windows)?;
    let _hook = KeyboardHook::install(inputs)?;
    let mut platform = WindowsPlatform::new(&config);
    let mut bezel = Bezel::new(config.bezel.wraparound)
        .with_unheld(config.bezel.unheld)
        .with_stealth(config.bezel.stealth);
    let theme = Theme {
        source: "windows",
        foreground: (!config.bezel.foreground.is_empty()).then(|| config.bezel.foreground.clone()),
        background: (!config.bezel.background.is_empty()).then(|| config.bezel.background.clone()),
        ..Theme::default()
    };
    let mut last_theme_check = Instant::now();
    let mut subscribers = Vec::new();
    let mut event_log = EventLog::default();
    event_log.seed(history.entries());
    let mut records = RecordStore::open(data_dir().join("paste-records.json"));
    prune_records(&mut records, &history);
    tracing::info!(
        entries = history.entries().len(),
        "history loaded; Windows clipboard listener and hotkey running"
    );
    loop {
        if last_theme_check.elapsed() >= Duration::from_millis(500) {
            if platform.refresh_system_theme(&theme) {
                tracing::info!("Windows system theme changed");
            }
            last_theme_check = Instant::now();
        }
        if hotkey.poll() {
            let effect = bezel.show_step(history.entries().len(), config.bezel.sticky, Step::Older);
            let result = handle_effect(
                effect,
                &mut bezel,
                &mut history,
                &config,
                &mut platform,
                &theme,
            )?;
            if result["removed"] == true || result["favorite"].is_boolean() {
                broadcast(
                    &mut subscribers,
                    &mut event_log,
                    &history,
                    &config,
                    "state",
                    0,
                );
            }
        }
        match clipboard.poll(
            config.images.enabled,
            &config.images.mime_types,
            config.images.max_bytes,
        ) {
            Ok(Some(ClipboardPayload::Text(text))) if !text.is_empty() => {
                enqueue_copy_hook(text, config.clone());
            }
            Ok(Some(ClipboardPayload::Image { mime, bytes })) => {
                capture_image(
                    &mime,
                    &bytes,
                    &config,
                    &mut history,
                    &mut subscribers,
                    &mut event_log,
                )?;
            }
            Ok(_) => {}
            Err(error) => tracing::debug!(%error, "clipboard read failed"),
        }
        while let Ok(input) = input_rx.try_recv() {
            let effect = bezel.input(input, history.entries().len());
            let paste_index = match effect {
                Effect::Paste(index) => Some(index),
                _ => None,
            };
            let result = handle_effect(
                effect,
                &mut bezel,
                &mut history,
                &config,
                &mut platform,
                &theme,
            )?;
            if result["removed"] == true || result["favorite"].is_boolean() {
                broadcast(
                    &mut subscribers,
                    &mut event_log,
                    &history,
                    &config,
                    "state",
                    0,
                );
            }
            if result["pasted"].as_bool() == Some(true) {
                if let Some(index) = paste_index {
                    broadcast(
                        &mut subscribers,
                        &mut event_log,
                        &history,
                        &config,
                        "paste",
                        index,
                    );
                }
            }
        }
        match inbox.recv_timeout(Duration::from_millis(15)) {
            Ok(Event::Tray(WindowsTrayAction::Paste(text))) => {
                if let Some(index) = history
                    .entries()
                    .iter()
                    .position(|entry| entry.text == text)
                {
                    let result = paste(index, &mut bezel, &mut history, &config, &mut platform)?;
                    if result["pasted"].as_bool() == Some(true) {
                        broadcast(
                            &mut subscribers,
                            &mut event_log,
                            &history,
                            &config,
                            "paste",
                            index,
                        );
                    }
                }
            }
            Ok(Event::Tray(WindowsTrayAction::ClearHistory)) => {
                history = History::new();
                let _ = bezel.hide();
                persist_history(&history)?;
                platform.hide_bezel()?;
                broadcast(
                    &mut subscribers,
                    &mut event_log,
                    &history,
                    &config,
                    "state",
                    0,
                );
            }
            Ok(Event::Tray(WindowsTrayAction::Quit))
            | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(Event::Subscribe(event_sender, reply, cursor)) => {
                subscribe_event_stream(
                    &mut event_log,
                    &mut subscribers,
                    event_sender,
                    &reply,
                    cursor.as_deref(),
                );
            }
            Ok(Event::Control(request, reply)) => {
                if request.get("version").is_some() {
                    let context = crate::service_context(&config);
                    let config_copy = config.clone();
                    let response = flycut_core::service::handle_value_with(
                        &context,
                        &config_copy,
                        request,
                        |method, params| {
                            let result = api_control(
                                method,
                                params,
                                &mut bezel,
                                &mut history,
                                &config,
                                &mut provider_cache,
                                &mut platform,
                                &theme,
                                &mut event_log,
                                &mut records,
                            );
                            if result.is_ok() {
                                if method == "clipboard.set" {
                                    broadcast(
                                        &mut subscribers,
                                        &mut event_log,
                                        &history,
                                        &config,
                                        "copy",
                                        0,
                                    );
                                }
                                if matches!(
                                    method,
                                    "history.delete" | "history.favorite" | "history.clear"
                                ) {
                                    broadcast(
                                        &mut subscribers,
                                        &mut event_log,
                                        &history,
                                        &config,
                                        "state",
                                        0,
                                    );
                                }
                            }
                            result
                        },
                    );
                    let _ = reply.send(response);
                    continue;
                }
                let action = request["action"].as_str().unwrap_or("help");
                let payload = &request["payload"];
                let response = control(
                    action,
                    payload,
                    &mut bezel,
                    &mut history,
                    &config,
                    &mut platform,
                    &theme,
                )?;
                if response["removed"] == true
                    || response["favorite"].is_boolean()
                    || response["cleared"] == true
                {
                    broadcast(
                        &mut subscribers,
                        &mut event_log,
                        &history,
                        &config,
                        "state",
                        0,
                    );
                }
                if response["pasted"].as_bool() == Some(true) {
                    let index = response["index"]
                        .as_u64()
                        .and_then(|index| usize::try_from(index).ok())
                        .unwrap_or_default();
                    broadcast(
                        &mut subscribers,
                        &mut event_log,
                        &history,
                        &config,
                        "paste",
                        index,
                    );
                }
                let quit = action == "quit";
                let _ = reply.send(response);
                if quit {
                    break;
                }
            }
            Ok(Event::ClipboardPrepared {
                text,
                source_app,
                window_class,
            }) => {
                let timestamp = now_ms()?;
                let text = if config.transforms.pipeline_on_copy {
                    flycut_core::transforms::apply_pipeline(
                        &config,
                        &text,
                        &config.transforms.copy_pipeline,
                        source_app.as_deref(),
                        window_class.as_deref(),
                    )
                } else {
                    text
                };
                if history.capture(
                    text.clone(),
                    timestamp,
                    config.history.remember_num,
                    config.history.remove_duplicates,
                ) {
                    if let Some(id) = history.entries().first().map(|entry| entry.id.clone()) {
                        if let Some(entry) = history.entry_mut(&id) {
                            flycut_core::packs::enrich_capture(
                                entry,
                                &config,
                                source_app.as_deref(),
                                flycut_core::registry::Platform::Windows,
                            );
                            flycut_core::providers::enrich_external(
                                entry,
                                &config.providers.external,
                                &mut provider_cache,
                            );
                        }
                    }
                    persist_history(&history)?;
                    let hook_config = config.clone();
                    thread::spawn(move || {
                        let view = flycut_core::hooks::HookEntry {
                            text: &text,
                            mime: Some("text/plain"),
                            image_ref: None,
                            source_app: source_app.as_deref(),
                            window_class: window_class.as_deref(),
                            secret_hint: false,
                        };
                        let _ = apply_hooks(&hook_config, HookEvent::PostCopy, &view);
                    });
                    broadcast(
                        &mut subscribers,
                        &mut event_log,
                        &history,
                        &config,
                        "copy",
                        0,
                    );
                }
            }
            Ok(Event::PastePrepared {
                index,
                text: Some(text),
            }) => {
                let result = paste_ready(
                    index,
                    text,
                    &mut bezel,
                    &mut history,
                    &config,
                    &mut platform,
                )?;
                if result["pasted"].as_bool() == Some(true) {
                    broadcast(
                        &mut subscribers,
                        &mut event_log,
                        &history,
                        &config,
                        "paste",
                        index,
                    );
                }
            }
            Ok(Event::PastePrepared { text: None, .. }) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if let Some(tray) = &tray {
            tray.update_history(
                history.entries(),
                config.bezel.display_num,
                config.bezel.display_len,
            );
        }
    }
    Ok(())
}

#[expect(
    clippy::too_many_lines,
    reason = "Keeping the control action mapping adjacent makes the daemon protocol auditable."
)]
fn control(
    action: &str,
    payload: &Value,
    bezel: &mut Bezel,
    history: &mut History,
    config: &Config,
    platform: &mut WindowsPlatform,
    theme: &Theme,
) -> ResultValue<Value> {
    Ok(match action {
        "capture" => {
            let text = payload["text"].as_str().unwrap_or_default().to_owned();
            enqueue_copy_hook(text, config.clone());
            json!({"queued": true})
        }
        "history" => json!({"entries": history.entries()}),
        "clear" => {
            *history = History::new();
            let _ = bezel.hide();
            persist_history(history)?;
            platform.hide_bezel()?;
            json!({"cleared": true})
        }
        "show" | "prev" => {
            let reverse = action == "prev" || payload["reverse"].as_bool() == Some(true);
            let step = if reverse { Step::Newer } else { Step::Older };
            let was_visible = matches!(bezel.state(), State::Visible { .. });
            let effect = bezel.show_step(history.entries().len(), config.bezel.sticky, step);
            let mut response = handle_effect(effect, bezel, history, config, platform, theme)?;
            if !was_visible && !platform.modifiers_down() {
                let unheld = bezel.input(Input::Unheld, history.entries().len());
                response = handle_effect(unheld, bezel, history, config, platform, theme)?;
            }
            response
        }
        "hide" | "cancel" => handle_effect(bezel.hide(), bezel, history, config, platform, theme)?,
        "next" => handle_effect(
            bezel.input(Input::Older, history.entries().len()),
            bezel,
            history,
            config,
            platform,
            theme,
        )?,
        "previous" => handle_effect(
            bezel.input(Input::Newer, history.entries().len()),
            bezel,
            history,
            config,
            platform,
            theme,
        )?,
        "home" => handle_effect(
            bezel.input(Input::Home, history.entries().len()),
            bezel,
            history,
            config,
            platform,
            theme,
        )?,
        "end" => handle_effect(
            bezel.input(Input::End, history.entries().len()),
            bezel,
            history,
            config,
            platform,
            theme,
        )?,
        "delete" => handle_effect(
            bezel.input(Input::Delete, history.entries().len()),
            bezel,
            history,
            config,
            platform,
            theme,
        )?,
        "paste" => handle_effect(
            bezel.input(Input::Commit, history.entries().len()),
            bezel,
            history,
            config,
            platform,
            theme,
        )?,
        "number" => {
            let index = usize::try_from(payload["index"].as_u64().unwrap_or_default())?;
            handle_effect(
                bezel.input(Input::Number(index), history.entries().len()),
                bezel,
                history,
                config,
                platform,
                theme,
            )?
        }
        "favorite" => {
            let index = usize::try_from(payload["index"].as_u64().unwrap_or_default())?;
            let favorite = history
                .entries()
                .get(index)
                .is_some_and(|entry| !entry.favorite);
            let updated = history.set_favorite(index, favorite);
            persist_history(history)?;
            json!({"updated": updated, "favorite": favorite})
        }
        "quit" => json!({"quitting": true}),
        _ => json!({"error": "unknown action"}),
    })
}

#[expect(
    clippy::too_many_lines,
    reason = "The versioned API method mapping stays adjacent so its cross-platform contract is auditable."
)]
fn api_control(
    method: &str,
    params: &Value,
    bezel: &mut Bezel,
    history: &mut History,
    config: &Config,
    provider_cache: &mut flycut_core::providers::ProviderCache,
    platform: &mut WindowsPlatform,
    theme: &Theme,
    event_log: &mut EventLog,
    records: &mut RecordStore,
) -> ResultValue<Value> {
    if method.starts_with("paste.record") {
        prune_records(records, history);
        if let Some(result) = records.serve(method, params, now_ms()?) {
            return result.map_err(Into::into);
        }
    }
    let index = || -> ResultValue<usize> {
        let value = params["index"]
            .as_u64()
            .ok_or("non-negative index is required")?;
        Ok(usize::try_from(value)?)
    };
    Ok(match method {
        "history.list" | "mcp.resources.recent" => {
            let limit = params["limit"].as_u64().unwrap_or(100).min(500) as usize;
            let favorites_only = params["favorites_only"].as_bool().unwrap_or(false);
            let entries: Vec<_> = history
                .entries()
                .iter()
                .filter(|entry| !favorites_only || entry.favorite)
                .take(limit)
                .collect();
            json!({"entries": entries})
        }
        "history.search" => {
            let query = params["query"].as_str().unwrap_or_default().to_lowercase();
            let entries: Vec<_> = history
                .entries()
                .iter()
                .filter(|entry| entry.text.to_lowercase().contains(&query))
                .take(params["limit"].as_u64().unwrap_or(100).min(500) as usize)
                .collect();
            json!({"entries": entries})
        }
        "history.get" => {
            let Some(entry) = history.entries().get(index()?) else {
                return Err("history index out of range".into());
            };
            let image_base64 = entry
                .image
                .as_ref()
                .map(|image| {
                    flycut_core::image_store::ImageStore::new(data_dir().join("images"))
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
        "clipboard.get" => json!({"entry": history.entries().first()}),
        "clipboard.set" => {
            let Some(text) = params["text"].as_str() else {
                return Err("text is required".into());
            };
            platform.set_clipboard(text)?;
            let captured = history.capture(
                text.to_owned(),
                now_ms()?,
                config.history.remember_num,
                config.history.remove_duplicates,
            );
            if captured {
                if let Some(id) = history.entries().first().map(|entry| entry.id.clone()) {
                    if let Some(entry) = history.entry_mut(&id) {
                        flycut_core::packs::enrich_capture(
                            entry,
                            config,
                            None,
                            flycut_core::registry::Platform::Windows,
                        );
                        flycut_core::providers::enrich_external(
                            entry,
                            &config.providers.external,
                            provider_cache,
                        );
                    }
                }
                persist_history(history)?;
            }
            json!({"copied": captured})
        }
        "paste.entry" => paste(index()?, bezel, history, config, platform)?,
        "events.since" => event_log.since_params(params)?,
        "history.delete" => {
            let removed = history.remove(index()?).is_some();
            if removed {
                persist_history(history)?;
                render(bezel, history, platform, theme)?;
            }
            json!({"deleted": removed})
        }
        "history.favorite" => {
            let item_index = index()?;
            let favorite = params["favorite"].as_bool().unwrap_or_else(|| {
                history
                    .entries()
                    .get(item_index)
                    .is_some_and(|entry| !entry.favorite)
            });
            let updated = history.set_favorite(item_index, favorite);
            if updated {
                persist_history(history)?;
            }
            json!({"updated": updated, "favorite": favorite})
        }
        "history.clear" => {
            *history = History::new();
            let _ = bezel.hide();
            persist_history(history)?;
            platform.hide_bezel()?;
            json!({"cleared": true})
        }
        "stats.get" => {
            let entries = history.entries();
            json!({"entries": entries.len(), "favorites": entries.iter().filter(|entry| entry.favorite).count(), "images": entries.iter().filter(|entry| entry.image.is_some()).count(), "text_bytes": entries.iter().map(|entry| entry.text.len()).sum::<usize>()})
        }
        _ => return Err(format!("unknown API method: {method}").into()),
    })
}

fn broadcast(
    subscribers: &mut Vec<Sender<Value>>,
    event_log: &mut EventLog,
    history: &History,
    config: &Config,
    event: &str,
    index: usize,
) {
    let now = now_ms().unwrap_or_default();
    let mut fresh = event_log.observe(history.entries(), now);
    if event == "paste" {
        let position = if config.history.paste_moves_to_top {
            0
        } else {
            index
        };
        if let Some(entry) = history.entries().get(position) {
            fresh.push(event_log.record_paste(entry, position, now));
        }
    }
    let values: Vec<Value> = fresh
        .iter()
        .map(|event| serde_json::to_value(event).unwrap_or_default())
        .collect();
    subscribers.retain(|subscriber| {
        values
            .iter()
            .all(|value| subscriber.send(value.clone()).is_ok())
    });
}

fn prune_records(records: &mut RecordStore, history: &History) {
    let ids: std::collections::BTreeSet<&str> = history
        .entries()
        .iter()
        .map(|entry| entry.id.as_str())
        .collect();
    let _ = records.retain_entries(|id| ids.contains(id));
}

fn subscribe_event_stream(
    event_log: &mut EventLog,
    subscribers: &mut Vec<Sender<Value>>,
    events: Sender<Value>,
    reply: &Sender<Value>,
    cursor: Option<&str>,
) {
    let mut backlog = Vec::new();
    if let Some(mut cursor) = cursor.map(str::to_owned) {
        loop {
            match event_log.since(Some(&cursor), MAX_PAGE) {
                Ok(batch) => {
                    backlog.extend(batch.events);
                    cursor = batch.cursor;
                    if !batch.more {
                        break;
                    }
                }
                Err(error) => {
                    let response = flycut_core::api::Response::error(None, error);
                    let _ = reply.send(serde_json::to_value(response).unwrap_or_default());
                    return;
                }
            }
        }
    }
    let _ = reply.send(json!({"version": API_VERSION, "result": {"subscribed": true, "cursor": event_log.head_cursor()}}));
    for event in backlog {
        if events
            .send(serde_json::to_value(event).unwrap_or_default())
            .is_err()
        {
            return;
        }
    }
    subscribers.push(events);
}

fn handle_effect(
    effect: Effect,
    bezel: &mut Bezel,
    history: &mut History,
    config: &Config,
    platform: &mut WindowsPlatform,
    theme: &Theme,
) -> ResultValue<Value> {
    match effect {
        Effect::SelectionChanged(_) => render(bezel, history, platform, theme)?,
        Effect::HiddenSelectionChanged(_) => {}
        Effect::Hide => platform.hide_bezel()?,
        Effect::Remove(index) => {
            history.remove(index);
            persist_history(history)?;
            if matches!(bezel.state(), State::Visible { .. }) {
                render(bezel, history, platform, theme)?;
            } else {
                platform.hide_bezel()?;
            }
            return Ok(json!({"removed": true}));
        }
        Effect::Favorite(index) => {
            let favorite = history
                .entries()
                .get(index)
                .is_some_and(|entry| entry.favorite);
            let updated = history.set_favorite(index, !favorite);
            persist_history(history)?;
            if matches!(bezel.state(), State::Visible { .. }) {
                render(bezel, history, platform, theme)?;
            }
            return Ok(json!({"favorite": updated && !favorite}));
        }
        Effect::Paste(index) => return paste(index, bezel, history, config, platform),
        Effect::None => {}
    }
    Ok(json!({"effect": format!("{effect:?}")}))
}

fn render(
    bezel: &Bezel,
    history: &History,
    platform: &mut WindowsPlatform,
    theme: &Theme,
) -> ResultValue<()> {
    if let State::Visible { selected, .. } = bezel.state() {
        if let Some(mut entry) = history.entries().get(selected).cloned() {
            if let Some(image) = entry.image.as_mut() {
                let store = flycut_core::image_store::ImageStore::new(data_dir().join("images"));
                let _ = store.load_thumbnail(image);
            }
            platform.show_bezel(&entry, selected, history.entries().len(), theme)?;
        }
    }
    Ok(())
}

fn paste(
    index: usize,
    bezel: &mut Bezel,
    history: &mut History,
    config: &Config,
    platform: &mut WindowsPlatform,
) -> ResultValue<Value> {
    let Some(entry) = history.entries().get(index).cloned() else {
        return Ok(json!({"effect": "None"}));
    };
    platform.hide_bezel()?;
    let _ = bezel.hide();
    let config_copy = config.clone();
    if let Some(events) = HOOK_EVENTS.get() {
        let events = events.clone();
        thread::spawn(move || {
            let text = if entry.image.is_some()
                || entry.file.is_some()
                || !entry.representations.is_empty()
            {
                Some(entry.text.clone())
            } else {
                let view = entry_view(&entry, None, false);
                match apply_hooks(&config_copy, HookEvent::PrePaste, &view) {
                    HookOutcome::Keep(text) => Some(text),
                    HookOutcome::Drop => None,
                }
            };
            let _ = events.send(Event::PastePrepared { index, text });
        });
    }
    Ok(json!({"paste": "pending"}))
}

fn paste_ready(
    index: usize,
    text: String,
    bezel: &mut Bezel,
    history: &mut History,
    config: &Config,
    platform: &mut WindowsPlatform,
) -> ResultValue<Value> {
    let text = if config.transforms.pipeline_on_paste {
        flycut_core::transforms::apply_pipeline(
            config,
            &text,
            &config.transforms.paste_pipeline,
            None,
            None,
        )
    } else {
        text
    };
    let image = history
        .entries()
        .get(index)
        .and_then(|entry| entry.image.clone());
    let file = history
        .entries()
        .get(index)
        .and_then(|entry| entry.file.clone());
    let representation = history
        .entries()
        .get(index)
        .and_then(|entry| entry.representations.first().cloned());
    let is_image = image.is_some();
    let is_representation = representation.is_some();
    history.pasted(index, config.history.paste_moves_to_top);
    persist_history(history)?;
    if let Some(file) = file {
        platform.paste_files(&file.paths)?;
    } else if let Some(representation) = representation {
        let store =
            flycut_core::file_store::RepresentationStore::new(data_dir().join("representations"));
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
                config,
                HookEvent::PrePaste,
                input,
                None,
                None,
            )
        else {
            return Ok(json!({"pasted": false, "index": index}));
        };
        if config.transforms.pipeline_on_paste {
            let result = flycut_core::transforms::apply_entry_pipeline(
                config,
                entry,
                &config.transforms.paste_pipeline,
                None,
                None,
            );
            let flycut_core::transforms::TransformOutcome::Keep(updated) = result else {
                return Ok(json!({"pasted": false, "index": index}));
            };
            entry = updated;
        }
        let mime = entry.mime.unwrap_or(representation.mime);
        let bytes = entry.bytes.unwrap_or_default();
        platform.set_representation_clipboard(&mime, &bytes)?;
        platform.paste_current_clipboard()?;
        let _ = flycut_core::transforms::apply_entry_hooks(
            config,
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
        let store = flycut_core::image_store::ImageStore::new(data_dir().join("images"));
        let mut bytes = store.get(&image)?;
        let mut mime = image.mime.clone();
        let hook_result = flycut_core::transforms::apply_entry_hooks(
            config,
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
            return Ok(json!({"pasted": false, "index": index}));
        };
        bytes = hooked.bytes.unwrap_or_default();
        mime = hooked.mime.unwrap_or(mime);
        if config.transforms.pipeline_on_paste {
            let result = flycut_core::transforms::apply_entry_pipeline(
                config,
                flycut_core::transforms::TransformEntry {
                    kind: "image".into(),
                    mime: Some(mime.clone()),
                    bytes: Some(bytes),
                    ..Default::default()
                },
                &config.transforms.paste_pipeline,
                None,
                None,
            );
            let flycut_core::transforms::TransformOutcome::Keep(result) = result else {
                return Ok(json!({"pasted": false, "index": index}));
            };
            bytes = result.bytes.unwrap_or_default();
            mime = result.mime.unwrap_or(mime);
        }
        platform.paste_image(&mime, &bytes)?;
        let _ = flycut_core::transforms::apply_entry_hooks(
            config,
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
        platform.paste(&text, &config.paste.default_chord)?;
    }
    let _ = bezel.hide();
    tracing::info!(index, "pasted selected clipboard entry");
    if !is_image && !is_representation {
        let config = config.clone();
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
    Ok(json!({"pasted": true, "index": index}))
}

fn enqueue_copy_hook(text: String, config: Config) {
    let Some(events) = HOOK_EVENTS.get().cloned() else {
        return;
    };
    thread::spawn(move || {
        let window_class = foreground_window_class();
        let view = flycut_core::hooks::HookEntry {
            text: &text,
            mime: Some("text/plain"),
            image_ref: None,
            source_app: window_class.as_deref(),
            window_class: window_class.as_deref(),
            secret_hint: false,
        };
        if let HookOutcome::Keep(text) = apply_hooks(&config, HookEvent::PreCopy, &view) {
            let _ = events.send(Event::ClipboardPrepared {
                text,
                source_app: window_class.clone(),
                window_class,
            });
        }
    });
}

fn capture_image(
    mime: &str,
    bytes: &[u8],
    config: &Config,
    history: &mut History,
    subscribers: &mut Vec<Sender<Value>>,
    event_log: &mut EventLog,
) -> ResultValue<bool> {
    if !config.images.enabled
        || !config.images.accepts_mime(mime)
        || bytes.len() > config.images.max_bytes
    {
        return Ok(false);
    }
    let transformed = if config.transforms.pipeline_on_copy {
        flycut_core::transforms::apply_entry_pipeline(
            config,
            flycut_core::transforms::TransformEntry {
                kind: "image".into(),
                mime: Some(mime.to_owned()),
                bytes: Some(bytes.to_vec()),
                ..Default::default()
            },
            &config.transforms.copy_pipeline,
            None,
            None,
        )
    } else {
        flycut_core::transforms::TransformOutcome::Keep(flycut_core::transforms::TransformEntry {
            kind: "image".into(),
            mime: Some(mime.to_owned()),
            bytes: Some(bytes.to_vec()),
            ..Default::default()
        })
    };
    let flycut_core::transforms::TransformOutcome::Keep(transformed) = transformed else {
        return Ok(false);
    };
    let mime = transformed.mime.as_deref().unwrap_or(mime);
    let bytes = transformed.bytes.as_deref().unwrap_or(bytes);
    let hook_result = flycut_core::transforms::apply_entry_hooks(
        config,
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
    let store = flycut_core::image_store::ImageStore::new(data_dir().join("images"));
    let image = match store.put(
        bytes,
        mime,
        config.images.max_bytes,
        config.images.thumbnail_px,
    ) {
        Ok(image) => image,
        Err(error) => {
            tracing::debug!(%error, mime, "ignoring invalid clipboard image");
            return Ok(false);
        }
    };
    let recorded = history.capture_image(
        image,
        now_ms()?,
        config.history.remember_num,
        config.images.max_entries,
        config.history.remove_duplicates,
    );
    if recorded {
        let _ = flycut_core::transforms::apply_entry_hooks(
            config,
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
        persist_history(history)?;
        tracing::info!(mime, bytes = bytes.len(), "captured image entry");
        broadcast(subscribers, event_log, history, config, "copy", 0);
    }
    Ok(recorded)
}

fn foreground_window_class() -> Option<String> {
    use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetForegroundWindow};
    // SAFETY: These APIs read the foreground HWND and copy its class name into a valid buffer.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return None;
    }
    let mut buffer = [0_u16; 256];
    // SAFETY: `buffer` is writable for its full length and the HWND came from GetForegroundWindow.
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) };
    (length > 0)
        .then(|| String::from_utf16_lossy(&buffer[..usize::try_from(length).unwrap_or_default()]))
}

pub(crate) fn load_config() -> ResultValue<Config> {
    let path = std::env::var_os("APPDATA")
        .map_or_else(std::env::temp_dir, std::path::PathBuf::from)
        .join("flycut-rs/config.json");
    match std::fs::read(&path) {
        Ok(bytes) => {
            // Older documents are migrated in memory; the file is left as written.
            let raw: Value = serde_json::from_slice(&bytes)?;
            Ok(serde_json::from_value(
                flycut_core::migrate::migrate_config(&raw)?.config,
            )?)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(error) => Err(error.into()),
    }
}
fn load_history() -> ResultValue<History> {
    let path = data_dir().join("history.json");
    if path.exists() {
        Ok(serde_json::from_slice(&std::fs::read(path)?)?)
    } else {
        Ok(History::new())
    }
}
fn persist_history(history: &History) -> ResultValue<()> {
    let dir = data_dir();
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("history.json"), serde_json::to_vec(history)?)?;
    Ok(())
}
fn data_dir() -> std::path::PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map_or_else(std::env::temp_dir, std::path::PathBuf::from)
        .join("flycut-rs")
}
fn now_ms() -> ResultValue<u64> {
    Ok(u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis(),
    )?)
}
fn init_logging(config: &Config) {
    let rust_log = std::env::var("RUST_LOG").ok();
    let directive = config.log.directive(rust_log.as_deref());
    let filter = tracing_subscriber::EnvFilter::try_new(directive)
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing::subscriber::set_global_default(
        tracing_subscriber::fmt().with_env_filter(filter).finish(),
    );
}

fn pipe_server(events: &Sender<Event>) -> ! {
    loop {
        // SAFETY: CreateNamedPipeW receives a static NUL-terminated name and valid buffer sizes.
        let pipe = unsafe {
            CreateNamedPipeW(
                PIPE_NAME,
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                255,
                4096,
                4096,
                0,
                None,
            )
        };
        if pipe.0 as isize == -1 {
            thread::sleep(Duration::from_millis(500));
            continue;
        }
        // SAFETY: pipe is a live server handle returned by CreateNamedPipeW.
        if unsafe { ConnectNamedPipe(pipe, None) }.is_ok() {
            let events = events.clone();
            let pipe_handle = pipe.0 as usize;
            let _ = thread::Builder::new()
                .name("flycut-control-client".into())
                .spawn(move || {
                    // SAFETY: the unique kernel handle is transferred to this worker and closed once.
                    let pipe = HANDLE(pipe_handle as *mut std::ffi::c_void);
                    serve_pipe(pipe, &events);
                    // SAFETY: this thread owns the connected pipe handle for the request lifetime.
                    unsafe {
                        let _ = DisconnectNamedPipe(pipe);
                    }
                    // SAFETY: this closes the owned server handle after disconnecting it.
                    unsafe {
                        let _ = CloseHandle(pipe);
                    }
                });
        } else {
            // SAFETY: this closes a server handle whose connection failed.
            unsafe {
                let _ = CloseHandle(pipe);
            }
        }
    }
}
fn serve_pipe(pipe: HANDLE, events: &Sender<Event>) {
    let mut request = vec![0u8; 8192];
    let mut read = 0u32;
    // SAFETY: `request` is writable for its full length and `pipe` is connected.
    if unsafe { ReadFile(pipe, Some(&mut request), Some(&raw mut read), None) }.is_err() {
        return;
    }
    let line = String::from_utf8_lossy(&request[..read as usize]);
    let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
        return;
    };
    if let Ok(api_request) = serde_json::from_value::<ApiRequest>(value.clone()) {
        if api_request.method == "events.subscribe" {
            let cursor = api_request.params["cursor"].as_str().map(str::to_owned);
            let (reply, response) = mpsc::channel();
            let (event_sender, event_receiver) = mpsc::channel();
            if events
                .send(Event::Subscribe(event_sender, reply, cursor))
                .is_err()
            {
                return;
            }
            let acknowledgement = response
                .recv()
                .unwrap_or_else(|_| json!({"error":"daemon stopped"}));
            if !write_pipe(pipe, &acknowledgement) {
                return;
            }
            for event in event_receiver {
                if !write_pipe(pipe, &event) {
                    break;
                }
            }
            return;
        }
    }
    let (reply, response) = mpsc::channel();
    if events.send(Event::Control(value, reply)).is_err() {
        return;
    }
    let response = response
        .recv()
        .unwrap_or_else(|_| json!({"error":"daemon stopped"}));
    let _ = write_pipe(pipe, &response);
}

fn write_pipe(pipe: HANDLE, response: &Value) -> bool {
    let mut body = response.to_string();
    body.push('\n');
    let mut written = 0u32;
    // SAFETY: `body` is readable for its full length and `pipe` remains connected.
    unsafe { WriteFile(pipe, Some(body.as_bytes()), Some(&raw mut written), None) }.is_ok()
}

pub(crate) fn subscribe_events() -> mpsc::Receiver<Value> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        // SAFETY: the pipe name is static and NUL-terminated; access is read/write for JSON lines.
        let pipe = unsafe {
            CreateFileW(
                PIPE_NAME,
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_MODE::default(),
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES::default(),
                None,
            )
        };
        let Ok(pipe) = pipe else {
            return;
        };
        let request = b"{\"version\":1,\"method\":\"events.subscribe\",\"params\":{}}\n";
        let mut written = 0u32;
        // SAFETY: request points to readable bytes and pipe is a live client handle.
        if unsafe { WriteFile(pipe, Some(request), Some(&raw mut written), None) }.is_err() {
            // SAFETY: closes the successfully opened named pipe handle.
            unsafe {
                let _ = CloseHandle(pipe);
            }
            return;
        }
        let mut buffer = vec![0u8; 8192];
        let mut pending = String::new();
        let mut first_line = true;
        loop {
            let mut read = 0u32;
            // SAFETY: buffer is writable for its length and pipe is connected.
            if unsafe { ReadFile(pipe, Some(&mut buffer), Some(&raw mut read), None) }.is_err()
                || read == 0
            {
                break;
            }
            pending.push_str(&String::from_utf8_lossy(&buffer[..read as usize]));
            let mut receiver_closed = false;
            while let Some(end) = pending.find('\n') {
                let line = pending.drain(..=end).collect::<String>();
                if first_line {
                    first_line = false;
                    continue;
                }
                if let Ok(event) = serde_json::from_str::<Value>(line.trim()) {
                    if sender.send(event).is_err() {
                        receiver_closed = true;
                        break;
                    }
                }
            }
            if receiver_closed {
                break;
            }
        }
        // SAFETY: closes the successfully opened named pipe handle.
        unsafe {
            let _ = CloseHandle(pipe);
        }
    });
    receiver
}

pub(crate) fn send_request(request: &Value) -> ResultValue<String> {
    // SAFETY: The pipe path is static and NUL-terminated; CreateFileW opens an existing named pipe.
    let pipe = unsafe {
        CreateFileW(
            PIPE_NAME,
            windows::Win32::Storage::FileSystem::FILE_GENERIC_READ.0
                | windows::Win32::Storage::FileSystem::FILE_GENERIC_WRITE.0,
            windows::Win32::Storage::FileSystem::FILE_SHARE_MODE(0),
            None,
            OPEN_EXISTING,
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }?;
    let body = format!("{request}\n");
    let mut written = 0u32;
    // SAFETY: body is a valid readable byte slice for the duration of the call.
    unsafe {
        WriteFile(pipe, Some(body.as_bytes()), Some(&raw mut written), None)?;
    }
    let mut bytes = vec![0u8; 8192];
    let mut read = 0u32;
    // SAFETY: bytes is a writable buffer and the handle is an open pipe client.
    // SAFETY: bytes is a writable buffer and the handle is an open pipe client.
    unsafe {
        ReadFile(pipe, Some(&mut bytes), Some(&raw mut read), None)?;
    }
    // SAFETY: close the pipe handle after the response has been read.
    unsafe {
        let _ = CloseHandle(pipe);
    }
    Ok(String::from_utf8_lossy(&bytes[..read as usize])
        .trim()
        .to_owned())
}
