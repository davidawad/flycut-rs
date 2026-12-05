#![cfg(unix)]

use flycut_core::{
    config::{Config, HookRule},
    hooks::{apply_hooks, HookEntry, HookEvent, HookOutcome},
};

fn hook(event: &str, script: &str) -> HookRule {
    HookRule {
        event: event.into(),
        executable: "sh".into(),
        args: vec!["-c".into(), script.into()],
        enabled: true,
        ..HookRule::default()
    }
}

fn entry<'a>(text: &'a str) -> HookEntry<'a> {
    HookEntry {
        text,
        mime: Some("text/plain"),
        image_ref: None,
        source_app: Some("Browser"),
        window_class: Some("browser-window"),
        secret_hint: false,
    }
}

#[test]
fn disabled_rules_do_not_execute_and_matching_rules_transform_in_order() {
    let mut config = Config::default();
    let mut disabled = hook("pre_copy", "printf '{\"action\":\"drop\"}'");
    disabled.enabled = false;
    let mut first = hook(
        "pre_copy",
        "cat >/dev/null; printf '{\"action\":\"replace\",\"text\":\"redacted\"}'",
    );
    first.order = 1;
    first.regex = Some("secret".into());
    first.mime = Some("text/plain".into());
    first.min_length = Some(6);
    first.source_app = Some("brow".into());
    first.window_class = Some("browser-window".into());
    let mut second = hook(
        "pre_copy",
        "cat >/dev/null; printf '{\"action\":\"replace\",\"text\":\"final\"}'",
    );
    second.order = 2;
    second.regex = Some("secret".into());
    config.hooks.rules = vec![second, disabled, first];
    assert_eq!(
        apply_hooks(&config, HookEvent::PreCopy, &entry("secret")),
        HookOutcome::Keep("final".into())
    );
    assert_eq!(
        apply_hooks(&config, HookEvent::PreCopy, &entry("ordinary")),
        HookOutcome::Keep("ordinary".into())
    );
}

#[test]
fn content_match_dispatches_the_dedicated_event() {
    let mut config = Config::default();
    let mut rule = hook("content_match", "input=$(cat); printf '%s' \"$input\" | grep -q '\"event\":\"content_match\"' && printf '{\"action\":\"replace\",\"text\":\"matched\"}'");
    rule.regex = Some("https?://".into());
    config.hooks.rules.push(rule);
    assert_eq!(
        apply_hooks(&config, HookEvent::PreCopy, &entry("https://example.com")),
        HookOutcome::Keep("matched".into())
    );
}

#[test]
fn post_copy_and_post_paste_rules_receive_their_lifecycle_names() {
    for (event, lifecycle) in [
        (HookEvent::PostCopy, "post_copy"),
        (HookEvent::PostPaste, "post_paste"),
    ] {
        let mut config = Config::default();
        let script = format!(
            "input=$(cat); printf '%s' \"$input\" | grep -q '\"event\":\"{lifecycle}\"' && printf '{{\"action\":\"keep\"}}'"
        );
        config.hooks.rules.push(hook(lifecycle, &script));
        assert_eq!(
            apply_hooks(&config, event, &entry("body")),
            HookOutcome::Keep("body".into()),
            "event {lifecycle} must be delivered"
        );
    }
}

#[test]
fn secret_hint_rules_match_metadata_without_needing_clipboard_text() {
    let mut config = Config::default();
    let mut rule = hook(
        "content_match",
        "cat >/dev/null; printf '{\"action\":\"keep\"}'",
    );
    rule.secret_hint = Some(true);
    config.hooks.rules.push(rule);
    let sensitive = HookEntry {
        text: "",
        mime: None,
        image_ref: None,
        source_app: None,
        window_class: None,
        secret_hint: true,
    };
    assert_eq!(
        apply_hooks(&config, HookEvent::ContentMatch, &sensitive),
        HookOutcome::Keep(String::new())
    );
}

#[test]
fn failures_obey_fail_open_or_closed_and_timeout() {
    let mut config = Config::default();
    let mut rule = hook("pre_copy", "exit 1");
    config.hooks.rules.push(rule.clone());
    assert_eq!(
        apply_hooks(&config, HookEvent::PreCopy, &entry("safe")),
        HookOutcome::Keep("safe".into())
    );
    rule.failure_policy = "fail_closed".into();
    config.hooks.rules = vec![rule];
    assert_eq!(
        apply_hooks(&config, HookEvent::PreCopy, &entry("safe")),
        HookOutcome::Drop
    );
    let missing = HookRule {
        enabled: true,
        failure_policy: "fail_closed".into(),
        ..HookRule::default()
    };
    config.hooks.rules = vec![missing];
    assert_eq!(
        apply_hooks(&config, HookEvent::PreCopy, &entry("safe")),
        HookOutcome::Drop
    );
    let mut slow = hook("pre_copy", "sleep 1; printf '{\"action\":\"keep\"}'");
    slow.timeout_ms = 10;
    config.hooks.rules = vec![slow];
    assert_eq!(
        apply_hooks(&config, HookEvent::PreCopy, &entry("safe")),
        HookOutcome::Keep("safe".into())
    );
}

#[test]
fn drop_reply_vetoes_copy() {
    let mut config = Config::default();
    config
        .hooks
        .rules
        .push(hook("pre_copy", "printf '{\"action\":\"drop\"}'"));
    assert_eq!(
        apply_hooks(&config, HookEvent::PreCopy, &entry("secret")),
        HookOutcome::Drop
    );
}

#[test]
fn pre_paste_can_transform_text_before_the_caller_sends_it() {
    let mut config = Config::default();
    config.hooks.rules.push(hook(
        "pre_paste",
        "cat >/dev/null; printf '{\"action\":\"replace\",\"text\":\"paste-safe\"}'",
    ));
    assert_eq!(
        apply_hooks(&config, HookEvent::PrePaste, &entry("original")),
        HookOutcome::Keep("paste-safe".into())
    );
}

#[test]
fn image_mime_rules_receive_image_metadata_without_text() {
    let mut config = Config::default();
    config.hooks.rules.push(hook(
        "pre_copy",
        "input=$(cat); printf '%s' \"$input\" | grep -q 'image/png' && printf '{\"action\":\"drop\"}' || printf '{\"action\":\"keep\"}'",
    ));
    config.hooks.rules[0].mime = Some("image/*".into());
    let image = HookEntry {
        text: "",
        mime: Some("image/png"),
        image_ref: None,
        source_app: None,
        window_class: None,
        secret_hint: false,
    };
    assert_eq!(
        apply_hooks(&config, HookEvent::PreCopy, &image),
        HookOutcome::Drop
    );
}
