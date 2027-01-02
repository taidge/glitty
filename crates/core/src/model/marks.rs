//! Shell prompts are absolute buffer rows. OSC is untrusted output: only
//! boundaries and a signed exit status are recorded, never a command string.
use crate::{
    Frame,
    buffer::{row_at, wrapped},
};
use alacritty_terminal::{
    Grid,
    grid::Dimensions,
    index::Column,
    term::cell::{Cell, Flags, LineLength},
};
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};
#[cfg(any(feature = "pty-portable", feature = "pty-alacritty"))]
#[path = "shell.rs"]
mod shell;
#[cfg(any(feature = "pty-portable", feature = "pty-alacritty"))]
pub(crate) use shell::{ShellCommand, configure};

// Cover the entire scrollback and the maximum live screen, even when a
// process repeatedly sends OSC updates without printing any new lines.
const MAX_MARKS: usize = crate::HISTORY + 300;

/// Reason why a marked command block's output cannot be copied.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandOutputError {
    /// A full-screen program currently owns the alternate screen.
    AlternateScreen,
    /// No executed OSC 133 / 633 command block is retained in scrollback.
    NoMarkedCommand,
    /// No prompt block is actively selected via prompt navigation.
    NoNavigatedPrompt,
    /// The target command block has started (`133;C`) without finishing.
    CommandRunning,
    /// The target command block completed without non-whitespace output.
    EmptyOutput,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct Mark {
    /// First row of the prompt, or command start if the shell omits A.
    pub row: usize,
    pub prompt_col: usize,
    pub command: Option<usize>,
    pub command_col: usize,
    pub executed: Option<usize>,
    pub executed_col: usize,
    pub end: Option<usize>,
    pub end_col: usize,
    pub exit: Option<i32>,
    /// Monotonic receipt times of the first C and the matching D. The
    /// terminal never accepts a timestamp from the process itself.
    pub started_at: Option<Instant>,
    pub finished_at: Option<Instant>,
}

impl Mark {
    /// Completion time and elapsed execution time, excluding prompt input.
    /// An inferred end at the next prompt is not a completion report.
    pub fn timing(&self) -> Option<(Instant, Duration)> {
        self.executed?;
        self.end?;
        self.exit?;
        let end = self.finished_at?;
        Some((end, end.saturating_duration_since(self.started_at?)))
    }

    fn last_row(&self) -> usize {
        self.end
            .or(self.executed)
            .or(self.command)
            .unwrap_or(self.row)
    }

    fn navigable(&self) -> bool {
        // An empty prompt (Enter/Ctrl+C) has no exit code. A command that
        // has started but not finished is already a valid jump destination.
        self.exit.is_some() || self.executed.is_some()
    }
}

#[derive(Default)]
pub struct Marks {
    rows: VecDeque<Mark>,
}

impl Marks {
    pub(super) fn at_or_before(&self, row: usize) -> Option<&Mark> {
        let end = self.rows.partition_point(|mark| mark.row <= row);
        self.rows.get(end.checked_sub(1)?)
    }

    pub(crate) fn after(&self, row: usize) -> Option<&Mark> {
        self.rows.get(self.rows.partition_point(|m| m.row <= row))
    }

    pub(super) fn latest(&self) -> Option<&Mark> {
        self.rows.back()
    }

    pub(crate) fn latest_executed(&self) -> Option<&Mark> {
        self.rows.iter().rev().find(|m| m.executed.is_some())
    }

    pub fn clear(&mut self) {
        self.rows.clear();
    }

    pub(super) fn trim(&mut self, base: usize) {
        while self.rows.front().is_some_and(|m| m.row < base) {
            self.rows.pop_front();
        }
        if self.rows.capacity() > 1024 && self.rows.len() < self.rows.capacity() / 4 {
            self.rows.shrink_to_fit();
        }
    }

    fn prompt(&mut self, row: usize, col: usize) {
        // Repainting a prompt or moving the cursor back after clearing the
        // screen replaces markers there. Keep the ordering strict.
        while self
            .rows
            .back()
            .is_some_and(|m| m.row >= row || m.last_row() > row)
        {
            self.rows.pop_back();
        }
        if self
            .rows
            .back()
            .is_some_and(|m| m.end.is_none() && m.executed.is_none())
        {
            self.rows.pop_back();
        }
        if let Some(mark) = self.rows.back_mut()
            && mark.end.is_none()
        {
            mark.end = Some(row);
            mark.end_col = col;
        }
        if self.rows.len() == MAX_MARKS {
            self.rows.pop_front();
        }
        self.rows.push_back(Mark {
            row,
            prompt_col: col,
            ..Mark::default()
        });
    }

    /// Called after the VT parser has assembled one complete OSC sequence.
    /// Both FinalTerm and VS Code use A/B/C/D. Cwd, raw command and
    /// environment OSC payloads are deliberately ignored.
    pub fn osc(&mut self, row: usize, params: &[&[u8]]) {
        self.osc_at(row, 0, params);
    }

    /// The column is a cell boundary and may equal the terminal width
    /// when Alacritty has deferred a wrap until the next printable glyph.
    pub fn osc_at(&mut self, row: usize, col: usize, params: &[&[u8]]) {
        let [protocol, stage, rest @ ..] = params else {
            return;
        };
        if !matches!(*protocol, b"133" | b"633") {
            return;
        }
        if *stage == b"A" {
            self.prompt(row, col);
            return;
        }
        if *stage == b"B" && self.rows.back().is_none_or(|m| m.end.is_some()) {
            self.prompt(row, col);
        }
        let Some(mark) = self.rows.back_mut() else {
            return;
        };
        if mark.end.is_some() || row < mark.last_row() {
            return;
        }
        match *stage {
            b"B" if mark.executed.is_none() => {
                mark.command = Some(row);
                mark.command_col = col;
            }
            b"C" if mark.executed.is_none() => {
                mark.executed = Some(row);
                mark.executed_col = col;
                mark.started_at = Some(Instant::now());
            }
            b"D" => {
                mark.end = Some(row);
                mark.end_col = col;
                if mark.executed.is_some() {
                    mark.finished_at = Some(Instant::now());
                }
                mark.exit = rest
                    .first()
                    .filter(|v| v.len() <= 11)
                    .and_then(|v| std::str::from_utf8(v).ok()?.parse().ok());
            }
            _ => {}
        }
    }

    /// Inclusive bounds of the entire retained buffer, not just the viewport.
    pub fn visible(&self, base: usize, bottom: usize) -> Vec<Mark> {
        let first = self.rows.partition_point(|m| m.row < base);
        self.rows
            .iter()
            .skip(first)
            .take_while(|m| m.row <= bottom)
            .cloned()
            .collect()
    }
}

/// Coordinates of hard lines relative to the cursor survive changes to
/// scrollback length. Keep only geometry and fingerprints across a resize.
#[derive(Default)]
pub(crate) struct Reflow {
    base: usize,
    width: usize,
    cursor: usize,
    // Logical line number and cell offset for each physical row.
    rows: Vec<(usize, usize)>,
    signatures: Vec<u64>,
}

impl Reflow {
    pub(super) fn capture(grid: &Grid<Cell>, base: usize) -> Self {
        let width = grid.columns();
        let mut rows = Vec::with_capacity(grid.total_lines());
        let mut signatures = Vec::new();
        let mut offset = 0;
        let mut signature = DefaultHasher::new();
        for index in 0..grid.total_lines() {
            let row = row_at(grid, 0, index);
            rows.push((signatures.len(), offset));
            for col in 0..row.line_length().0 {
                let cell = &row[Column(col)];
                if cell.flags.intersects(
                    Flags::HIDDEN | Flags::LEADING_WIDE_CHAR_SPACER | Flags::WIDE_CHAR_SPACER,
                ) || cell.c == ' ' && cell.zerowidth().is_none_or(|v| v.is_empty())
                {
                    continue;
                }
                (offset + col).hash(&mut signature);
                cell.c.hash(&mut signature);
                cell.zerowidth().hash(&mut signature);
            }
            if wrapped(row) && index + 1 < grid.total_lines() {
                offset += width
                    - usize::from(
                        row[grid.last_column()]
                            .flags
                            .contains(Flags::LEADING_WIDE_CHAR_SPACER),
                    );
            } else {
                signatures.push(signature.finish());
                signature = DefaultHasher::new();
                offset = 0;
            }
        }
        let cursor = rows[grid.history_size() + grid.cursor.point.line.0 as usize].0;
        Self {
            base,
            width,
            cursor,
            rows,
            signatures,
        }
    }

    pub(super) fn translate(&self, next: &Self, row: usize, col: usize) -> Option<(usize, usize)> {
        if col > self.width {
            return None;
        }
        let &(line, start) = self.rows.get(row.checked_sub(self.base)?)?;
        let target = (line + next.cursor).checked_sub(self.cursor)?;
        if self.signatures[line] != *next.signatures.get(target)? {
            return None;
        }
        let point = (target, start + col);
        let index = next.rows.partition_point(|&p| p <= point).checked_sub(1)?;
        let (number, left) = next.rows[index];
        let right = point.1.checked_sub(left)?;
        (number == target && right <= next.width).then_some((next.base + index, right))
    }

    fn remap(&self, next: &Self, mut m: Mark) -> Option<Mark> {
        (m.row, m.prompt_col) = self.translate(next, m.row, m.prompt_col)?;
        for (row, col) in [
            (&mut m.command, &mut m.command_col),
            (&mut m.executed, &mut m.executed_col),
            (&mut m.end, &mut m.end_col),
        ] {
            if let Some(r) = row {
                (*r, *col) = self.translate(next, *r, *col)?;
            }
        }
        Some(m)
    }
}

impl Marks {
    pub(super) fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub(super) fn after_resize(&mut self, previous: &Reflow, next: &Reflow) {
        // A clipped line must not become a different command. If resizing
        // merges multiple prompt rows keep the newest, as for live repaints.
        let mut mapped = VecDeque::new();
        for m in self
            .rows
            .drain(..)
            .rev()
            .filter_map(|m| previous.remap(next, m))
        {
            if mapped.front().is_none_or(|other: &Mark| m.row < other.row) {
                mapped.push_front(m);
            }
        }
        self.rows = mapped;
    }
}

#[derive(Clone, Copy, Default)]
enum Position {
    Top,
    Mark(usize),
    #[default]
    Bottom,
}

#[derive(Default)]
pub struct Navigation {
    position: Position,
}

impl Navigation {
    /// Continue previous/next navigation from a picker selection.
    pub fn select(&mut self, row: usize) {
        self.position = Position::Mark(row);
    }

    pub fn at_command(&self) -> bool {
        matches!(self.position, Position::Mark(_))
    }
    /// Typing, clearing or explicitly changing sessions resets navigation.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Return an absolute destination. Keep the last jump as an anchor while
    /// it is on screen. A manual scroll away starts from the viewport top.
    pub fn step(&mut self, frame: &Frame, previous: bool) -> Option<usize> {
        let top = frame.top.max(frame.base);
        let last = top.saturating_add(frame.lines.len().saturating_sub(1));
        let bottom = last.saturating_add(frame.scrollback);
        let mut marks = frame
            .marks
            .iter()
            .filter(|m| m.navigable() && (frame.base..=bottom).contains(&m.row))
            .map(|m| m.row);
        if frame.alternate || frame.lines.is_empty() || marks.clone().next().is_none() {
            self.clear();
            return None;
        }
        let anchor = match self.position {
            Position::Top if top != frame.base => Position::Mark(top),
            Position::Bottom if frame.scrollback != 0 => Position::Mark(top),
            Position::Mark(row)
                if !(top..=last).contains(&row)
                    || !frame.marks.iter().any(|m| m.row == row && m.navigable()) =>
            {
                Position::Mark(top)
            }
            other => other,
        };
        let target = match (previous, anchor) {
            (true, Position::Bottom) => marks.next_back(),
            (false, Position::Top) => marks.next(),
            (true, Position::Mark(row)) => marks.rfind(|&m| m < row),
            (false, Position::Mark(row)) => marks.find(|&m| m > row),
            _ => None,
        };
        if let Some(row) = target {
            self.position = Position::Mark(row);
            Some(row)
        } else if previous {
            self.position = Position::Top;
            Some(frame.base)
        } else {
            self.position = Position::Bottom;
            Some(bottom)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiline_prompts_and_exit_codes_are_absolute_and_protocol_independent() {
        let mut marks = Marks::default();
        for (i, protocol) in [b"133", b"633"].into_iter().enumerate() {
            let start = 100 + i * 10;
            marks.osc(start, &[protocol, b"A"]);
            marks.osc(start + 1, &[protocol, b"P", b"Cwd=untrusted"]);
            marks.osc(start + 2, &[protocol, b"B"]);
            marks.osc(
                start + 2,
                &[protocol, b"E", b"never run this", b"untrusted"],
            );
            marks.osc(start + 3, &[protocol, b"C"]);
            let began = marks.latest().unwrap().started_at.unwrap();
            assert_eq!(marks.latest().unwrap().timing(), None);
            marks.osc(start + 4, &[protocol, b"C"]);
            marks.osc(start + 9, &[protocol, b"D", b"-7"]);
            let ended = marks.latest().unwrap().finished_at.unwrap();
            marks.osc(start + 9, &[protocol, b"D", b"0"]);
            assert_eq!(
                marks.latest().unwrap().timing(),
                Some((ended, ended.saturating_duration_since(began)))
            );
            assert_eq!(
                marks.visible(start, start),
                [Mark {
                    row: start,
                    command: Some(start + 2),
                    executed: Some(start + 3),
                    end: Some(start + 9),
                    exit: Some(-7),
                    started_at: Some(began),
                    finished_at: Some(ended),
                    ..Mark::default()
                }]
            );
        }
        assert!(marks.visible(101, 109).is_empty());
        assert_eq!(marks.visible(100, 110).len(), 2);
        marks.clear();
        assert!(marks.visible(0, usize::MAX).is_empty());
    }

    #[test]
    fn timing_requires_a_matching_execute_and_finish_with_an_exit_code() {
        let mut marks = Marks::default();
        marks.osc(0, &[b"633", b"A"]);
        marks.osc(1, &[b"633", b"D", b"0"]);
        marks.osc(1, &[b"633", b"A"]);
        marks.osc(1, &[b"633", b"C"]);
        marks.osc(2, &[b"633", b"D"]);
        marks.osc(2, &[b"633", b"A"]);
        marks.osc(2, &[b"633", b"C"]);
        marks.osc(3, &[b"633", b"A"]); // Inferred boundary, no finish report.
        marks.osc(3, &[b"633", b"C"]);
        let rows = marks.visible(0, 3);
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().all(|mark| mark.timing().is_none()));

        let start = Instant::now();
        let duration = Duration::from_millis(1234);
        let mark = Mark {
            executed: Some(0),
            end: Some(1),
            exit: Some(0),
            started_at: Some(start),
            finished_at: Some(start + duration),
            ..Mark::default()
        };
        assert_eq!(mark.timing(), Some((start + duration, duration)));
    }

    #[test]
    fn ignored_metadata_repaints_invalid_status_and_reset_do_not_forge_success() {
        let mut marks = Marks::default();
        let malformed_inputs: &[&[&[u8]]] = &[
            &[],
            &[b"633"],
            &[b"7", b"A"],
            &[b"633", b"C"],
            &[b"133", b"D", b"0"],
            &[b"633", b"X", b"1"],
        ];
        for malformed in malformed_inputs {
            marks.osc(12, malformed);
        }
        assert!(marks.visible(0, 20).is_empty());
        marks.osc(12, &[b"633", b"A"]);
        marks.osc(12, &[b"633", b"B"]);
        marks.osc(13, &[b"633", b"A"]);
        marks.osc(14, &[b"633", b"B"]);
        marks.osc(13, &[b"633", b"D", b"0"]);
        marks.osc(15, &[b"633", b"D", b"4294967296"]);
        assert_eq!(
            marks.visible(0, 20),
            [Mark {
                row: 13,
                command: Some(14),
                end: Some(15),
                ..Mark::default()
            }]
        );
        marks.osc(16, &[b"133", b"B"]);
        marks.osc(17, &[b"133", b"D", b"255"]);
        assert_eq!(marks.visible(16, 16)[0].exit, Some(255));
        marks.osc(0, &[b"133", b"A"]);
        assert_eq!(marks.visible(0, 20), [Mark::default()]);
    }

    #[test]
    fn retained_rows_are_bounded_and_duplicate_prompt_updates_are_coalesced() {
        let mut marks = Marks::default();
        for row in 0..MAX_MARKS + 3 {
            marks.osc(row, &[b"133", b"A"]);
            marks.osc(row, &[b"133", b"A"]);
            marks.osc(row, &[b"133", b"D", b"0"]);
        }
        assert_eq!(marks.rows.len(), MAX_MARKS);
        assert_eq!(marks.rows.front().unwrap().row, 3);
        assert!(marks.visible(0, 2).is_empty());
    }

    #[test]
    fn select_continues_in_either_direction_including_unknown_exit_status() {
        let mut nav = Navigation::default();
        let mut marks = Marks::default();
        for row in [100, 102, 104] {
            marks.osc_at(row, 1, &[b"133", b"A"]);
            marks.osc_at(row, 4, &[b"133", b"B"]);
            marks.osc_at(row, 9, &[b"133", b"C"]);
            marks.osc_at(row + 1, 0, &[b"133", b"D"]);
        }
        let frame = Frame {
            base: 100,
            top: 100,
            lines: vec![vec![]; 6],
            marks: marks.visible(100, 105),
            ..Default::default()
        };
        assert_eq!(frame.marks[1].command_col, 4);
        assert_eq!(frame.marks[1].executed_col, 9);
        nav.select(102);
        assert_eq!(nav.step(&frame, true), Some(100));
        nav.select(102);
        assert_eq!(nav.step(&frame, false), Some(104));
    }

    #[test]
    fn navigation_walks_running_and_finished_commands_then_both_edges() {
        let mut nav = Navigation::default();
        let mut frame = Frame {
            lines: vec![vec![]; 5],
            base: 100,
            top: 116,
            ..Default::default()
        };
        assert_eq!(nav.step(&frame, true), None);
        frame.marks = vec![
            Mark {
                row: 101,
                exit: Some(0),
                end: Some(105),
                ..Default::default()
            },
            Mark {
                row: 106,
                end: Some(107),
                ..Default::default()
            },
            Mark {
                row: 110,
                exit: Some(1),
                end: Some(115),
                ..Default::default()
            },
            Mark {
                row: 118,
                executed: Some(119),
                ..Default::default()
            },
        ];
        assert_eq!(nav.step(&frame, true), Some(118));
        assert!(nav.at_command());
        assert_eq!(nav.step(&frame, true), Some(110));
        frame.top = 109;
        frame.scrollback = 7;
        assert_eq!(nav.step(&frame, true), Some(101));
        frame.top = 100;
        frame.scrollback = 16;
        assert_eq!(nav.step(&frame, true), Some(100));
        assert!(!nav.at_command());
        assert_eq!(nav.step(&frame, false), Some(101));
        assert_eq!(nav.step(&frame, false), Some(110));
        frame.top = 109;
        frame.scrollback = 7;
        assert_eq!(nav.step(&frame, false), Some(118));
        frame.top = 116;
        frame.scrollback = 0;
        assert_eq!(nav.step(&frame, false), Some(120));
        frame.top = 112;
        frame.scrollback = 4;
        assert_eq!(nav.step(&frame, true), Some(110));
        frame.alternate = true;
        assert_eq!(nav.step(&frame, true), None);
        nav.clear();
        frame.alternate = false;
        frame.top = 116;
        frame.scrollback = 0;
        frame.marks.last_mut().unwrap().executed = None;
        assert_eq!(nav.step(&frame, true), Some(110));
    }
}
