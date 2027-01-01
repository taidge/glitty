//! OSC 99 notifications for one PTY.
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use std::collections::HashMap;

const ACTIVE: usize = 32;
const PENDING: usize = 32;
const MESSAGE_BYTES: usize = 64 * 1024;
const METADATA_BYTES: usize = 4096;
const ID_BYTES: usize = 128;
const BUTTONS: usize = 8;
const MAX_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1000;

pub struct Env {
    pub enabled: bool,
    pub window_focused: bool,
    pub terminal_visible: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    Silent,
    Default,
    Urgent,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub key: u64,
    pub id: Option<String>,
    pub message: String,
    pub warning: bool,
    pub priority: Option<Priority>,
    pub buttons: Vec<String>,
    pub auto_close_ms: Option<u64>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Show(Shown),
    Update(Shown),
    Close(u64),
    Focus,
    Write(String),
}
#[derive(Default)]
pub struct Osc99 {
    pending: HashMap<Option<String>, Draft>,
    active: Vec<Active>,
    next_key: u64,
}

#[derive(Default, Clone, Copy)]
struct Actions {
    no_focus: bool,
    report: bool,
    close: bool,
}

struct Active {
    key: u64,
    id: Option<String>,
    actions: Actions,
    buttons: usize,
    timed: bool,
    closing: bool,
}

#[derive(Default)]
enum Occasion {
    #[default]
    Always,
    Unfocused,
    Invisible,
}

#[derive(Default)]
struct Draft {
    // Base64 fragments may split a UTF-8 scalar. Decode UTF-8 only once
    // all fragments of the notification have arrived.
    title: Vec<u8>,
    body: Vec<u8>,
    buttons: Vec<u8>,
    actions: Actions,
    priority: Option<Priority>,
    timeout: Option<u64>,
    occasion: Occasion,
}

impl Osc99 {
    /// One complete sequence, excluding the OSC 99 introducer and terminator.
    pub fn handle(&mut self, data: &str, env: &Env) -> Vec<Effect> {
        if !env.enabled {
            self.pending.clear();
            return Vec::new();
        }
        let (meta, payload) = data.split_once(';').unwrap_or((data, ""));
        if meta.len() > METADATA_BYTES {
            return Vec::new();
        }
        let mut fields = HashMap::new();
        for (key, value) in meta.split(':').filter_map(|s| s.split_once('=')) {
            match key {
                "i" | "d" => {
                    fields.entry(key).or_insert(value);
                }
                "p" | "e" | "a" | "c" | "u" | "w" | "o" => {
                    fields.insert(key, value);
                }
                _ => {}
            }
        }
        let get = |name: &str| fields.get(name).copied();
        let id = get("i")
            .map(|s| s.chars().filter(|&c| id_char(c)).collect::<String>())
            .filter(|s| !s.is_empty());
        if id.as_ref().is_some_and(|id| id.len() > ID_BYTES) {
            return Vec::new();
        }
        let kind = get("p").unwrap_or("");
        match kind {
            "?" => {
                return vec![reply(
                    id.as_deref(),
                    ":p=?:a=report,focus:c=1:o=always,unfocused,invisible:p=title,body,buttons,close,alive,?:u=0,1,2:w=1",
                    "",
                )];
            }
            "alive" => {
                let ids: Vec<_> = self.active.iter().filter_map(|a| a.id.as_deref()).collect();
                return vec![reply(id.as_deref(), ":p=alive", &ids.join(","))];
            }
            "close" => {
                if id.is_none() {
                    return Vec::new();
                }
                self.pending.remove(&id);
                let Some(active) = self.active.iter().find(|a| a.id == id) else {
                    return Vec::new();
                };
                return self.dismissed(active.key);
            }
            "" | "title" | "body" | "buttons" => {}
            _ => return Vec::new(),
        }

        // Remove first so malformed or oversized fragments invalidate the
        // incomplete message instead of showing a truncated notification.
        let mut draft = self.pending.remove(&id).unwrap_or_default();
        if !draft.append(kind, payload, get("e") == Some("1")) {
            return Vec::new();
        }
        draft.configure(&fields);
        if get("d") == Some("0") {
            return self.defer(id, draft);
        }
        let allowed = match draft.occasion {
            Occasion::Always => true,
            Occasion::Unfocused => !env.window_focused,
            Occasion::Invisible => !env.window_focused && !env.terminal_visible,
        };
        if !allowed {
            return Vec::new();
        }
        let Some(message) = draft.message() else {
            return Vec::new();
        };
        // Count the separator inserted between title and body too.
        if message.len() + draft.buttons.len() > MESSAGE_BYTES {
            return Vec::new();
        }
        let Some(buttons) = draft.labels() else {
            return Vec::new();
        };
        if message.is_empty() {
            // Kitty also allows buttons to arrive before a title, even
            // without d=0. They do not create an empty notification.
            return self.defer(id, draft);
        }
        let mut shown = Shown {
            key: 0,
            id: id.clone(),
            message,
            warning: draft.priority == Some(Priority::Urgent),
            priority: draft.priority,
            buttons,
            auto_close_ms: draft.timeout,
        };
        let mut active = Active {
            key: 0,
            id,
            actions: draft.actions,
            buttons: shown.buttons.len(),
            timed: shown.auto_close_ms.is_some(),
            closing: false,
        };
        if active.id.is_some()
            && let Some(old) = self.active.iter_mut().find(|a| a.id == active.id)
        {
            if old.closing {
                return Vec::new();
            }
            shown.key = old.key;
            active.key = old.key;
            *old = active;
            return vec![Effect::Update(shown)];
        }
        if self.active.len() >= ACTIVE {
            return Vec::new();
        }
        let Some(key) = self.next_key.checked_add(1) else {
            return Vec::new();
        };
        self.next_key = key;
        shown.key = key;
        active.key = key;
        self.active.push(active);
        vec![Effect::Show(shown)]
    }

    fn defer(&mut self, id: Option<String>, draft: Draft) -> Vec<Effect> {
        if self.pending.len() < PENDING {
            self.pending.insert(id, draft);
        }
        Vec::new()
    }

    /// The host must acknowledge every Close exactly once with closed().
    pub fn button(&mut self, key: u64, index: usize) -> Vec<Effect> {
        let Some(active) = self.active.iter_mut().find(|a| a.key == key) else {
            return Vec::new();
        };
        if active.closing || !(1..=active.buttons).contains(&index) {
            return Vec::new();
        }
        active.closing = true;
        let mut effects = Vec::new();
        if !active.actions.no_focus {
            effects.push(Effect::Focus);
        }
        if active.actions.report {
            effects.push(reply(active.id.as_deref(), "", &index.to_string()));
        }
        effects.push(Effect::Close(key));
        effects
    }

    pub fn dismissed(&mut self, key: u64) -> Vec<Effect> {
        let Some(active) = self.active.iter_mut().find(|a| a.key == key && !a.closing) else {
            return Vec::new();
        };
        active.closing = true;
        vec![Effect::Close(key)]
    }

    pub fn auto_closed(&mut self, key: u64) -> Vec<Effect> {
        if !self.active.iter().any(|a| a.key == key && a.timed) {
            return Vec::new();
        }
        self.dismissed(key)
    }

    /// A direct close without a preceding action also reports activation.
    pub fn closed(&mut self, key: u64) -> Vec<Effect> {
        let Some(index) = self.active.iter().position(|a| a.key == key) else {
            return Vec::new();
        };
        let active = self.active.remove(index);
        let mut effects = Vec::new();
        if !active.closing && active.actions.report {
            if !active.actions.no_focus {
                effects.push(Effect::Focus);
            }
            effects.push(reply(active.id.as_deref(), "", ""));
        }
        if active.actions.close {
            effects.push(reply(active.id.as_deref(), ":p=close", ""));
        }
        effects
    }
}

impl Draft {
    fn append(&mut self, kind: &str, payload: &str, encoded: bool) -> bool {
        let remaining = MESSAGE_BYTES - self.title.len() - self.body.len() - self.buttons.len();
        let decoded;
        let bytes = if encoded {
            if payload.len() > remaining.div_ceil(3) * 4 {
                return false;
            }
            let engine = if payload.ends_with('=') {
                &STANDARD
            } else {
                &STANDARD_NO_PAD
            };
            let Ok(chunk) = engine.decode(payload) else {
                return false;
            };
            decoded = chunk;
            decoded.as_slice()
        } else {
            payload.as_bytes()
        };
        if bytes.len() > remaining {
            return false;
        }
        let dest = match kind {
            "body" => &mut self.body,
            "buttons" => &mut self.buttons,
            _ => &mut self.title,
        };
        dest.extend_from_slice(bytes);
        true
    }

    fn configure(&mut self, fields: &HashMap<&str, &str>) {
        let get = |name: &str| fields.get(name).copied();
        if let Some(actions) = get("a") {
            self.actions.no_focus = false;
            self.actions.report = false;
            for action in actions.split(',') {
                match action {
                    "focus" => self.actions.no_focus = false,
                    "-focus" => self.actions.no_focus = true,
                    "report" => self.actions.report = true,
                    "-report" => self.actions.report = false,
                    _ => {}
                }
            }
        }
        if let Some(close) = get("c") {
            self.actions.close = close == "1";
        }
        if let Some(urgency) = get("u").and_then(integer) {
            self.priority = match urgency {
                0 => Some(Priority::Silent),
                1 => Some(Priority::Default),
                2 => Some(Priority::Urgent),
                _ => None,
            };
        }
        if let Some(ms) = get("w").and_then(integer) {
            self.timeout = (ms > 0).then_some((ms as u64).min(MAX_TIMEOUT_MS));
        }
        match get("o") {
            Some("always") => self.occasion = Occasion::Always,
            Some("unfocused") => self.occasion = Occasion::Unfocused,
            Some("invisible") => self.occasion = Occasion::Invisible,
            _ => {}
        }
    }

    fn message(&self) -> Option<String> {
        let title = plain(std::str::from_utf8(&self.title).ok()?);
        let body = plain(std::str::from_utf8(&self.body).ok()?);
        Some(match (title.trim().is_empty(), body.trim().is_empty()) {
            (true, true) => String::new(),
            (false, true) => title,
            (true, false) => body,
            (false, false) => format!("{title}: {body}"),
        })
    }

    fn labels(&self) -> Option<Vec<String>> {
        let mut labels = Vec::new();
        if !self.buttons.is_empty() {
            for raw in std::str::from_utf8(&self.buttons).ok()?.split('\u{2028}') {
                if labels.len() == BUTTONS {
                    return None;
                }
                let label = plain(raw);
                if label.trim().is_empty() {
                    return None;
                }
                labels.push(label);
            }
        }
        Some(labels)
    }
}

fn integer(value: &str) -> Option<i64> {
    let value = value.trim_start();
    let sign = usize::from(value.starts_with(['+', '-']));
    let digits = value.as_bytes()[sign..]
        .iter()
        .take_while(|c| c.is_ascii_digit())
        .count();
    value[..sign + digits].parse().ok()
}

fn id_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '.')
}

// No process-provided message or button text can ever become a reply.
fn reply(id: Option<&str>, metadata: &'static str, payload: &str) -> Effect {
    let id = id.unwrap_or("0");
    debug_assert!(id.chars().all(id_char));
    debug_assert!(payload.chars().all(|c| c == ',' || id_char(c)));
    Effect::Write(format!("\x1b]99;i={id}{metadata};{payload}\x1b\\"))
}

/// Display text only. Flatten controls before stripping Markdown links,
/// including nested labels. Erase ranges in-place so deeply nested input
/// does not cause quadratic passes or recursion.
fn plain(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter_map(|c| match c {
            '\r' | '\n' | '\t' | '\u{2028}' | '\u{2029}' => Some(' '),
            '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => None,
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect();
    if !cleaned.contains("](") {
        return cleaned;
    }
    let mut bytes = cleaned.into_bytes();
    let mut opens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'[' => opens.push(i),
            b']' => {
                if let Some(open) = opens.pop()
                    && i > open + 1
                    && bytes.get(i + 1) == Some(&b'(')
                {
                    let Some(len) = bytes[i + 2..].iter().position(|&b| b == b')') else {
                        break;
                    };
                    if len > 0 {
                        bytes[open] = 0;
                        let end = i + 2 + len;
                        bytes[i..=end].fill(0);
                        i = end + 1;
                        continue;
                    }
                }
                opens.clear();
            }
            _ => {}
        }
        i += 1;
    }
    bytes.retain(|&b| b != 0);
    String::from_utf8(bytes).unwrap_or_default()
}

#[cfg(test)]
#[path = "osc99_tests.rs"]
mod tests;
