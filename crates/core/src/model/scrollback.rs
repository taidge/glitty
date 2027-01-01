//! Per-PTY retention of terminal rows. Command history has its own lifetime.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scrollback(usize);

impl Default for Scrollback {
    fn default() -> Self {
        Self(1000)
    }
}

impl Scrollback {
    /// Bound allocations and absolute-to-relative row conversions even for a
    /// workspace-provided value. The grid allocates history as output arrives.
    pub const MAX: usize = 100_000;

    pub fn new(lines: usize) -> Self {
        Self(lines.min(Self::MAX))
    }

    pub fn lines(self) -> usize {
        self.0
    }
}

impl Terminal {
    pub fn scrollback(&self) -> Scrollback {
        Scrollback(self.shared.source.0.lock().unwrap().scrollback())
    }

    /// Apply a retention limit synchronously, including to an exited PTY.
    /// Returns whether the caller must refresh cached positions and repaint.
    pub fn set_scrollback(&self, limit: Scrollback) -> bool {
        let mut display = self.shared.source.0.lock().unwrap();
        if !display.set_scrollback(limit.lines()) {
            return false;
        }
        // A settings edit isn't new output. Leave pending PTY notifications,
        // titles, directories and unread indicators for the normal paint path.
        self.shared.replace_frame(&display);
        true
    }
}
