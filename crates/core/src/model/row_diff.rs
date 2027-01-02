//! Standalone, opt-in incremental row-diffing cache over immutable or host-mutated
//! [`Frame`] values without embedding cached state inside [`Frame`] itself.
//!
//! Because [`Frame`] exposes public mutable fields (`lines`, `wrapped`, `cursor`,
//! `overrides`), storing precomputed hashes inside [`Frame`] risks silent cache
//! staleness whenever a caller mutates a field in place. [`RowDiffCache`] lives
//! alongside the consumer (e.g. a WebView IPC bridge or native row renderer),
//! hashes each visible row directly from [`Frame`]'s current fields using a
//! per-instance randomly keyed bijective 64-bit SplitMix64 word mixer plus a
//! 64-bit structural metadata tag, and retains only 16 bytes per row instead of
//! cloning [`Frame`]'s nested [`Span`] vectors.

use crate::{
    CursorStyle, Frame, Span,
    colors::{Ink, Rendition, Source, UnderlineStyle},
    theme::Overrides,
};
use std::{
    collections::hash_map::RandomState,
    hash::{BuildHasher, Hasher},
};

/// Standalone per-surface cache that identifies visible rows needing repaint
/// between successive [`Frame`] observations without cloning [`Frame`].
///
/// ### Tracked vs. Untracked [`Frame`] Fields
/// - **Tracked cell-surface state**: `cols`, `alternate`, `overrides`, `lines`
///   (every [`Span`] field including full-width `col`, `text`, `color`,
///   `background`, `bold`, and `ink`), `wrapped`, `cursor`, `cursor_style`, and
///   `cursor_cells`.
/// - **Intentionally excluded viewport & command metadata**: `top`, `base`,
///   `scrollback`, `marks`, and `revision`. Hosts that paint OSC 133 gutter
///   markers (`Frame::decorations`) or absolute-row overlays keyed by `frame.top`
///   should inspect `(frame.top, &frame.marks)` independently or mark affected
///   viewport rows via [`RowDiffCache::invalidate_rows`].
#[derive(Clone, Debug)]
pub struct RowDiffCache {
    seed: u64,
    key: u64,
    initialized: bool,
    cols: usize,
    alternate: bool,
    overrides: Overrides,
    cursor: Option<(usize, usize)>,
    cursor_style: CursorStyle,
    cursor_cells: u8,
    row_hashes: Vec<u64>,
    row_meta: Vec<u64>,
    invalidated_rows: Vec<bool>,
    dirty: Vec<usize>,
}

impl Default for RowDiffCache {
    fn default() -> Self {
        Self::new()
    }
}

impl RowDiffCache {
    /// Create an uninitialized cache. The first [`RowDiffCache::observe`] call
    /// marks every row in `0..frame.lines.len()` dirty.
    pub fn new() -> Self {
        let rs = RandomState::new();
        let mut s0 = rs.build_hasher();
        s0.write_u64(0x676c_6974_7479_7264);
        let mut s1 = rs.build_hasher();
        s1.write_u64(0x726f_775f_6469_6666);
        Self {
            seed: s0.finish(),
            key: s1.finish() | 1,
            initialized: false,
            cols: 0,
            alternate: false,
            overrides: Overrides::default(),
            cursor: None,
            cursor_style: CursorStyle::default(),
            cursor_cells: 1,
            row_hashes: Vec::new(),
            row_meta: Vec::new(),
            invalidated_rows: Vec::new(),
            dirty: Vec::new(),
        }
    }

    /// Create a cache pre-seeded with `baseline` so the next
    /// [`RowDiffCache::observe`] or [`RowDiffCache::diff`] reports only rows
    /// that changed relative to `baseline`.
    pub fn from_frame(baseline: &Frame) -> Self {
        let mut cache = Self::new();
        let _ = cache.observe(baseline);
        cache
    }

    /// Invalidate the entire cached surface so the next [`RowDiffCache::observe`]
    /// or [`RowDiffCache::diff`] reports all `0..frame.lines.len()` rows dirty
    /// (for example after a theme, font, or renderer reset).
    pub fn reset(&mut self) {
        self.initialized = false;
        self.row_hashes.clear();
        self.row_meta.clear();
        self.invalidated_rows.clear();
        self.dirty.clear();
    }

    /// Mark a single visible row dirty for the next observation even if the
    /// underlying [`Frame`] cells on that row do not change (e.g. when a host
    /// selection or search decoration overlay moves).
    ///
    /// Indices outside the currently cached `0..self.row_hashes().len()` range
    /// (including on an uninitialized or reset cache, which already reports all
    /// rows dirty) are ignored without growing internal buffers.
    pub fn invalidate_row(&mut self, row: usize) {
        let cached_rows = self.row_hashes.len();
        if row >= cached_rows {
            return;
        }
        if self.invalidated_rows.len() < cached_rows {
            self.invalidated_rows.resize(cached_rows, false);
        }
        self.invalidated_rows[row] = true;
    }

    /// Mark multiple visible rows dirty for the next observation.
    pub fn invalidate_rows(&mut self, rows: impl IntoIterator<Item = usize>) {
        for row in rows {
            self.invalidate_row(row);
        }
    }

    /// Keyed 64-bit fingerprints of the most recently observed frame's rows.
    pub fn row_hashes(&self) -> &[u64] {
        &self.row_hashes
    }

    fn fingerprint_row(&self, spans: &[Span], wrapped: bool) -> (u64, u64) {
        let key = self.key;
        let mut h = fold64(self.seed, u64::from(wrapped), key);
        h = fold64(h, spans.len() as u64, key);
        let mut text_bytes = 0usize;
        for span in spans {
            let (w0, w1, w2, w3, text, color, background) = pack_span(span);
            text_bytes = text_bytes.wrapping_add(text.len());
            h = fold64(h, w0, key);
            h = fold64(h, w1, key);
            h = fold64(h, w2, key);
            h = fold64(h, w3, key);
            h = mix_bytes(h, text, key);
            h = mix_bytes(h, color, key);
            h = mix_bytes(h, background, key);
        }
        let meta = ((spans.len() as u64) << 33)
            | (((text_bytes as u64) & 0xFFFF_FFFF) << 1)
            | u64::from(wrapped);
        (mix64(h), meta)
    }

    /// Non-mutating query returning sorted visible row indices (`0..frame.lines.len()`)
    /// that differ from the cached baseline.
    pub fn diff(&self, frame: &Frame) -> Vec<usize> {
        let rows = frame.lines.len();
        if !self.initialized
            || self.cols != frame.cols
            || self.row_hashes.len() != rows
            || self.alternate != frame.alternate
            || self.overrides != frame.overrides
        {
            return (0..rows).collect();
        }
        let cursor_changed = (self.cursor, self.cursor_style, self.cursor_cells)
            != (frame.cursor, frame.cursor_style, frame.cursor_cells);
        let old_cursor = cursor_changed.then_some(self.cursor).flatten().map(|c| c.0);
        let new_cursor = cursor_changed
            .then_some(frame.cursor)
            .flatten()
            .map(|c| c.0);

        let mut out = Vec::new();
        for row in 0..rows {
            let forced = self.invalidated_rows.get(row).copied().unwrap_or(false);
            let cursor_dirty = old_cursor == Some(row) || new_cursor == Some(row);
            if forced || cursor_dirty {
                out.push(row);
                continue;
            }
            let wrapped = frame.wrapped.get(row).copied().unwrap_or(false);
            let (hash, meta) = self.fingerprint_row(&frame.lines[row], wrapped);
            if meta != self.row_meta[row] || hash != self.row_hashes[row] {
                out.push(row);
            }
        }
        out
    }

    /// Compare `frame` against the cached baseline, update the cache to `frame`
    /// in place (zero steady-state heap allocations), clear pending row
    /// invalidations, and return the sorted dirty row indices.
    pub fn observe(&mut self, frame: &Frame) -> &[usize] {
        let rows = frame.lines.len();
        let full_surface = !self.initialized
            || self.cols != frame.cols
            || self.row_hashes.len() != rows
            || self.alternate != frame.alternate
            || self.overrides != frame.overrides;

        let cursor_changed = (self.cursor, self.cursor_style, self.cursor_cells)
            != (frame.cursor, frame.cursor_style, frame.cursor_cells);
        let old_cursor = cursor_changed.then_some(self.cursor).flatten().map(|c| c.0);
        let new_cursor = cursor_changed
            .then_some(frame.cursor)
            .flatten()
            .map(|c| c.0);

        self.dirty.clear();
        if full_surface {
            self.row_hashes.clear();
            self.row_meta.clear();
            self.row_hashes.reserve(rows);
            self.row_meta.reserve(rows);
            self.dirty.reserve(rows);
            for row in 0..rows {
                let wrapped = frame.wrapped.get(row).copied().unwrap_or(false);
                let (hash, meta) = self.fingerprint_row(&frame.lines[row], wrapped);
                self.row_hashes.push(hash);
                self.row_meta.push(meta);
                self.dirty.push(row);
            }
        } else {
            for row in 0..rows {
                let wrapped = frame.wrapped.get(row).copied().unwrap_or(false);
                let (hash, meta) = self.fingerprint_row(&frame.lines[row], wrapped);
                let forced = self.invalidated_rows.get(row).copied().unwrap_or(false);
                let cursor_dirty = old_cursor == Some(row) || new_cursor == Some(row);
                let content_dirty = meta != self.row_meta[row] || hash != self.row_hashes[row];
                self.row_hashes[row] = hash;
                self.row_meta[row] = meta;
                if forced || cursor_dirty || content_dirty {
                    self.dirty.push(row);
                }
            }
        }

        self.initialized = true;
        self.cols = frame.cols;
        self.alternate = frame.alternate;
        self.overrides = frame.overrides;
        self.cursor = frame.cursor;
        self.cursor_style = frame.cursor_style;
        self.cursor_cells = frame.cursor_cells;
        self.invalidated_rows.clear();
        &self.dirty
    }
}

#[inline]
fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Bijective in both `state` (for fixed `word`, `key`) and `word` (for fixed
/// `state`, `key`), with no `state == word` cancellation or zero fixed point.
#[inline]
fn fold64(state: u64, word: u64, key: u64) -> u64 {
    (state.rotate_left(29).wrapping_add(key) ^ word)
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .rotate_left(31)
}

#[inline]
fn mix_bytes(mut state: u64, bytes: &[u8], key: u64) -> u64 {
    state = fold64(state, bytes.len() as u64, key);
    let (chunks, rem) = bytes.as_chunks::<8>();
    for &chunk in chunks {
        state = fold64(state, u64::from_le_bytes(chunk), key);
    }
    if !rem.is_empty() {
        let mut tail = [0u8; 8];
        tail[..rem.len()].copy_from_slice(rem);
        state = fold64(state, u64::from_le_bytes(tail), key);
    }
    state
}

#[inline]
fn pack_source(src: Option<Source>) -> u64 {
    match src {
        None => 0,
        Some(Source::Slot(slot)) => 0x0100_0000 | u64::from(slot),
        Some(Source::Fixed([r, g, b])) => {
            0x0200_0000 | (u64::from(r) << 16) | (u64::from(g) << 8) | u64::from(b)
        }
    }
}

#[inline]
fn pack_span(span: &Span) -> (u64, u64, u64, u64, &[u8], &[u8], &[u8]) {
    // Exhaustively destructure `Span`, `Ink`, and `Rendition` so adding any
    // future field fails to compile until included in the row fingerprint.
    let Span {
        col,
        text,
        color,
        background,
        bold,
        ink,
    } = span;
    let mut flags = u64::from(*bold);
    let w0 = *col as u64;
    if let Some(Ink {
        rendition:
            Rendition {
                italic,
                strikeout,
                underline,
                underline_color,
            },
        underline_source,
        fg,
        bg,
        bright,
        inverse,
        dim,
        exact,
    }) = *ink
    {
        let uline: u64 = match underline {
            None => 0,
            Some(UnderlineStyle::Single) => 1,
            Some(UnderlineStyle::Double) => 2,
            Some(UnderlineStyle::Curly) => 3,
            Some(UnderlineStyle::Dotted) => 4,
            Some(UnderlineStyle::Dashed) => 5,
        };
        flags |= (1 << 1)
            | (u64::from(italic) << 2)
            | (u64::from(strikeout) << 3)
            | (uline << 4)
            | (u64::from(inverse) << 7)
            | (u64::from(dim) << 8)
            | (u64::from(exact) << 9);
        let ucolor = match underline_color {
            None => 0,
            Some([r, g, b]) => {
                0x0100_0000 | (u64::from(r) << 16) | (u64::from(g) << 8) | u64::from(b)
            }
        };
        let w1 = (ucolor << 32) | pack_source(underline_source);
        let w2 = (pack_source(fg) << 32) | pack_source(bg);
        let w3 = (pack_source(bright) << 16) | flags;
        (
            w0,
            w1,
            w2,
            w3,
            text.as_bytes(),
            color.as_bytes(),
            background.as_bytes(),
        )
    } else {
        (
            w0,
            0,
            0,
            flags,
            text.as_bytes(),
            color.as_bytes(),
            background.as_bytes(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Geometry, GridCursorShape, SessionOptions, TerminalModel};

    fn sample_frame() -> Frame {
        let mut model =
            TerminalModel::new(Geometry::new(24, 4, 8., 16.), SessionOptions::default());
        model.feed(b"\x1b[31mrow-zero\x1b[0m\r\nrow-one\r\nrow-two\r\nrow-three");
        model.snapshot_frame()
    }

    #[test]
    fn direct_soft_wrap_and_line_mutations_never_produce_false_negatives() {
        let mut frame = sample_frame();
        let mut cache = RowDiffCache::from_frame(&frame);
        assert!(cache.diff(&frame).is_empty());
        assert!(cache.observe(&frame).is_empty());

        // Regression test for direct public-field mutation on `frame.wrapped[0]`:
        // mutating `wrapped[0]` in place without calling any helper on `Frame`
        // must immediately report row 0 changed.
        frame.wrapped[0] = !frame.wrapped[0];
        assert_eq!(cache.diff(&frame), vec![0]);
        assert_eq!(cache.observe(&frame), &[0]);
        assert!(cache.observe(&frame).is_empty());

        // Clearing `wrapped` after row 0 was wrapped must also report row 0 changed.
        frame.wrapped.clear();
        assert_eq!(cache.observe(&frame), &[0]);

        // Direct in-place mutation of `frame.lines[2]` text and `colors::Settings::paint_with`.
        frame.lines[2][0].text.push('!');
        assert_eq!(cache.observe(&frame), &[2]);

        let mut palette = crate::theme::Palette::default();
        palette.ansi[1] = [12, 220, 90];
        crate::colors::Settings::default().paint_with(&mut frame, palette);
        assert_eq!(cache.observe(&frame), &[0]);

        // Swapping `color` and `background` on a synthetic span is domain-separated.
        frame.lines[1] = vec![Span {
            col: 0,
            text: "x".into(),
            color: "#112233".into(),
            background: String::new(),
            bold: false,
            ink: None,
        }];
        assert_eq!(cache.observe(&frame), &[1]);
        frame.lines[1][0].color.clear();
        frame.lines[1][0].background = "#112233".into();
        assert_eq!(cache.observe(&frame), &[1]);

        // Full-width `Span::col` (including upper bits beyond 2^48 on 64-bit)
        // and `Span::bold` on synthetic `ink: None` spans are preserved without
        // bit-shift truncation or zero-word state erasure.
        let high_bit = 1usize << (usize::BITS - 4);
        frame.lines[1][0].col ^= high_bit;
        assert_eq!(cache.diff(&frame), vec![1]);
        assert_eq!(cache.observe(&frame), &[1]);
        frame.lines[1][0].bold = true;
        assert_eq!(cache.observe(&frame), &[1]);
    }

    #[test]
    fn word_mixer_is_bijective_on_single_word_deltas_and_has_no_zero_erasure() {
        let key = 0x517c_c1b7_2722_0a95 | 1;
        assert_ne!(fold64(0, 0, key), 0);
        // Feeding `word == state` must still depend on `(state, key)` rather
        // than collapsing to zero.
        let s1 = 0x1234_5678_9abc_def0;
        let s2 = 0xfedc_ba98_7654_3210;
        assert_ne!(fold64(s1, s1, key), 0);
        assert_ne!(fold64(s1, s1, key), fold64(s2, s2, key));
        // Flipping any single bit of `word` or `state` must produce a distinct output.
        for bit in 0..64 {
            let mask = 1u64 << bit;
            assert_ne!(fold64(s1, s2, key), fold64(s1, s2 ^ mask, key));
            assert_ne!(fold64(s1, s2, key), fold64(s1 ^ mask, s2, key));
        }
    }

    #[test]
    fn cache_invalidation_cursor_transitions_and_surface_resets_are_exact() {
        let mut frame = sample_frame();
        frame.cursor = Some((0, 2));
        let mut cache = RowDiffCache::new();
        assert_eq!(cache.observe(&frame), &[0, 1, 2, 3]);
        assert_eq!(cache.row_hashes().len(), 4);
        assert!(cache.observe(&frame).is_empty());

        // Vertical cursor move marks both departed and entered rows dirty.
        frame.cursor = Some((3, 2));
        assert_eq!(cache.observe(&frame), &[0, 3]);

        // Horizontal cursor move and cursor shape change over unchanged glyphs mark that row.
        frame.cursor = Some((3, 5));
        assert_eq!(cache.observe(&frame), &[3]);
        frame.cursor_style.shape = GridCursorShape::Line;
        assert_eq!(cache.observe(&frame), &[3]);

        // Targeted row invalidation (including out-of-range indices) marks valid rows once.
        cache.invalidate_rows([2, 1, 2, 99]);
        assert_eq!(cache.diff(&frame), vec![1, 2]);
        assert_eq!(cache.observe(&frame), &[1, 2]);
        assert!(cache.observe(&frame).is_empty());

        // Explicit `reset()` invalidates the entire cached surface.
        cache.reset();
        assert!(cache.row_hashes().is_empty());
        assert_eq!(cache.observe(&frame), &[0, 1, 2, 3]);

        // Geometry or alternate-screen changes invalidate all visible rows.
        frame.cols += 1;
        assert_eq!(cache.observe(&frame), &[0, 1, 2, 3]);
        frame.alternate = true;
        assert_eq!(cache.observe(&frame), &[0, 1, 2, 3]);

        // Shrinking to an empty frame and growing back preserves exact row tracking.
        let empty = Frame::default();
        assert!(cache.observe(&empty).is_empty());
        assert_eq!(cache.observe(&frame), &[0, 1, 2, 3]);
    }

    #[test]
    fn out_of_bounds_and_usize_max_invalidations_never_overflow_or_allocate() {
        let frame = sample_frame();

        // Uninitialized cache ignores arbitrary out-of-bounds indices without allocating.
        let mut uninit = RowDiffCache::new();
        uninit.invalidate_row(usize::MAX);
        uninit.invalidate_rows([0, 4, 1_000_000_000, usize::MAX - 1, usize::MAX]);
        assert_eq!(uninit.invalidated_rows.capacity(), 0);
        assert_eq!(uninit.observe(&frame), &[0, 1, 2, 3]);

        // Initialized 4-row cache ignores `>= 4` (including `usize::MAX`) without
        // integer overflow or runaway heap allocation while honoring valid rows.
        uninit.invalidate_row(usize::MAX);
        uninit.invalidate_rows([2, 4, 1_000_000_000, usize::MAX - 1, usize::MAX]);
        assert_eq!(uninit.invalidated_rows.len(), 4);
        assert!(uninit.invalidated_rows.capacity() <= 64);
        assert_eq!(uninit.diff(&frame), vec![2]);
        assert_eq!(uninit.observe(&frame), &[2]);
        assert!(uninit.observe(&frame).is_empty());
    }
}
