//! SQLite store operations the MCP tools and hooks hit: writing and
//! searching memories, recording hook events, reading session history.

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use std::hint::black_box;
use xmcp::store::{Access, MemoryKind, SessionKind, SessionUpdate, Store, WriteMemory};

fn note(i: usize) -> WriteMemory {
    WriteMemory {
        kind: MemoryKind::Note,
        title: format!("note {i}"),
        body: format!("decision {i}: use jwt auth tokens with refresh rotation, item {i}"),
        tags: vec!["auth".into(), format!("t{}", i % 10)],
        id: None,
        scope: None,
        to: None,
    }
}

fn update(i: usize) -> SessionUpdate {
    SessionUpdate {
        session_id: format!("s-{}", i % 8),
        project: "/r/proj".into(),
        kind: SessionKind::Tool,
        text: Some(format!("Edit src/file{i}.rs")),
        created: None,
        root: None,
        claude_pid: None,
    }
}

fn memory_write(c: &mut Criterion) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let mut i = 0;
    c.bench_function("memory_write", |b| {
        b.iter(|| {
            i += 1;
            store
                .memory_write(None, &Access::default(), black_box(&note(i)))
                .unwrap()
        })
    });
}

fn memory_search(c: &mut Criterion) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    for i in 0..1_000 {
        store
            .memory_write(None, &Access::default(), &note(i))
            .unwrap();
    }
    c.bench_function("memory_search/1k_memories", |b| {
        b.iter(|| {
            store
                .memory_search(None, &Access::default(), black_box("jwt refresh"), Some(10))
                .unwrap()
        })
    });
}

fn record_session_event(c: &mut Criterion) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open_path(&dir.path().join("global.db")).unwrap();
    let mut i = 0;
    c.bench_function("record_session_event", |b| {
        b.iter(|| {
            i += 1;
            store.record_session_event(black_box(&update(i))).unwrap()
        })
    });
}

fn session_history(c: &mut Criterion) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("global.db");
    let mut store = Store::open_path(&path).unwrap();
    for i in 0..10_000 {
        store.record_session_event(&update(i)).unwrap();
    }
    c.bench_function("session_history/10k", |b| {
        b.iter_batched(
            || (),
            |()| store.session_history(black_box(10_000)).unwrap(),
            BatchSize::SmallInput,
        )
    });
}

criterion_group!(
    benches,
    memory_write,
    memory_search,
    record_session_event,
    session_history
);
criterion_main!(benches);
