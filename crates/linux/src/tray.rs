//! Freedesktop StatusNotifierItem tray and menu policy.
//!
//! The menu model is independent of D-Bus so history ordering, display limits,
//! and truncation can be checked without a running desktop session.

use std::sync::mpsc::Sender;

use flycut_core::{
    config::Config,
    history::{Entry, History},
};
use ksni::{
    blocking::{Handle, TrayMethods},
    menu::{MenuItem, StandardItem},
    Tray,
};

/// A request sent from the tray to the application that owns clipboard state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TrayAction {
    /// Put this historical entry on the clipboard and request paste.
    Paste(String),
    /// Clear the stored history.
    ClearHistory,
    /// Shut down the application.
    Quit,
}

/// One visible row in the history tray menu.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MenuRow {
    /// Text displayed for this row.
    pub label: String,
    /// Action requested when the row is activated.
    pub action: TrayAction,
}

/// Construct the history and command rows from a newest-first history snapshot.
#[must_use]
pub fn build_menu(history: &[Entry], display_num: usize, display_len: usize) -> Vec<MenuRow> {
    let mut rows = history
        .iter()
        .take(display_num)
        .map(|entry| MenuRow {
            label: truncate(&entry.text, display_len),
            action: TrayAction::Paste(entry.text.clone()),
        })
        .collect::<Vec<_>>();
    rows.push(MenuRow {
        label: "Clear history".into(),
        action: TrayAction::ClearHistory,
    });
    rows.push(MenuRow {
        label: "Quit".into(),
        action: TrayAction::Quit,
    });
    rows
}

/// Handle to a running tray service.
pub type TrayHandle = Handle<StatusNotifierTray>;

/// Start a freedesktop StatusNotifierItem service.
///
/// The returned handle can refresh the tray with [`update_history`] as the
/// application captures, removes, or clears entries. Menu callbacks send
/// [`TrayAction`] values and leave clipboard and process state to the caller.
///
/// The item stays exported when no `org.kde.StatusNotifierWatcher` is running
/// (a bar without a tray module, or one started later): ksni then waits for
/// the watcher's `NameOwnerChanged` signal and registers as soon as one
/// appears, so there is no polling loop. Only a missing session bus is an error.
///
/// # Errors
/// Returns an error when the session bus is unreachable.
pub fn start_tray(
    history: &History,
    config: &Config,
    actions: Sender<TrayAction>,
) -> Result<Handle<StatusNotifierTray>, ksni::Error> {
    StatusNotifierTray::new(history, config, actions)
        .assume_sni_available(true)
        .spawn()
}

/// Replace the tray's history snapshot after the application state changes.
pub fn update_history(handle: &Handle<StatusNotifierTray>, history: &History) -> Option<()> {
    handle.update(|tray| tray.history.clone_from(history))
}

/// State used by the ksni StatusNotifierItem implementation.
pub struct StatusNotifierTray {
    history: History,
    display_num: usize,
    display_len: usize,
    actions: Sender<TrayAction>,
}

impl StatusNotifierTray {
    fn new(history: &History, config: &Config, actions: Sender<TrayAction>) -> Self {
        Self {
            history: history.clone(),
            display_num: config.bezel.display_num,
            display_len: config.bezel.display_len,
            actions,
        }
    }

    fn rows(&self) -> Vec<MenuRow> {
        build_menu(self.history.entries(), self.display_num, self.display_len)
    }
}

impl Tray for StatusNotifierTray {
    fn id(&self) -> String {
        "flycut-rs".into()
    }

    fn title(&self) -> String {
        "Flycut".into()
    }

    fn icon_name(&self) -> String {
        "edit-paste-symbolic".into()
    }

    fn watcher_online(&self) {
        tracing::info!("StatusNotifierWatcher appeared; tray icon registered");
    }

    /// Keep the service alive so it registers when a watcher appears later.
    fn watcher_offline(&self, reason: ksni::OfflineReason) -> bool {
        tracing::info!(
            ?reason,
            "no StatusNotifierWatcher on the session bus; the tray icon will register when one starts"
        );
        true
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let rows = self.rows();
        let history_rows = rows.len().saturating_sub(2);
        rows.into_iter()
            .enumerate()
            .flat_map(|(index, row)| {
                let mut items = Vec::with_capacity(2);
                if index == history_rows {
                    items.push(MenuItem::Separator);
                }
                let action = row.action;
                items.push(
                    StandardItem {
                        label: escape_menu_label(&row.label),
                        activate: Box::new(move |tray: &mut Self| {
                            let _ = tray.actions.send(action.clone());
                        }),
                        ..Default::default()
                    }
                    .into(),
                );
                items
            })
            .collect()
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let visible = chars.by_ref().take(max_chars).collect::<String>();
    if chars.next().is_some() {
        format!("{visible}…")
    } else {
        visible
    }
}

fn escape_menu_label(label: &str) -> String {
    label.replace('_', "__")
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use flycut_core::{config::Config, history::History};
    use ksni::{menu::MenuItem, Tray};

    use super::{build_menu, MenuRow, StatusNotifierTray, TrayAction};

    fn history_with(texts: &[&str]) -> History {
        let mut history = History::new();
        for (index, text) in texts.iter().enumerate().rev() {
            history.capture((*text).into(), index as u64, usize::MAX, false);
        }
        history
    }

    #[test]
    fn menu_uses_configured_count_and_character_truncation() {
        let history = history_with(&["newest café", "second", "third"]);
        let rows = build_menu(history.entries(), 2, 8);
        assert_eq!(
            rows,
            vec![
                MenuRow {
                    label: "newest c…".into(),
                    action: TrayAction::Paste("newest café".into()),
                },
                MenuRow {
                    label: "second".into(),
                    action: TrayAction::Paste("second".into()),
                },
                MenuRow {
                    label: "Clear history".into(),
                    action: TrayAction::ClearHistory,
                },
                MenuRow {
                    label: "Quit".into(),
                    action: TrayAction::Quit,
                },
            ]
        );
    }

    #[test]
    fn default_config_shows_ten_entries_truncated_to_forty_characters() {
        let texts = (0..11)
            .map(|index| format!("entry-{index}-{}", "x".repeat(50)))
            .collect::<Vec<_>>();
        let history = history_with(&texts.iter().map(String::as_str).collect::<Vec<_>>());
        let config = Config::default();
        let tray = StatusNotifierTray::new(&history, &config, mpsc::channel().0);

        let rows = tray.rows();
        assert_eq!(config.bezel.display_num, 10);
        assert_eq!(config.bezel.display_len, 40);
        assert_eq!(rows.len(), 12);
        assert_eq!(rows[0].label.chars().count(), 41);
        assert!(rows[0].label.ends_with('…'));
        assert_eq!(rows[0].action, TrayAction::Paste(texts[0].clone()));
    }

    #[test]
    fn tray_menu_activation_emits_the_paste_request() {
        let history = history_with(&["copied text"]);
        let (sender, receiver) = mpsc::channel();
        let mut tray = StatusNotifierTray::new(&history, &Config::default(), sender);
        let mut items = tray.menu();
        let MenuItem::Standard(item) = items.remove(0) else {
            panic!("first menu row should be an entry");
        };
        (item.activate)(&mut tray);
        assert_eq!(
            receiver.recv().unwrap(),
            TrayAction::Paste("copied text".into())
        );
    }

    #[test]
    fn missing_watcher_keeps_the_service_alive_for_later_registration() {
        let tray = StatusNotifierTray::new(&History::new(), &Config::default(), mpsc::channel().0);
        assert!(
            tray.watcher_offline(ksni::OfflineReason::No),
            "returning false would shut the tray down instead of waiting for a watcher"
        );
    }

    #[test]
    fn empty_history_keeps_clear_and_quit_available() {
        let rows = build_menu(&[], 10, 40);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].action, TrayAction::ClearHistory);
        assert_eq!(rows[1].action, TrayAction::Quit);
    }
}
