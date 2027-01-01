//! Submit plain text atomically using the live terminal's paste mode.
use crate::{TermMode, Terminal};
use std::sync::atomic::Ordering;

impl Terminal {
    /// Normalize newlines and enqueue text and a final Enter together.
    /// When requested and enabled by the host, bracket the text only.
    pub fn submit_text(&self, text: &str, bracket: bool) -> Result<(), String> {
        let mut data = String::with_capacity(text.len() + 13);
        let mut cr = false;
        for c in text.chars() {
            match c {
                '\n' if cr => {}
                '\n' => data.push('\r'),
                '\x1b' => data.push('␛'),
                _ => data.push(c),
            }
            cr = c == '\r';
        }
        {
            let display = self.shared.source.0.lock().unwrap();
            if self.shared.exited.load(Ordering::Acquire)
                || self.shared.closing.load(Ordering::Acquire)
            {
                return Err("Shell has exited".into());
            }
            if data.is_empty() {
                return Ok(());
            }
            // Keep the current mode stable until the write has been queued.
            // An Enter inside a paste is data. Execution is always outside.
            if bracket && display.term.mode().contains(TermMode::BRACKETED_PASTE) {
                data.insert_str(0, "\x1b[200~");
                data.push_str("\x1b[201~\r");
            } else if !data.ends_with('\r') {
                data.push('\r');
            }
            self.enqueue(data.into_bytes())?;
        }
        self.resume_live_view();
        Ok(())
    }
}

#[cfg(test)]
#[path = "submit_tests.rs"]
mod tests;
