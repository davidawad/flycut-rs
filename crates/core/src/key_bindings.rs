//! Configurable logical key bindings for the bezel.

use crate::{bezel::Input, config::KeysConfig};

/// Match configured key bindings against platform-neutral key names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeyBindings<'a> {
    keys: &'a KeysConfig,
}

impl<'a> KeyBindings<'a> {
    /// Use the configured bezel bindings.
    #[must_use]
    pub const fn new(keys: &'a KeysConfig) -> Self {
        Self { keys }
    }

    /// Return the action matching a logical key name and modifier state.
    #[must_use]
    pub fn input(&self, logical_key: &str, shift: bool, hotkey_holds_shift: bool) -> Option<Input> {
        let key = canonical_key(logical_key)?;
        let effective_shift = shift && !hotkey_holds_shift;
        let bindings = [
            (&self.keys.older, Input::Older),
            (&self.keys.newer, Input::Newer),
            (&self.keys.page_older, Input::PageOlder),
            (&self.keys.page_newer, Input::PageNewer),
            (&self.keys.first, Input::Home),
            (&self.keys.last, Input::End),
            (&self.keys.delete, Input::Delete),
            (&self.keys.favorite, Input::Favorite),
            (&self.keys.paste, Input::Commit),
            (&self.keys.cancel, Input::Cancel),
        ];
        bindings.into_iter().find_map(|(binding, input)| {
            binding
                .split(',')
                .any(|token| binding_matches(token, &key, effective_shift))
                .then_some(input)
        })
    }
}

fn canonical_key(name: &str) -> Option<String> {
    let name = name.trim().to_ascii_uppercase();
    match name.as_str() {
        "ESC" => Some("ESCAPE".into()),
        "RETURN" => Some("ENTER".into()),
        "ARROWLEFT" => Some("LEFT".into()),
        "ARROWRIGHT" => Some("RIGHT".into()),
        "ARROWUP" => Some("UP".into()),
        "ARROWDOWN" => Some("DOWN".into()),
        _ if name.len() == 1 && name.as_bytes()[0].is_ascii_alphanumeric() => Some(name),
        _ if matches!(
            name.as_str(),
            "DOWN"
                | "UP"
                | "LEFT"
                | "RIGHT"
                | "HOME"
                | "END"
                | "DELETE"
                | "BACKSPACE"
                | "ENTER"
                | "ESCAPE"
                | "PAGEUP"
                | "PAGEDOWN"
                | "SPACE"
        ) =>
        {
            Some(name)
        }
        _ => None,
    }
}

fn binding_matches(binding: &str, key: &str, shift: bool) -> bool {
    let normalized = binding.trim().to_ascii_uppercase();
    let mut parts = normalized.split('+').map(str::trim).peekable();
    let mut required_shift = false;
    while let Some(part) = parts.next() {
        if part == "SHIFT" {
            required_shift = true;
        } else if parts.peek().is_some() {
            return false;
        } else {
            return part == key && required_shift == shift;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_bindings_match_logical_names_and_shift_policy() {
        let keys = KeysConfig::default();
        let bindings = KeyBindings::new(&keys);
        assert_eq!(bindings.input("RIGHT", false, false), Some(Input::Older));
        assert_eq!(bindings.input("V", true, false), Some(Input::Newer));
        assert_eq!(bindings.input("V", true, true), Some(Input::Older));
        assert_eq!(
            bindings.input("PAGEUP", false, false),
            Some(Input::PageNewer)
        );
        assert_eq!(bindings.input("K", false, false), Some(Input::Newer));
        assert_eq!(bindings.input("F", false, false), Some(Input::Favorite));
    }
}
