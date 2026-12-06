use criterion::{criterion_group, criterion_main, Criterion};
use flycut_core::{config::Config, history::Entry};
use flycut_linux::bezel::{BezelRenderer, BezelView};
use flycut_ui::{tokens::resolve, Appearance, Theme};
use std::hint::black_box;

fn render_frame(c: &mut Criterion) {
    let config = Config::default();
    let theme = resolve(
        &Theme {
            appearance: Appearance::Dark,
            background: Some("#1a1b26".into()),
            foreground: Some("#a9b1d6".into()),
            accent: Some("#7aa2f7".into()),
            danger: Some("#f7768e".into()),
            mono_ui: true,
            source: "benchmark",
            ..Theme::default()
        },
        &config,
    );
    let entries: Vec<Entry> = (0_u64..10)
        .map(|index| Entry {
            id: Default::default(),
            revision: 1,
            metadata: Default::default(),
            text: format!("clipboard item {index}: selected frame text"),
            captured_at_ms: index,
            favorite: false,
            image: None,
            file: None,
            representations: Vec::new(),
        })
        .collect();
    let view = BezelView {
        entries: &entries,
        selected: 0,
        sticky: false,
        min_body_lines: 0,
        wraparound: false,
    };
    let mut renderer = BezelRenderer::new();

    c.bench_function("bezel_render_frame/1280x800_scale1_warm", |b| {
        b.iter(|| {
            black_box(renderer.render(
                black_box((1280, 800)),
                black_box(1),
                black_box(&view),
                black_box(&theme),
                black_box(&config),
            ))
        });
    });
}

criterion_group!(benches, render_frame);
criterion_main!(benches);
