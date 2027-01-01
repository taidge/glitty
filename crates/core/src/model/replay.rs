//! Restore a display transcript, never a stream of PTY input or live events.
use super::{Display, Terminal};
use alacritty_terminal::{
    grid::Dimensions,
    index::Line,
    term::{
        cell::{Cell, Flags},
        color::Colors,
    },
    vte::{
        self,
        ansi::{Attr, Color, Handler, NamedColor, Processor},
    },
};
use std::fmt::Write as _;

const MAX_BYTES: usize = 1024 * 1024;
const HISTORY_LABEL: &str = "History restored";
const RESET: &str = "\x1b[0m";

impl Terminal {
    /// Copy the active screen and up to scrollback additional physical rows,
    /// independently of the viewport offset. Read cells under one grid lock.
    pub fn snapshot_replay(&self, scrollback: usize, max_bytes: usize) -> (u16, u16, String) {
        let display = self.shared.source.0.lock().unwrap();
        let grid = display.term.grid();
        let rows = grid.screen_lines();
        let columns = grid.columns();
        let limit = max_bytes.min(MAX_BYTES);
        let first = -(grid.history_size().min(scrollback) as i32);
        let mut lines = Vec::new();
        let mut bytes = 0;
        for line in (first..rows as i32).rev() {
            if bytes >= limit {
                break;
            }
            let cells = &grid[Line(line)][..];
            let wrapped = cells[columns - 1].flags.contains(Flags::WRAPLINE);
            let end = if wrapped {
                columns
            } else {
                cells.iter().rposition(occupied).map_or(0, |col| col + 1)
            };
            if end == 0 && lines.is_empty() {
                continue;
            }
            let colors = display.term.colors();
            let mut text = encode(&cells[..end], colors, limit - bytes);
            if !wrapped && !lines.is_empty() {
                text.push_str("\r\n");
            }
            if text.len() > limit - bytes {
                // If even the newest row won't fit, keep a suffix by cell.
                // A raw byte slice could split a cluster or its SGR sequence.
                if lines.is_empty() {
                    let (mut start, mut upper) = (0, end);
                    while start < upper {
                        let i = (start + upper) / 2;
                        if encode(&cells[i..end], colors, limit).len() > limit {
                            start = i + 1;
                        } else {
                            upper = i;
                        }
                    }
                    text = encode(&cells[start..end], colors, limit);
                    if text.len() <= limit {
                        bytes += text.len();
                        lines.push(text);
                    }
                }
                break;
            }
            bytes += text.len();
            lines.push(text);
        }
        drop(display);
        let mut output = String::with_capacity(bytes);
        for line in lines.into_iter().rev() {
            output.push_str(&line);
        }
        (rows as u16, columns as u16, output)
    }
}

fn occupied(cell: &Cell) -> bool {
    cell.bg != Color::Named(NamedColor::Background)
        || cell
            .flags
            .intersects(Flags::INVERSE | Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
        || (!cell.flags.contains(Flags::HIDDEN) && (cell.c != ' ' || cell.zerowidth().is_some()))
}

#[derive(Clone, Copy, PartialEq)]
struct Style {
    fg: Color,
    bg: Color,
    underline: Option<Color>,
    flags: Flags,
}

impl Style {
    fn read(cell: &Cell) -> Self {
        let flags = cell.flags
            & (Flags::BOLD
                | Flags::DIM
                | Flags::ITALIC
                | Flags::INVERSE
                | Flags::STRIKEOUT
                | Flags::ALL_UNDERLINES);
        Self {
            fg: cell.fg,
            bg: cell.bg,
            underline: cell.underline_color(),
            flags,
        }
    }

    fn write(self, out: &mut String, colors: &Colors) {
        if !self.flags.is_empty() {
            out.push_str("\x1b[0");
            for (flag, code) in [
                (Flags::BOLD, ";1"),
                (Flags::DIM, ";2"),
                (Flags::ITALIC, ";3"),
                (Flags::UNDERLINE, ";4"),
                (Flags::DOUBLE_UNDERLINE, ";4:2"),
                (Flags::UNDERCURL, ";4:3"),
                (Flags::DOTTED_UNDERLINE, ";4:4"),
                (Flags::DASHED_UNDERLINE, ";4:5"),
                (Flags::INVERSE, ";7"),
                (Flags::STRIKEOUT, ";9"),
            ] {
                if self.flags.contains(flag) {
                    out.push_str(code);
                }
            }
            out.push('m');
        } else {
            out.push_str(RESET);
        }
        color(out, colors, 38, self.fg);
        color(out, colors, 48, self.bg);
        if let Some(underline) = self.underline {
            color(out, colors, 58, underline);
        }
    }
}

fn color(out: &mut String, colors: &Colors, code: u8, value: Color) {
    // Preserve palette references unless the shell redefined a slot via OSC.
    let replacement = match value {
        Color::Named(name) => colors[name],
        Color::Indexed(i) => colors[i as usize],
        Color::Spec(_) => None,
    };
    match replacement.map(Color::Spec).unwrap_or(value) {
        Color::Named(n) if (n as usize) < 16 => {
            let n = n as u8;
            if code == 58 {
                let _ = write!(out, "\x1b[58;5;{n}m");
                return;
            }
            let base = if n < 8 { code - 8 } else { code + 52 };
            let _ = write!(out, "\x1b[{}m", base + n % 8);
        }
        Color::Named(_) => (),
        Color::Indexed(index) => {
            let _ = write!(out, "\x1b[{code};5;{index}m");
        }
        Color::Spec(rgb) => {
            let _ = write!(out, "\x1b[{code};2;{};{};{}m", rgb.r, rgb.g, rgb.b);
        }
    }
}

fn encode(cells: &[Cell], colors: &Colors, budget: usize) -> String {
    let default = Style::read(&Cell::default());
    let mut style = (colors[NamedColor::Foreground].is_none()
        && colors[NamedColor::Background].is_none())
    .then_some(default);
    let mut out = String::new();
    for cell in cells {
        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            continue;
        }
        let next = Style::read(cell);
        if style != Some(next) {
            next.write(&mut out, colors);
            style = Some(next);
        }
        if cell.flags.contains(Flags::HIDDEN) || cell.c.is_control() {
            out.push(' ');
            if cell.flags.contains(Flags::WIDE_CHAR) {
                out.push(' ');
            }
        } else {
            out.push(cell.c);
            for &mark in cell.zerowidth().unwrap_or_default() {
                if !mark.is_control() {
                    out.push(mark);
                }
                if out.len() > budget {
                    return out;
                }
            }
        }
        if out.len() > budget {
            return out;
        }
    }
    if style.is_some_and(|s| {
        s != default
            || colors[NamedColor::Foreground].is_some()
            || colors[NamedColor::Background].is_some()
    }) {
        out.push_str(RESET);
    }
    out
}

/// Parse untrusted storage with an allowlist. Never run the original bytes
/// through Display::process or any terminal parser connected to a writer.
/// Rebuild SGR from numeric parameters, not slices of the original stream.
#[derive(Default)]
struct Transcript(String);

impl vte::Perform for Transcript {
    fn print(&mut self, c: char) {
        if !c.is_control() {
            self.0.push(c);
        }
    }

    fn execute(&mut self, byte: u8) {
        if byte == b'\n' {
            self.0.push_str("\r\n");
        }
    }

    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        intermediates: &[u8],
        ignore: bool,
        action: char,
    ) {
        if ignore || !intermediates.is_empty() || action != 'm' {
            return;
        }
        self.0.push_str("\x1b[");
        for (i, param) in params.iter().enumerate() {
            if i > 0 {
                self.0.push(';');
            }
            for (j, value) in param.iter().enumerate() {
                if j > 0 {
                    self.0.push(':');
                }
                let _ = write!(self.0, "{value}");
            }
        }
        self.0.push('m');
    }
}

impl Display {
    pub(super) fn restore_replay(&mut self, history: &str) {
        if history.is_empty() || history.len() > MAX_BYTES || self.scrollback() == 0 {
            return;
        }
        let mut safe = Transcript::default();
        let mut parser: vte::Parser = vte::Parser::new();
        parser.advance(&mut safe, history.as_bytes());
        if safe.0.is_empty() {
            return;
        }
        // Bound the number of retained blank rows even for a file full of
        // newlines and a large configured scrollback. Discard only after VT
        // filtering, so the tail of an OSC cannot become printable text.
        let keep = self.scrollback().min(2_000_000 / self.term.columns());
        let start = safe
            .0
            .rmatch_indices('\n')
            .nth(keep)
            .map_or(0, |(i, _)| i + 1);
        let mut processor: Processor = Processor::new();
        processor.advance(&mut self.term, &safe.0.as_bytes()[start..]);
        self.term.terminal_attribute(Attr::Reset);
        if self.term.grid().cursor.point.column.0 != 0 || self.term.grid().cursor.input_needs_wrap {
            self.term.carriage_return();
            self.term.linefeed();
        }
        for c in HISTORY_LABEL.chars() {
            self.term.input(c);
        }
        // Keep a completely clean first screen for ConPTY's startup repaint.
        let used = self.term.grid().cursor.point.line.0 as usize + 1;
        self.term.scroll_up(used);
        self.term.goto(0, 0);
        self.trim();
        self.revision += 1;
    }
}

#[cfg(test)]
#[path = "replay_tests.rs"]
mod tests;
