//! Per-session command suggestions. The host controls the lifetime and when to
//! record a submitted line. No key log, shell history file or network lookups.
use crate::{Display, TermMode, completion};
use alacritty_terminal::grid::Dimensions;
use regex::Regex;
use std::{collections::VecDeque, sync::LazyLock};
use unicode_segmentation::UnicodeSegmentation;

const MAX_COMMAND: usize = 1024;
const CAPACITY: usize = 128;
const COMMANDS: &[&str] = &[
    "git",
    "cargo",
    "docker",
    "kubectl",
    "python",
    "node",
    "npm",
    "pnpm",
    "yarn",
    "rustup",
    "curl",
    "grep",
    "find",
    "mkdir",
    "echo",
    "printf",
    "clear",
    "history",
    "less",
    "head",
    "tail",
    "systemctl",
    "journalctl",
    "uname",
    "whoami",
    "hostname",
    "which",
    "where",
    "ssh",
    "scp",
    "rsync",
    "ping",
    "traceroute",
    "netstat",
    "ipconfig",
    "Get-ChildItem",
    "Get-Content",
    "Get-Location",
    "Get-Process",
    "Get-Service",
    "Set-Location",
    "Write-Host",
];

/// Reject common secret-bearing lines, hidden-history conventions and data
/// that could insert terminal controls. This is a heuristic, not a guarantee
/// that arbitrary shell arguments are public. Hosts can disable recording.
fn eligible(line: &str) -> bool {
    static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?ix) password|passwd|passphrase|token|secret|authorization|credential|bearer|cookie|private[-_]?key|api[-_]?key|access[-_]?key|client[-_]?key|--auth|--user|--header|(?:^|\s)-(?:p|u|H)\S*|(?:^|\s)(?:login|passwd|export|setx?|env|read|sshpass|sudo|su|runas)(?:\s|$)|://[^/\s]*@|[a-z0-9+/_.-]{32,}|(?:gh[pousr]_|sk-|AKIA|xox[baprs]-)[a-z0-9_-]{8,}"
    ).expect("private command filter")
    });
    !line.is_empty() && line.len() <= MAX_COMMAND && !line.starts_with(char::is_whitespace)
        && !line.contains(['=', ';', '|', '&', '<', '>', '\u{60}'])
        && !line.contains("$(")
        && !line.chars().any(|c| c.is_control() || matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}'))
        && !PRIVATE.is_match(line)
}

/// A bounded most-recent-first list. Use a different instance for each shell.
/// Intentionally not Debug or serializable, to keep entries out of logs.
#[derive(Clone, Default)]
pub struct History {
    recent: VecDeque<String>,
}

impl History {
    pub fn clear(&mut self) {
        self.recent.clear();
    }

    /// Accept one reviewed or visibly echoed command, not a stream of input.
    pub fn remember(&mut self, command: &str) -> bool {
        let command = command.trim_end_matches(' ');
        if !eligible(command) {
            return false;
        }
        self.recent.retain(|s| s != command);
        self.recent.push_front(command.to_owned());
        self.recent.truncate(CAPACITY);
        true
    }

    /// Return the untyped portion, never a newline or a replacement edit.
    pub fn suffix(&self, prefix: &str) -> Option<&str> {
        if prefix.chars().nth(1).is_none() || !eligible(prefix) {
            return None;
        }
        self.recent
            .iter()
            .map(String::as_str)
            .chain(COMMANDS.iter().copied())
            .find_map(|line| {
                let suffix = line.strip_prefix(prefix)?;
                (!suffix.trim().is_empty()
                    && line
                        .grapheme_indices(true)
                        .any(|(at, _)| at == prefix.len()))
                .then_some(suffix)
            })
    }

    pub(crate) fn remember_prompt(&mut self, display: &Display) -> bool {
        prompt(display).is_some_and(|p| self.remember(&p.text))
    }

    pub(crate) fn suggest(&self, display: &Display) -> Option<Suggestion> {
        if display.completion_sent == Some(display.revision) {
            return None;
        }
        let p = prompt(display)?;
        if p.prediction.is_some() {
            return None;
        }
        let suffix = self.suffix(&p.text)?.to_owned();
        Some(Suggestion {
            revision: p.revision,
            row: p.row,
            col: p.col,
            suffix,
        })
    }
}

/// The precise proposal shown in a pane, not a command to run.
#[derive(Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub(crate) revision: u64,
    pub(crate) row: usize,
    pub(crate) col: usize,
    pub(crate) suffix: String,
}

fn prompt(display: &Display) -> Option<completion::Prompt> {
    let term = &display.term;
    if term
        .mode()
        .intersects(TermMode::MOUSE_MODE | TermMode::REPORT_ALL_KEYS_AS_ESC)
        || term.selection.is_some()
        || term.grid().cursor.input_needs_wrap
    {
        return None;
    }
    let p = if display.marks.latest().is_some() {
        // Never fall back to guessing during a marked command's execution.
        completion::prompt_at(display)?
    } else {
        // Unintegrated shells: only a single visible line at a conservative
        // prompt. Never scrape arbitrary output, scrollback or incoming keys.
        let grid = term.grid();
        let row = display.base()
            + grid.history_size()
            + usize::try_from(grid.cursor.point.line.0).ok()?;
        if row > display.base()
            && crate::buffer::wrapped(crate::buffer::row_at(grid, display.base(), row - 1))
        {
            return None;
        }
        let mut p = completion::read_at(display, 0, (row, 0))?;
        let start = unmarked_start(&p.text)?;
        p.cursor = p.cursor.checked_sub(start)?;
        p.text.drain(..start);
        p
    };
    if p.cursor != p.text.len() {
        return None;
    }
    Some(p)
}

fn unmarked_start(line: &str) -> Option<usize> {
    static PROMPT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"^(?:(?:[[:alnum:]_.-]+@[[:alnum:]_.-]+(?::[^\r\n$#%]*)?|\[[^\]\r\n]+@[^\]\r\n]+\]|[~/][^\r\n$#%]*)?[$#%] |[a-zA-Z]:[\\/][^>]*>|PS (?:[a-zA-Z]:[\\/]|/)[^>]*> )"
    ).expect("basic shell prompts")
    });
    PROMPT.find(line).map(|m| m.end())
}

impl crate::Session {
    /// Remember visible command text when the user explicitly submits a prompt.
    pub fn remember_command(&self, history: &mut History) -> bool {
        !self.exited() && history.remember_prompt(&self.terminal.shared.source.0.lock().unwrap())
    }

    /// Capture the prompt before Enter, then record it only on queue admission.
    pub fn try_submit_command(&self, history: &mut History) -> Result<(), String> {
        let candidate = prompt(&self.terminal.shared.source.0.lock().unwrap());
        self.try_key_event("Enter", false, false, false, 1)?;
        if let Some(p) = candidate {
            history.remember(&p.text);
        }
        Ok(())
    }

    /// Paint a temporary hint in the same frame as the cursor, keeping it out
    /// of the terminal, clipboard, searches, and accessible screen snapshot.
    #[cfg(feature = "glory-view")]
    pub fn suggested_frame(
        &self,
        history: &History,
    ) -> Option<(std::sync::Arc<Vec<crate::Run>>, Suggestion)> {
        if self.exited() {
            return None;
        }
        let display = self.terminal.shared.source.0.lock().ok()?;
        let hint = history.suggest(&display)?;
        let runs = self.paint_suggestion(&display, &hint)?;
        Some((std::sync::Arc::new(runs), hint))
    }

    /// Queue just the suffix, never Enter. On a stale, declined or repeated
    /// proposal leave the original key to its normal terminal handler.
    pub fn accept_suggestion(&self, history: &History, shown: &Suggestion) -> bool {
        self.try_accept_suggestion(history, shown).unwrap_or(false)
    }
    pub fn try_accept_suggestion(
        &self,
        history: &History,
        shown: &Suggestion,
    ) -> Result<bool, String> {
        let mut display = self.terminal.shared.source.0.lock().unwrap();
        if history.suggest(&display).as_ref() != Some(shown) {
            return Ok(false);
        }
        self.terminal.enqueue(shown.suffix.as_bytes().to_owned())?;
        display.completion_sent = Some(display.revision);
        Ok(true)
    }
}

#[cfg(test)]
#[path = "suggestions_tests.rs"]
mod tests;
