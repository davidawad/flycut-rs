//! Regression: `ctl show`, `next` and `cancel` drive the
//! native macOS bezel without an Objective-C exception aborting the process.
//!
//! AppKit must run on the process main thread, so this target uses
//! `harness = false` and runs from `main`. On other platforms it is a no-op.

#[cfg(target_os = "macos")]
fn main() {
    macos::show_next_cancel();
    println!("macos_bezel: show/next/cancel ok");
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod macos {
    use flycut_core::{
        bezel::{Bezel, Effect, Input, State, Step},
        config::Config,
        history::History,
    };
    use flycut_macos::MacPlatform;
    use flycut_ui::{Appearance, Platform, Theme};
    use objc2::MainThreadMarker;

    /// Apply a bezel effect to the native platform as the daemon does.
    fn apply(platform: &mut MacPlatform, bezel: &Bezel, history: &History, effect: Effect) {
        match effect {
            Effect::SelectionChanged(_) => {
                let State::Visible { selected, .. } = bezel.state() else {
                    panic!("selection changed while hidden: {effect:?}");
                };
                let theme = Theme {
                    appearance: Appearance::Dark,
                    ..Theme::default()
                };
                platform
                    .show_bezel(
                        &history.entries()[selected],
                        selected,
                        history.entries().len(),
                        &theme,
                    )
                    .unwrap_or_else(|error| panic!("show_bezel({selected}) failed: {error}"));
            }
            Effect::Hide => platform
                .hide_bezel()
                .unwrap_or_else(|error| panic!("hide_bezel failed: {error}")),
            other => panic!("unexpected bezel effect {other:?}"),
        }
    }

    pub(crate) fn show_next_cancel() {
        let mtm = MainThreadMarker::new().expect("harness = false runs on the main thread");
        let config = Config::default();
        let mut history = History::new();
        for (timestamp, text) in ["oldest", "middle", "newest\nsecond line"]
            .into_iter()
            .enumerate()
        {
            history.capture(text.to_owned(), timestamp as u64, 10, false);
        }
        let count = history.entries().len();
        let mut platform = MacPlatform::new(mtm, &config);
        let mut bezel = Bezel::new(true);

        let effect = bezel.show_step(count, false, Step::Older);
        assert_eq!(
            effect,
            Effect::SelectionChanged(0),
            "first show selects newest"
        );
        apply(&mut platform, &bezel, &history, effect);
        assert!(platform.is_bezel_visible(), "panel is on screen after show");

        let effect = bezel.input(Input::Older, count);
        assert_eq!(effect, Effect::SelectionChanged(1), "next steps one older");
        apply(&mut platform, &bezel, &history, effect);
        assert!(
            platform.is_bezel_visible(),
            "panel stays on screen after next"
        );

        let effect = bezel.input(Input::Cancel, count);
        assert_eq!(effect, Effect::Hide, "cancel hides");
        apply(&mut platform, &bezel, &history, effect);
        assert!(
            !platform.is_bezel_visible(),
            "panel leaves the screen on cancel"
        );
        assert!(
            !platform.refresh_effective_theme(),
            "a hidden bezel is not re-rendered on theme changes"
        );
    }
}
