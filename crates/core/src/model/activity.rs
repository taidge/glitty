//! Command and directory transitions between paints. Capture only displayed
//! command cells when C arrives, before the output can evict the prompt.
use crate::{Directory, Terminal, history, marks::Mark};
use alacritty_terminal::{
    Grid,
    grid::Dimensions,
    index::Column,
    term::{TermMode, cell::Cell},
};
use std::{cell::Cell as Flag, collections::VecDeque, path::PathBuf, sync::atomic::Ordering};

#[derive(Debug, Eq, PartialEq)]
pub enum Activity {
    Command(String),
    Directory(PathBuf),
}

#[derive(Default)]
pub(crate) struct Queue {
    events: VecDeque<Activity>,
    announced: Flag<bool>,
    executing: Option<String>,
    prompt: u64,
    reading: bool,
}

impl Queue {
    pub(super) fn reading_prompt(&self) -> Option<u64> {
        self.reading.then_some(self.prompt)
    }

    fn push(&mut self, event: Activity) {
        if self.events.len() >= 128 {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    pub(super) fn notify(&self) -> bool {
        !self.events.is_empty() && !self.announced.replace(true)
    }

    fn take(&mut self) -> Vec<Activity> {
        self.announced.set(false);
        self.events.drain(..).collect()
    }

    pub(super) fn directory(&mut self, dir: &Directory) {
        if let Directory::Local(path) = dir {
            self.push(Activity::Directory(path.as_ref().clone()));
        }
    }

    pub(super) fn reset(&mut self) {
        self.executing = None;
        self.reading = false;
        self.prompt = self.prompt.wrapping_add(1);
    }

    pub(super) fn shell(&mut self, stage: u8, grid: &Grid<Cell>, base: usize, mark: Option<&Mark>) {
        match stage {
            b'B' => {
                self.prompt = self.prompt.wrapping_add(1);
                self.reading = mark.is_some_and(|m| {
                    m.command.is_some() && m.executed.is_none() && m.end.is_none()
                });
            }
            b'C' => {
                // Don't let duplicate C markers recapture changed cells.
                if std::mem::take(&mut self.reading) {
                    self.executing = mark
                        .and_then(|m| history::command_text(grid, base, m))
                        .filter(|s| valid_line(s));
                }
            }
            b'A' | b'D' => {
                self.reading = false;
                if let Some(command) = self.executing.take() {
                    self.push(Activity::Command(command));
                }
            }
            _ => {}
        }
    }
}

fn valid_line(value: &str) -> bool {
    valid_review(value, false)
}

fn valid_review(value: &str, multiline: bool) -> bool {
    value.len() <= COMMAND_BYTES
        && !value.trim().is_empty()
        && value.contains('\n') == multiline
        && valid_command_chars(value)
}

impl Terminal {
    pub fn take_activity(&self) -> Vec<Activity> {
        self.shared.source.0.lock().unwrap().activity.take()
    }

    pub fn prompt_generation(&self) -> u64 {
        self.shared.source.0.lock().unwrap().activity.prompt
    }

    /// Multiline history requires the original empty prompt. Only shells
    /// advertising bracketed paste can accept newlines without submitting.
    pub fn send_recent_multiline(&self, prompt: u64, value: &str, run: bool) -> Result<(), String> {
        self.send_reviewed(prompt, value, run, true)
    }

    /// The editable review is bound to a single prompt. Validate live
    /// Alacritty state and enqueue the paste and optional Return together.
    pub fn send_recent(&self, prompt: u64, value: &str, run: bool) -> Result<(), String> {
        self.send_reviewed(prompt, value, run, false)
    }

    fn send_reviewed(
        &self,
        prompt: u64,
        value: &str,
        run: bool,
        multiline: bool,
    ) -> Result<(), String> {
        if !valid_review(value, multiline) {
            let form = if multiline {
                "multiline"
            } else {
                "single-line"
            };
            return Err(format!(
                "Expected a nonempty {form} command without control characters (8 KiB maximum)"
            ));
        }
        {
            let display = self.shared.source.0.lock().unwrap();
            let grid = display.term.grid();
            let cursor = &grid.cursor;
            let row = display.base() + grid.history_size() + cursor.point.line.0 as usize;
            let col = cursor.point.column.0 + usize::from(cursor.input_needs_wrap);
            let mode = display.term.mode();
            if self.shared.exited.load(Ordering::Acquire)
                || self.shared.closing.load(Ordering::Acquire)
            {
                return Err("Shell has exited".into());
            }
            if mode.contains(TermMode::ALT_SCREEN) || prompt != display.activity.prompt {
                return Err("Terminal changed. Reopen the recent list at a shell prompt.".into());
            }
            let bracketed = mode.contains(TermMode::BRACKETED_PASTE);
            if multiline {
                if !run && !bracketed {
                    return Err("Insert requires bracketed paste for multiple lines. Use Edit Copy instead.".into());
                }
                if !self
                    .live_prompt(&display)
                    .is_some_and(|p| p.text.is_empty() && p.prediction.is_none())
                {
                    return Err("Reopen the command at an empty, visible shell prompt.".into());
                }
            } else if display.activity.prompt != 0 || run {
                let tail = &grid[cursor.point.line];
                if !display.activity.reading
                    || display.idle_prompt() != Some((row, col))
                    || (col..grid.columns()).any(|i| tail[Column(i)].c != ' ')
                {
                    return Err("An empty shell prompt is required. Clear the input or choose Insert with shell integration disabled.".into());
                }
            }
            let mut input = if bracketed {
                format!("\x1b[200~{value}\x1b[201~")
            } else if multiline {
                // Only the explicit Run action may send real Return keys.
                value.replace('\n', "\r")
            } else {
                value.to_owned()
            };
            if run {
                input.push('\r');
            }
            self.enqueue(input.into_bytes())?;
        }
        self.resume_live_view();
        Ok(())
    }
}

pub const COMMAND_BYTES: usize = 8 * 1024;

// Apply the same checks when parsing a record and when sending reviewed text.
// A newline is meaningful only inside a logical command, never in a path.
fn control(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' |
        '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

pub fn valid_command_chars(text: &str) -> bool {
    text.chars().all(|c| c == '\n' || !control(c))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Display;
    use std::sync::mpsc;

    #[test]
    fn capture_at_execution_survives_eviction_and_background_paints() {
        let mut d = Display::new(2, 20, 0, mpsc::sync_channel(4).0);
        for byte in "\x1b]633;B\x07echo 好\r\n\x1b]633;C\x07\r\n\r\n\r\n".as_bytes() {
            d.process(&[*byte]);
        }
        assert!(!d.activity.notify());
        d.process(b"\x1b]633;D;1\x07\x1b]633;D\x07\x1b]633;A\x07");
        assert!(d.activity.notify());
        assert!(!d.activity.notify());
        d.process(b"\x1b]133;B\x07two\x1b]133;C\x07\r\n\x1b]133;A\x07");
        assert_eq!(
            d.activity.take(),
            vec![
                Activity::Command("echo 好".into()),
                Activity::Command("two".into())
            ]
        );
        assert!(!d.activity.notify());
    }

    #[test]
    fn no_raw_osc_hidden_text_multiline_or_alternate_events() {
        let mut d = Display::new(8, 30, 10, mpsc::sync_channel(4).0);
        for input in [
            "\x1b]633;E;ignored\x07",
            "\x1b[8mhidden\x1b[0m",
            "a\r\nb",
            "a\u{202e}b",
        ] {
            d.process(
                format!("\x1b]633;A\x07\x1b]633;B\x07{input}\x1b]633;C\x07\r\n\x1b]633;D\x07")
                    .as_bytes(),
            );
        }
        d.process(b"\x1b[?1049h\x1b]633;B\x07other\x1b]633;C\x07\x1b]633;D\x07\x1b[?1049l");
        assert!(d.activity.take().is_empty());
    }
}
