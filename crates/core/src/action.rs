//! Local control actions. Names and help text are the single action manifest.

/// A supported user action.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Action {
    /// Stable CLI/API name.
    pub name: &'static str,
    /// Short description.
    pub description: &'static str,
}

/// Manifest for actions exposed by the daemon and CLI.
pub const ACTIONS: &[Action] = &[
    Action {
        name: "show",
        description: "Show the bezel, or step older if shown (--reverse steps newer).",
    },
    Action {
        name: "prev",
        description: "Show the bezel, or step newer if shown (show --reverse).",
    },
    Action {
        name: "hide",
        description: "Hide the clipboard bezel.",
    },
    Action {
        name: "cancel",
        description: "Cancel selection and hide the bezel.",
    },
    Action {
        name: "next",
        description: "Select an older entry.",
    },
    Action {
        name: "previous",
        description: "Select a newer entry.",
    },
    Action {
        name: "home",
        description: "Select the newest entry.",
    },
    Action {
        name: "end",
        description: "Select the oldest entry.",
    },
    Action {
        name: "number",
        description: "Select a one-based entry position.",
    },
    Action {
        name: "delete",
        description: "Remove the selected entry.",
    },
    Action {
        name: "key",
        description: "Press a named bezel key (v, shift+v, up, down, home, end, 0-9, delete, return, escape, release); macOS.",
    },
    Action {
        name: "favorite",
        description: "Toggle favorite state for a zero-based entry index.",
    },
    Action {
        name: "paste",
        description: "Paste the selected entry.",
    },
    Action {
        name: "history",
        description: "List recent entries.",
    },
    Action {
        name: "clear",
        description: "Clear clipboard history.",
    },
    Action {
        name: "capture",
        description: "Record clipboard text from stdin.",
    },
];
