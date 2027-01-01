//! OSC 99 carries arbitrary semicolons in one payload. Keep it out of the
//! VT parser's fixed parameter list. Pass the header and terminator through
//! unchanged so the two VT observers still agree on sequence boundaries.
use crate::Terminal;
use std::{borrow::Cow, cell::Cell, sync::atomic::Ordering};

const PREFIX: &[u8] = b"\x1b]99;";
const WIRE: usize = 96 * 1024;
const QUEUED: usize = 256 * 1024;
const COUNT: usize = 128;

#[derive(Default)]
pub(super) struct Stream {
    enabled: bool,
    matched: usize,
    body: Vec<u8>,
    dropping: bool,
    pending_st: bool,
    ready: Vec<String>,
    bytes: usize,
    announced: Cell<bool>,
    lost: bool,
}

impl Stream {
    pub(super) fn configure(&mut self, enabled: bool) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        self.body.clear();
        self.dropping = self.matched != 0;
        self.ready.clear();
        self.bytes = 0;
        self.announced.set(false);
        self.lost = false;
        self.pending_st = false;
    }

    pub(super) fn notify(&self) -> bool {
        (!self.ready.is_empty() || self.lost) && !self.announced.replace(true)
    }

    fn finish(&mut self) {
        if self.enabled && !self.dropping && !self.lost {
            if self.ready.len() >= COUNT || self.bytes + self.body.len() > QUEUED {
                // Never join chunks across a dropped sequence.
                self.lost = true;
                self.ready.clear();
            } else if let Ok(text) = String::from_utf8(std::mem::take(&mut self.body)) {
                self.bytes += text.len();
                self.ready.push(text);
            }
        }
        self.body.clear();
        self.dropping = false;
    }

    pub(super) fn filter<'a>(&mut self, bytes: &'a [u8]) -> Cow<'a, [u8]> {
        // ANSI redraws have many ESC bytes but no OSC introducer. If there
        // is no ']', only a final ESC can start a prefix in the next read.
        // A pending string terminator must still consume its next byte.
        if self.matched == 0 && !self.pending_st {
            if !bytes.contains(&0x1b) {
                return Cow::Borrowed(bytes);
            }
            if !bytes.contains(&b']') {
                self.matched = usize::from(bytes.last() == Some(&0x1b));
                return Cow::Borrowed(bytes);
            }
        }
        let mut out = None;
        let mut start = 0;
        for (i, &byte) in bytes.iter().enumerate() {
            if self.pending_st {
                self.pending_st = false;
                if byte == b'\\' {
                    self.finish()
                } else {
                    self.body.clear();
                    self.dropping = false;
                }
            }
            if self.matched == PREFIX.len() {
                if matches!(byte, 7 | 0x1b | 0x18 | 0x1a) {
                    self.matched = 0;
                    match byte {
                        7 => self.finish(),
                        0x1b => self.pending_st = true,
                        _ => {
                            self.body.clear();
                            self.dropping = false;
                        }
                    }
                } else {
                    // Remove only the OSC payload, including it in neither the
                    // grid nor vte's internal OSC allocation.
                    if start < i || out.is_none() {
                        out.get_or_insert_with(|| Vec::with_capacity(bytes.len()))
                            .extend_from_slice(&bytes[start..i]);
                    }
                    start = i + 1;
                    if self.enabled && !self.dropping && !self.lost {
                        if self.body.len() < WIRE {
                            self.body.push(byte)
                        } else {
                            self.dropping = true;
                            self.body.clear();
                            self.lost = true;
                        }
                    }
                    continue;
                }
            }
            if byte == PREFIX[self.matched] {
                self.matched += 1;
                if self.matched == PREFIX.len() && !self.enabled {
                    self.dropping = true
                }
            } else {
                self.matched = usize::from(byte == 0x1b);
                if self.matched == 0 {
                    self.dropping = false
                }
            }
        }
        if let Some(mut out) = out {
            out.extend_from_slice(&bytes[start..]);
            Cow::Owned(out)
        } else {
            Cow::Borrowed(bytes)
        }
    }

    pub(super) fn drain(&mut self) -> Result<Vec<String>, String> {
        self.bytes = 0;
        self.announced.set(false);
        if std::mem::take(&mut self.lost) {
            self.ready.clear();
            if self.matched == PREFIX.len() || self.pending_st {
                self.dropping = true;
            }
            return Err("Terminal notification limit exceeded".into());
        }
        Ok(std::mem::take(&mut self.ready))
    }
}

impl Terminal {
    pub fn enable_notifications(&self, enabled: bool) {
        if let Ok(mut display) = self.shared.source.0.lock() {
            display.notifications.configure(enabled)
        }
    }

    pub fn take_notifications(&self) -> Result<Vec<String>, String> {
        self.shared
            .source
            .0
            .lock()
            .map_err(|_| "Terminal unavailable")?
            .notifications
            .drain()
    }

    /// Protocol output must not scroll the terminal or trigger completion.
    pub fn notification_reply(&self, reply: &str) -> Result<(), String> {
        if self.shared.exited.load(Ordering::Acquire) || self.shared.closing.load(Ordering::Acquire)
        {
            return Err("Terminal has exited".into());
        }
        if !valid_reply(reply) {
            return Err("Invalid OSC 99 response".into());
        }
        self.enqueue(reply.as_bytes().to_vec())
    }
}

fn valid_reply(reply: &str) -> bool {
    let Some(body) = reply
        .strip_prefix("\x1b]99;i=")
        .and_then(|s| s.strip_suffix("\x1b\\"))
    else {
        return false;
    };
    let Some((meta, data)) = body.split_once(';') else {
        return false;
    };
    let (id, kind) = meta.split_once(':').unwrap_or((meta, ""));
    let valid_id = |s: &str| {
        !s.is_empty()
            && s.len() <= 128
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-+.".contains(&c))
    };
    valid_id(id)
        && match kind {
            "" => data.is_empty() || matches!(data.parse::<usize>(), Ok(1..=8)) && data.len() == 1,
            "p=close" => data.is_empty(),
            "p=alive" => {
                data.is_empty() || (data.split(',').count() <= 32 && data.split(',').all(valid_id))
            }
            "p=?:a=report,focus:c=1:o=always,unfocused,invisible:p=title,body,buttons,close,alive,?:u=0,1,2:w=1" => {
                data.is_empty()
            }
            _ => false,
        }
}

#[cfg(test)]
#[path = "notification_stream_tests.rs"]
mod tests;
