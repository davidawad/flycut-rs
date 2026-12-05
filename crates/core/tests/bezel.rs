use flycut_core::{
    bezel::{Bezel, Effect, Input, State, Step},
    config::Unheld,
};

#[test]
fn hold_cycles_then_modifier_release_pastes_selection() {
    let mut bezel = Bezel::new(false);
    assert_eq!(bezel.show(4, false), Effect::SelectionChanged(0));
    assert_eq!(bezel.input(Input::Older, 4), Effect::SelectionChanged(1));
    assert_eq!(bezel.input(Input::Older, 4), Effect::SelectionChanged(2));
    assert_eq!(bezel.input(Input::ModifiersReleased, 4), Effect::Paste(2));
    assert_eq!(bezel.state(), State::Hidden);
}

#[test]
fn sticky_mode_waits_for_explicit_commit_and_escape_hides() {
    let mut bezel = Bezel::new(false);
    bezel.show(2, true);
    assert_eq!(bezel.input(Input::ModifiersReleased, 2), Effect::None);
    assert_eq!(bezel.input(Input::Commit, 2), Effect::Paste(0));
    bezel.show(2, true);
    assert_eq!(bezel.input(Input::Cancel, 2), Effect::Hide);
}

#[test]
fn boundaries_wrap_and_home_end_number_delete_work() {
    let mut bezel = Bezel::new(true);
    bezel.show(3, false);
    assert_eq!(bezel.input(Input::Newer, 3), Effect::SelectionChanged(2));
    assert_eq!(bezel.input(Input::End, 3), Effect::None);
    assert_eq!(bezel.input(Input::Home, 3), Effect::SelectionChanged(0));
    assert_eq!(
        bezel.input(Input::Number(3), 3),
        Effect::SelectionChanged(2)
    );
    assert_eq!(bezel.input(Input::Delete, 3), Effect::Remove(2));
}

#[test]
fn empty_history_never_opens() {
    let mut bezel = Bezel::new(false);
    assert_eq!(bezel.show(0, false), Effect::Hide);
    assert_eq!(bezel.state(), State::Hidden);
}

#[test]
fn show_while_visible_steps_older_like_flycut_stack_down() {
    let mut bezel = Bezel::new(false);
    assert_eq!(bezel.show(4, false), Effect::SelectionChanged(0));
    assert_eq!(bezel.show(4, false), Effect::SelectionChanged(1));
    assert_eq!(bezel.show(4, false), Effect::SelectionChanged(2));
    assert_eq!(bezel.show(4, false), Effect::SelectionChanged(3));
    assert_eq!(bezel.show(4, false), Effect::None, "no wrap at the oldest");
    assert_eq!(bezel.input(Input::ModifiersReleased, 4), Effect::Paste(3));
    assert_eq!(
        bezel.show(4, false),
        Effect::SelectionChanged(0),
        "a hidden bezel reopens at the newest entry"
    );
}

#[test]
fn show_while_visible_wraps_when_configured() {
    let mut bezel = Bezel::new(true);
    bezel.show(2, false);
    assert_eq!(bezel.show(2, false), Effect::SelectionChanged(1));
    assert_eq!(bezel.show(2, false), Effect::SelectionChanged(0));
}

#[test]
fn reverse_show_opens_at_newest_then_steps_newer() {
    let mut bezel = Bezel::new(false);
    assert_eq!(
        bezel.show_step(3, false, Step::Newer),
        Effect::SelectionChanged(0)
    );
    assert_eq!(bezel.show_step(3, false, Step::Newer), Effect::None);
    assert_eq!(
        bezel.show_step(3, false, Step::Older),
        Effect::SelectionChanged(1)
    );
    assert_eq!(
        bezel.show_step(3, false, Step::Newer),
        Effect::SelectionChanged(0)
    );

    let mut wrapping = Bezel::new(true);
    wrapping.show(3, false);
    assert_eq!(
        wrapping.show_step(3, false, Step::Newer),
        Effect::SelectionChanged(2)
    );
}

#[test]
fn unheld_show_stays_sticky_by_default_until_return_or_escape() {
    let mut bezel = Bezel::new(false);
    bezel.show(3, false);
    assert_eq!(bezel.input(Input::Unheld, 3), Effect::SelectionChanged(0));
    assert_eq!(
        bezel.state(),
        State::Visible {
            selected: 0,
            sticky: true
        }
    );
    assert_eq!(bezel.input(Input::ModifiersReleased, 3), Effect::None);
    assert_eq!(bezel.show(3, false), Effect::SelectionChanged(1));
    assert_eq!(bezel.input(Input::Commit, 3), Effect::Paste(1));

    bezel.show(3, false);
    bezel.input(Input::Unheld, 3);
    assert_eq!(bezel.input(Input::Cancel, 3), Effect::Hide);
}

#[test]
fn unheld_paste_policy_pastes_at_once() {
    let mut bezel = Bezel::new(false).with_unheld(Unheld::Paste);
    bezel.show(3, false);
    assert_eq!(bezel.input(Input::Unheld, 3), Effect::Paste(0));
    assert_eq!(bezel.state(), State::Hidden);
}

#[test]
fn stealth_tracks_selection_without_showing_and_pastes_on_release() {
    let mut bezel = Bezel::new(false).with_stealth(true);
    assert_eq!(bezel.show(3, true), Effect::HiddenSelectionChanged(0));
    assert_eq!(bezel.show(3, false), Effect::HiddenSelectionChanged(1));
    assert_eq!(
        bezel.input(Input::ModifiersReleased, 3),
        Effect::Paste(1),
        "stealth always pastes when the hotkey is released"
    );
    assert_eq!(bezel.state(), State::Hidden);
}
