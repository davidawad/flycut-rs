use flycut_ui::content::{
    accessible_name, body_text, classify, configured_hints, hints, meta_hidden, meta_left,
    rail_window, split_link, EntryKind,
};

#[test]
fn classification_follows_the_design_order() {
    assert_eq!(classify("", true), EntryKind::Empty);
    assert_eq!(classify(" \t\n", true), EntryKind::Whitespace);
    assert_eq!(classify("https://example.com/a?b", true), EntryKind::Link);
    assert_eq!(classify("www.example.com", true), EntryKind::Link);
    assert_eq!(classify("mailto:a@b.c", true), EntryKind::Link);
    assert_eq!(classify("note: buy milk", true), EntryKind::Text);
    assert_eq!(classify("/tmp/file.txt", true), EntryKind::Path);
    assert_eq!(classify("C:\\Users\\name.txt", true), EntryKind::Path);
    assert_eq!(classify("person@example.org", true), EntryKind::Email);
    assert_eq!(classify("#12abef", true), EntryKind::Color);
    assert_eq!(classify("-12.5", true), EntryKind::Number);
    let code = "fn main() {\n    let x = 1;\n    println!(\"{x}\");\n}";
    assert_eq!(classify(code, true), EntryKind::Code);
    assert_eq!(classify(code, false), EntryKind::Text);
    assert_eq!(classify("one\ntwo", true), EntryKind::Text);
}

#[test]
fn configured_hints_follow_custom_bindings_and_labels() {
    let mut config = flycut_core::config::Config::default();
    config.ui.keys.older = "LEFT".into();
    config.ui.labels.release_to_paste = "let go".into();
    let rendered = configured_hints(
        2,
        0,
        false,
        false,
        &config.ui.keys,
        &config.ui.hints,
        &config.ui.labels,
    );
    assert_eq!(rendered[0].keys, vec!["LEFT"]);
    assert_eq!(rendered[2].label, "let go");
}

#[test]
fn link_split_puts_the_host_in_the_middle() {
    assert_eq!(
        split_link("https://github.com/basecamp/omarchy?x=1"),
        ("https://", "github.com", "/basecamp/omarchy?x=1")
    );
    assert_eq!(
        split_link("www.example.com/a"),
        ("", "www.example.com", "/a")
    );
}

#[test]
fn body_text_collapses_blank_runs_and_shows_whitespace() {
    assert_eq!(
        body_text("a\n\n\n\nb\tc", EntryKind::Text, 800, 4, true),
        "a\n\nb    c"
    );
    assert_eq!(body_text("abcdef", EntryKind::Text, 3, 4, true), "abc");
    assert_eq!(
        body_text(" \t\n", EntryKind::Whitespace, 800, 4, true),
        "·→↵\n"
    );
    assert_eq!(body_text("", EntryKind::Empty, 800, 4, true), "Empty entry");
}

#[test]
fn meta_line_counts_and_hidden_remainder() {
    assert_eq!(meta_left("hello", EntryKind::Text), "5 chars");
    assert_eq!(meta_left("a\nb", EntryKind::Text), "3 chars, 2 lines");
    assert_eq!(
        meta_left("  \t\n", EntryKind::Whitespace),
        "2 spaces, 1 tab, 1 newline"
    );
    assert_eq!(meta_hidden("hello", 5), None);
    assert_eq!(meta_hidden("hello world", 5).as_deref(), Some("+6 chars"));
    assert_eq!(meta_hidden("a\nb\nc\nd", 3).as_deref(), Some("+2 lines"));
}

#[test]
fn rail_window_centres_on_selection_and_marks_ends() {
    let all = rail_window(4, 1, 70, false);
    assert_eq!((all.first, all.count), (0, 4));
    assert!(all.wall_start && all.wall_end);
    assert!(!all.more_before && !all.more_after);

    let long = rail_window(500, 250, 70, false);
    assert_eq!((long.first, long.count), (215, 70));
    assert!(long.more_before && long.more_after);
    assert!(!long.wall_start && !long.wall_end);

    let end = rail_window(500, 499, 70, false);
    assert_eq!(end.first, 430);
    assert!(end.wall_end && !end.wall_start);

    let wrapping = rail_window(4, 0, 70, true);
    assert!(!wrapping.wall_start && !wrapping.wall_end);
    let only = rail_window(1, 0, 70, false);
    assert!(
        !only.wall_start && !only.wall_end,
        "single entry has no walls"
    );
}

#[test]
fn hints_dim_directions_that_cannot_move_and_follow_sticky() {
    let held = hints(3, 0, false, false);
    assert!(held[0].enabled, "older available");
    assert!(!held[1].enabled, "newest cannot go newer");
    assert_eq!(held[2].label, "release to paste");
    let sticky = hints(3, 2, false, true);
    assert!(!sticky[0].enabled);
    assert_eq!(sticky[2].keys, vec!["Enter"]);
    assert_eq!(sticky[3].label, "close");
    assert!(
        hints(3, 0, true, false)[1].enabled,
        "wraparound always moves"
    );
}

#[test]
fn accessible_name_reads_position_and_type() {
    assert_eq!(
        accessible_name("hello", EntryKind::Text, 3, 50),
        "3 of 50, text: hello"
    );
}
