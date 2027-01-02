//! Reproducible microbenchmark comparing full `Frame` clone + `Vec<Span>` row
//! equality against `RowDiffCache::observe` across 120x40 terminal workloads.
//!
//! Run with:
//! `cargo +stable run --release -p glitty-core --no-default-features --example row_diff_bench`

use glitty_core::{Frame, Geometry, RowDiffCache, SessionOptions, TerminalModel};
use std::{hint::black_box, time::Instant};

fn baseline_diff(prev: &Frame, next: &Frame) -> Vec<usize> {
    let rows = next.lines.len();
    if prev.cols != next.cols
        || prev.lines.len() != rows
        || prev.alternate != next.alternate
        || prev.overrides != next.overrides
    {
        return (0..rows).collect();
    }
    let cursor_changed = (prev.cursor, prev.cursor_style, prev.cursor_cells)
        != (next.cursor, next.cursor_style, next.cursor_cells);
    let old_c = cursor_changed.then_some(prev.cursor).flatten().map(|c| c.0);
    let new_c = cursor_changed.then_some(next.cursor).flatten().map(|c| c.0);
    let mut dirty = Vec::new();
    for row in 0..rows {
        let wrap_a = prev.wrapped.get(row).copied().unwrap_or(false);
        let wrap_b = next.wrapped.get(row).copied().unwrap_or(false);
        if old_c == Some(row)
            || new_c == Some(row)
            || wrap_a != wrap_b
            || prev.lines[row] != next.lines[row]
        {
            dirty.push(row);
        }
    }
    dirty
}

fn build_frames() -> (Frame, Frame) {
    let mut model = TerminalModel::new(Geometry::new(120, 40, 8., 16.), SessionOptions::default());
    for i in 0..40 {
        let suffix = if i == 39 { "" } else { "\r\n" };
        let line = format!(
            "\x1b[32m2027-01-02T12:00:{i:02}Z\x1b[0m \x1b[1;34mINFO\x1b[0m worker::pipeline[{i:02}] processed=16384 latency_us=142 status=\x1b[36mok\x1b[0m{suffix}"
        );
        model.feed(line.as_bytes());
    }
    let frame_a = model.snapshot_frame();
    let mut frame_b = frame_a.clone();
    // Simulate a typical 120 Hz incremental update where only the active bottom row
    // and cursor column advance while 39 upper rows remain unchanged.
    frame_b.lines[39][0].text.push_str(" +delta");
    frame_b.cursor = Some((39, 18));
    (frame_a, frame_b)
}

fn main() {
    let (frame_a, frame_b) = build_frames();
    let iterations = 50_000usize;

    // Warmup and parity assertion.
    {
        let expected = baseline_diff(&frame_a, &frame_b);
        let mut cache = RowDiffCache::from_frame(&frame_a);
        assert_eq!(cache.observe(&frame_b), expected.as_slice());
    }

    // 1. Baseline: retain a cloned `Frame` snapshot per tick + deep `Vec<Span>` row compare.
    let start_clone = Instant::now();
    let mut prev = frame_a.clone();
    let mut acc_clone = 0usize;
    for i in 0..iterations {
        let next = if i & 1 == 0 { &frame_b } else { &frame_a };
        let dirty = baseline_diff(black_box(&prev), black_box(next));
        acc_clone = acc_clone.wrapping_add(dirty.len());
        prev = next.clone();
    }
    let elapsed_clone = start_clone.elapsed();

    // 2. Standalone `RowDiffCache`: zero `Frame` clone, zero heap allocations in steady state.
    let start_cache = Instant::now();
    let mut cache = RowDiffCache::from_frame(&frame_a);
    let mut acc_cache = 0usize;
    for i in 0..iterations {
        let next = if i & 1 == 0 { &frame_b } else { &frame_a };
        let dirty = cache.observe(black_box(next));
        acc_cache = acc_cache.wrapping_add(dirty.len());
    }
    let elapsed_cache = start_cache.elapsed();

    assert_eq!(acc_clone, acc_cache);
    let clone_ns = elapsed_clone.as_nanos() as f64 / iterations as f64;
    let cache_ns = elapsed_cache.as_nanos() as f64 / iterations as f64;
    println!(
        "120x40 colored frame incremental diff ({iterations} iterations):\n  clone + Vec<Span> eq : {clone_ns:8.1} ns/frame\n  RowDiffCache::observe: {cache_ns:8.1} ns/frame ({:.2}x faster, 0 Frame clones)",
        clone_ns / cache_ns.max(1.0)
    );
}
