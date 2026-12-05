use criterion::{criterion_group, criterion_main, BatchSize, BenchmarkId, Criterion};
use flycut_core::history::History;
use std::hint::black_box;

fn populated_history(size: usize) -> History {
    let mut history = History::new();
    for index in 0..size {
        history.capture(format!("clipboard entry {index}"), 0, size, true);
    }
    history
}

fn history_capture(c: &mut Criterion) {
    let mut group = c.benchmark_group("history_capture");
    for size in [50, 500] {
        group.bench_with_input(BenchmarkId::new("insert", size), &size, |b, &size| {
            b.iter_batched(
                || populated_history(size),
                |mut history| {
                    black_box(history.capture(
                        black_box("a new clipboard entry".to_owned()),
                        black_box(1),
                        size,
                        true,
                    ));
                },
                BatchSize::SmallInput,
            );
        });
        group.bench_with_input(BenchmarkId::new("deduplicate", size), &size, |b, &size| {
            let duplicate = format!("clipboard entry {}", size / 2);
            b.iter_batched(
                || populated_history(size),
                |mut history| {
                    black_box(history.capture(
                        black_box(duplicate.clone()),
                        black_box(1),
                        size,
                        true,
                    ));
                },
                BatchSize::SmallInput,
            );
        });
    }
    group.finish();
}

criterion_group!(benches, history_capture);
criterion_main!(benches);
