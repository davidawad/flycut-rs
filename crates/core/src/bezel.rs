//! Pure state machine for modifier-held bezel selection.

use crate::config::Unheld;

/// Actions delivered by keys while the bezel is active.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Input {
    /// Step toward older items.
    Older,
    /// Step toward newer items.
    Newer,
    /// Jump ten entries toward older history.
    PageOlder,
    /// Jump ten entries toward newer history.
    PageNewer,
    /// Jump to newest item.
    Home,
    /// Jump to oldest item.
    End,
    /// Delete selected item.
    Delete,
    /// Toggle favorite status for the selected item.
    Favorite,
    /// Select one-based numeric position.
    Number(usize),
    /// Commit and paste.
    Commit,
    /// Cancel selection.
    Cancel,
    /// Modifiers released.
    ModifiersReleased,
    /// The bezel gained keyboard focus with no modifier held, as when `ctl show`
    /// runs from a launcher or a terminal. [`Unheld`] decides what happens.
    Unheld,
}

/// Which way a repeated show request steps through history.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    /// Toward older entries (Flycut's `stackDown`).
    Older,
    /// Toward newer entries (Flycut's `stackUp`).
    Newer,
}

/// Bezel lifecycle events to be handled by the platform/UI layer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Effect {
    /// Update highlighted item.
    SelectionChanged(usize),
    /// Update selection while keeping the bezel hidden.
    HiddenSelectionChanged(usize),
    /// Remove selected item.
    Remove(usize),
    /// Toggle selected item's favorite status.
    Favorite(usize),
    /// Paste selected item and hide.
    Paste(usize),
    /// Hide without pasting.
    Hide,
    /// Remain visible.
    None,
}

/// Current selection state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    /// Bezel hidden.
    Hidden,
    /// Visible with a zero-based selected item.
    Visible {
        /// Zero-based index of the selected history item.
        selected: usize,
        /// Whether the bezel remains open after modifier release.
        sticky: bool,
    },
}

/// Modifier-held bezel state machine.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Bezel {
    state: State,
    wraparound: bool,
    unheld: Unheld,
    stealth: bool,
}

impl Bezel {
    /// Create a hidden bezel.
    #[must_use]
    pub const fn new(wraparound: bool) -> Self {
        Self {
            state: State::Hidden,
            wraparound,
            unheld: Unheld::Sticky,
            stealth: false,
        }
    }

    /// Set what happens when the bezel opens with no modifier held.
    #[must_use]
    pub const fn with_unheld(mut self, unheld: Unheld) -> Self {
        self.unheld = unheld;
        self
    }

    /// Keep the bezel hidden while still tracking selection and paste actions.
    #[must_use]
    pub const fn with_stealth(mut self, stealth: bool) -> Self {
        self.stealth = stealth;
        self
    }

    /// Current state.
    #[must_use]
    pub const fn state(&self) -> State {
        self.state
    }

    /// Hide the bezel without committing a paste.
    pub fn hide(&mut self) -> Effect {
        self.state = State::Hidden;
        Effect::Hide
    }

    /// Show the bezel at the newest entry, or step older when it is already visible.
    ///
    /// Compositor key bindings (Hyprland's among them) take precedence over the
    /// bezel's keyboard focus, so every further hotkey press arrives here as
    /// another show request. Like Flycut's hotkey while the bezel is shown, it
    /// steps to the next older entry, wrapping when `wraparound` is set.
    pub fn show(&mut self, item_count: usize, sticky: bool) -> Effect {
        self.show_step(item_count, sticky, Step::Older)
    }

    /// Show the bezel at the newest entry, or step one entry in `step`'s
    /// direction when it is already visible.
    pub fn show_step(&mut self, item_count: usize, sticky: bool, step: Step) -> Effect {
        if item_count == 0 {
            self.state = State::Hidden;
            return Effect::Hide;
        }
        if let State::Visible { .. } = self.state {
            let input = match step {
                Step::Older => Input::Older,
                Step::Newer => Input::Newer,
            };
            return self.input(input, item_count);
        }
        self.state = State::Visible {
            selected: 0,
            sticky,
        };
        self.selection_effect(0)
    }

    /// Handle one key using the current number of history entries.
    pub fn input(&mut self, input: Input, item_count: usize) -> Effect {
        let State::Visible { selected, sticky } = self.state else {
            return Effect::None;
        };
        if item_count == 0 {
            self.state = State::Hidden;
            return Effect::Hide;
        }
        match input {
            Input::Older => {
                let target = if self.wraparound && selected + 1 == item_count {
                    0
                } else {
                    (selected + 1).min(item_count - 1)
                };
                self.select(target, selected)
            }
            Input::Newer => {
                let target = if self.wraparound && selected == 0 {
                    item_count - 1
                } else {
                    selected.saturating_sub(1)
                };
                self.select(target, selected)
            }
            Input::PageOlder => {
                self.select(selected.saturating_add(10).min(item_count - 1), selected)
            }
            Input::PageNewer => self.select(selected.saturating_sub(10), selected),
            Input::Home => self.select(0, selected),
            Input::End => self.select(item_count - 1, selected),
            Input::Number(number) if number > 0 && number <= item_count => {
                self.select(number - 1, selected)
            }
            Input::Number(_) => Effect::None,
            Input::Delete => {
                self.state = if item_count > 1 {
                    State::Visible {
                        selected: selected.min(item_count - 2),
                        sticky,
                    }
                } else {
                    State::Hidden
                };
                Effect::Remove(selected)
            }
            Input::Favorite => Effect::Favorite(selected),
            Input::Commit => {
                self.state = State::Hidden;
                Effect::Paste(selected)
            }
            Input::ModifiersReleased if !sticky || self.stealth => {
                self.state = State::Hidden;
                Effect::Paste(selected)
            }
            Input::Cancel => {
                self.state = State::Hidden;
                Effect::Hide
            }
            Input::Unheld if !sticky => match self.unheld {
                Unheld::Paste => {
                    self.state = State::Hidden;
                    Effect::Paste(selected)
                }
                Unheld::Sticky => {
                    self.state = State::Visible {
                        selected,
                        sticky: true,
                    };
                    self.selection_effect(selected)
                }
            },
            Input::ModifiersReleased | Input::Unheld => Effect::None,
        }
    }

    fn select(&mut self, target: usize, selected: usize) -> Effect {
        if target == selected {
            Effect::None
        } else if let State::Visible { sticky, .. } = self.state {
            self.state = State::Visible {
                selected: target,
                sticky,
            };
            self.selection_effect(target)
        } else {
            Effect::None
        }
    }

    fn selection_effect(&self, selected: usize) -> Effect {
        if self.stealth {
            Effect::HiddenSelectionChanged(selected)
        } else {
            Effect::SelectionChanged(selected)
        }
    }
}
