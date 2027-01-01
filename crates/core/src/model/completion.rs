//! Terminal completions operate only on visible input at a live shell prompt.
use crate::{
    Display, Terminal,
    buffer::{row_at, wrapped},
};
use alacritty_terminal::{
    grid::Dimensions,
    index::Column,
    term::{
        TermMode,
        cell::{Cell, Flags, LineLength},
    },
    vte::ansi::{Color, NamedColor},
};
use std::{ops::Range, sync::atomic::Ordering};
use unicode_segmentation::UnicodeSegmentation;

/// Limit on a prompt or replacement, in UTF-8 bytes.
pub const MAX_BYTES: usize = 8192;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub generation: u64,
    pub revision: u64,
    pub text: String,
    /// Shell ghost text immediately following the caret, outside the editable input.
    pub prediction: Option<String>,
    /// UTF-8 byte offset in text. Row and column are zero-based viewport cells.
    pub cursor: usize,
    pub row: usize,
    pub col: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Command,
    File,
    Folder,
    History,
    Inline,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Item {
    pub label: String,
    pub detail: String,
    pub kind: Kind,
    /// Already escaped for the target shell.
    pub insert: String,
    /// UTF-8 byte range in the prompt, including any suffix to replace.
    pub replace: Range<usize>,
}

impl Prompt {
    /// The shell owns the predicted text. This item describes what Right
    /// would accept, but its insert field is never written to the PTY.
    pub fn inline_item(&self) -> Option<Item> {
        let prediction = self.prediction.as_deref()?;
        if self.cursor != self.text.len()
            || self.cursor.saturating_add(prediction.len()) > MAX_BYTES
            || prediction.trim().is_empty()
            || !self.text.chars().chain(prediction.chars()).all(safe)
        {
            return None;
        }
        let start = self.text.rfind(' ').map_or(0, |n| n + 1);
        let mut line = self.text.clone();
        line.push_str(prediction);
        if !boundary(&line, start) || !boundary(&line, self.cursor) {
            return None;
        }
        let label = line.split_off(start);
        Some(Item {
            insert: label.clone(),
            label,
            detail: "Inline suggestion".to_owned(),
            kind: Kind::Inline,
            replace: start..self.cursor,
        })
    }
}

impl Terminal {
    pub fn completion_prompt(&self) -> Option<Prompt> {
        let display = self.shared.source.0.lock().ok()?;
        self.live_prompt(&display)
    }

    pub(super) fn live_prompt(&self, display: &Display) -> Option<Prompt> {
        if self.shared.exited.load(Ordering::Acquire) || self.shared.closing.load(Ordering::Acquire)
        {
            return None;
        }
        prompt_at(display)
    }

    pub fn accept_completion(
        &self,
        prompt: &Prompt,
        item: &Item,
        trailing_space: bool,
        run: bool,
    ) -> Result<(), String> {
        // No parser update, cursor move or screen switch may intervene
        // between checking the full snapshot and queuing the edit.
        let mut display = self
            .shared
            .source
            .0
            .lock()
            .map_err(|_| "Terminal unavailable")?;
        if display.completion_sent == Some(prompt.revision)
            || self.live_prompt(&display).as_ref() != Some(prompt)
        {
            return Err("Terminal input changed. Request completions again.".into());
        }
        let app_cursor = display.term.mode().contains(TermMode::APP_CURSOR);
        let input = sequence(prompt, item, trailing_space, run, app_cursor)
            .ok_or_else(|| "Invalid terminal completion or replacement range".to_owned())?;
        if !input.is_empty() {
            self.enqueue(input.into_bytes())?;
            // A double click can arrive before the PTY echoes the first
            // edit. Consume this revision only on a successful enqueue.
            display.completion_sent = Some(display.revision);
            display.motion.cancel();
        }
        Ok(())
    }
}

fn safe(c: char) -> bool {
    !c.is_control()
        && !matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn boundary(text: &str, byte: usize) -> bool {
    byte == text.len()
        || text
            .grapheme_indices(true)
            .any(|(offset, _)| offset == byte)
}

// Style changes in the editable input itself (for example syntax colouring)
// are common. Only consider the final contiguous run beyond the caret.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Style(Color, Color, Flags);

impl Style {
    fn of(cell: &Cell) -> Self {
        let mask =
            Flags::BOLD | Flags::DIM | Flags::ITALIC | Flags::INVERSE | Flags::ALL_UNDERLINES;
        Self(cell.fg, cell.bg, cell.flags & mask)
    }

    fn prediction(self, tail: &str) -> bool {
        if self.2.intersects(Flags::DIM | Flags::ITALIC) {
            return true;
        }
        // PSReadLine can emit grey text without SGR dim. A coloured run
        // starting with its own space is also used by shell predictions.
        match self.0 {
            Color::Named(NamedColor::BrightBlack) | Color::Indexed(8 | 232..=255) => true,
            Color::Spec(rgb) if rgb.r == rgb.g && rgb.g == rgb.b => true,
            Color::Named(NamedColor::Foreground) => false,
            _ => tail.starts_with(' '),
        }
    }
}

pub(crate) fn prompt_at(display: &Display) -> Option<Prompt> {
    let generation = display.activity.reading_prompt()?;
    read_at(display, generation, display.idle_prompt()?)
}

pub(crate) fn read_at(
    display: &Display,
    generation: u64,
    (start, column): crate::Point,
) -> Option<Prompt> {
    let grid = display.term.grid();
    let mode = display.term.mode();
    if grid.display_offset() != 0
        || mode.intersects(TermMode::ALT_SCREEN | TermMode::VI)
        || !mode.contains(TermMode::SHOW_CURSOR)
        || display.synchronizing()
    {
        return None;
    }
    let base = display.base();
    let cursor = &grid.cursor;
    let row = usize::try_from(cursor.point.line.0).ok()?;
    let cols = grid.columns();
    let y = base + grid.history_size() + row;
    // A full-width row can have a deferred wrap. The caret is visually
    // on the final column, but text through that cell has been typed.
    let x = cursor.point.column.0 + usize::from(cursor.input_needs_wrap);
    if start < base
        || column > cols
        || (start, column) > (y, x)
        || row >= grid.screen_lines()
        || x > cols
        || cursor.template.flags.contains(Flags::HIDDEN)
        || (x < cols
            && grid[cursor.point.line][Column(x)]
                .flags
                .contains(Flags::WIDE_CHAR_SPACER))
    {
        return None;
    }
    let mut text = String::new();
    let mut byte = None;
    let mut left_style = None;
    let mut suffix = None;
    for r in start..base + grid.total_lines() {
        let line = row_at(grid, base, r);
        let wraps = wrapped(line);
        if r < y && !wraps {
            return None; // Hard newlines and continuation prompts are not one editable line.
        }
        let from = if r == start { column } else { 0 };
        let to = if wraps {
            cols
        } else {
            line.line_length().0.max(if r == y { x } else { 0 })
        };
        for c in from..to {
            let cell = &line[Column(c)];
            if cell.flags.contains(Flags::HIDDEN) {
                return None;
            }
            if (r, c) == (y, x) {
                byte = Some(text.len());
            }
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                if (r, c) == (y, x) || c == from {
                    return None;
                }
                continue;
            }
            if cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let style = Style::of(cell);
            if byte.is_none() {
                if cell.c != ' ' {
                    left_style = Some(style);
                }
            } else if !(cell.c == ' '
                && style.0 == Color::Named(NamedColor::Foreground)
                && style.2.is_empty())
                && suffix.is_none_or(|(previous, _)| previous != style)
            {
                // ConPTY can represent the gap between two words as
                // unpainted default cells even when both words are dim.
                suffix = Some((style, text.len()));
            }
            for ch in
                std::iter::once(cell.c).chain(cell.zerowidth().unwrap_or_default().iter().copied())
            {
                if !safe(ch) || text.len() + ch.len_utf8() > MAX_BYTES {
                    return None;
                }
                text.push(ch);
            }
        }
        if r == y && to == x {
            byte = Some(text.len());
        }
        if !wraps {
            break;
        }
    }
    let byte = byte?;
    let mut prediction = None;
    if let Some((style, offset)) = suffix
        && left_style != Some(style)
        && style.prediction(&text[offset..])
    {
        // A styled tail beyond editable characters isn't accepted by
        // Right at this position. ConPTY may leave a single unstyled gap
        // at the beginning of a prediction. Don't include a right prompt
        // separated from the caret by a long stretch of empty cells.
        if matches!(&text[byte..offset], "" | " ") {
            let tail = text[byte..].trim_end_matches(' ');
            if !tail.trim().is_empty() && boundary(&text, byte) {
                prediction = Some(tail.to_owned());
            }
        }
        text.truncate(offset);
    }
    text.truncate(text.trim_end_matches(' ').len().max(byte));
    if !boundary(&text, byte) {
        return None;
    }
    Some(Prompt {
        generation,
        revision: display.revision,
        text,
        prediction,
        cursor: byte,
        row,
        col: cursor.point.column.0.min(cols - 1),
    })
}

/// Validate standalone fields before checking against a specific live prompt.
pub fn valid(item: &Item) -> bool {
    [item.label.as_str(), item.insert.as_str()]
        .iter()
        .all(|s| s.len() <= MAX_BYTES && !s.trim().is_empty() && s.chars().all(safe))
        && item.replace.start <= item.replace.end
}

fn sequence(
    prompt: &Prompt,
    item: &Item,
    space: bool,
    run: bool,
    app_cursor: bool,
) -> Option<String> {
    let Range { start, end } = item.replace.clone();
    let text = &prompt.text;
    if !valid(item)
        || !(start..=end).contains(&prompt.cursor)
        || ![start, prompt.cursor, end]
            .into_iter()
            .all(|offset| boundary(text, offset))
    {
        return None;
    }
    let arrow = if app_cursor { "\x1bOC" } else { "\x1b[C" };
    if item.kind == Kind::Inline {
        // Providers may contribute a richer detail, never a different
        // command, range or visible label. Accept exactly one shell action.
        let expected = prompt.inline_item()?;
        return (item.label == expected.label
            && item.insert == expected.insert
            && item.replace == expected.replace)
            .then(|| arrow.to_owned());
    }
    let left = &text[start..prompt.cursor];
    let right = &text[prompt.cursor..end];
    let common: usize = left
        .graphemes(true)
        .zip(item.insert.graphemes(true))
        .take_while(|(a, b)| a == b)
        .map(|(s, _)| s.len())
        .sum();
    let insert = &item.insert[common..];
    let mut keys = String::new();
    // The suffix is already present: move over it without rewriting any
    // part of the line or accepting a shell's uncommitted ghost text.
    if common == left.len() && insert == right {
        keys.push_str(&arrow.repeat(right.graphemes(true).count()));
    } else {
        keys.push_str(&"\x7f".repeat(left[common..].graphemes(true).count()));
        keys.push_str(&"\x1b[3~".repeat(right.graphemes(true).count()));
        keys.push_str(insert);
    }
    if space && item.kind != Kind::Folder && !item.insert.ends_with(' ') {
        keys.push_str(if text[end..].starts_with(' ') {
            arrow
        } else {
            " "
        });
    }
    if run {
        keys.push('\r');
    }
    Some(keys)
}

#[cfg(test)]
#[path = "completion_tests.rs"]
mod tests;
