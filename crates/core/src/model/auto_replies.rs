//! Per-terminal literal responses, installed only after host approval.
use serde_json::Value;
use std::time::{Duration, Instant};

const MAX_RULES: usize = 64;
const MAX_FIELD: usize = 4 * 1024;
const MAX_TOTAL: usize = 32 * 1024;
const THROTTLE: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rules(Vec<(String, String)>);

impl Rules {
    /// Replies are literal, including spaces and terminal control characters.
    /// A partial or truncated rule set must never reach the approval dialog.
    pub fn from_setting(value: Option<&Value>) -> Result<Self, String> {
        Self::new(
            value
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .filter_map(|(word, value)| Some((word.as_str(), value.as_str()?))),
        )
    }

    /// Validate the complete collection before installing any response.
    pub fn new<'a>(entries: impl IntoIterator<Item = (&'a str, &'a str)>) -> Result<Self, String> {
        let mut rules = Self::default();
        let mut total = 0;
        for (word, reply) in entries {
            if word.is_empty() || reply.is_empty() {
                continue;
            }
            if rules.0.len() == MAX_RULES {
                return Err("Terminal auto replies support at most 64 rules".into());
            }
            if word.len() > MAX_FIELD || reply.len() > MAX_FIELD {
                return Err(
                    "Each terminal auto reply trigger and response must fit in 4 KiB".into(),
                );
            }
            total += word.len() + reply.len();
            if total > MAX_TOTAL {
                return Err("Terminal auto replies must fit in 32 KiB in total".into());
            }
            rules.0.push((word.to_owned(), reply.to_owned()));
        }
        Ok(rules)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0
            .iter()
            .map(|(word, reply)| (word.as_str(), reply.as_str()))
    }

    /// Preserve the reviewed order and revoke changes as well as removals.
    pub fn retained(&self, current: &Self) -> Self {
        Self(
            self.0
                .iter()
                .filter(|entry| current.0.contains(entry))
                .cloned()
                .collect(),
        )
    }
}

#[derive(Default)]
pub(crate) struct State {
    rules: Rules,
    progress: Vec<Progress>,
    decoder: Decoder,
}

impl State {
    pub(crate) fn rules(&self) -> &Rules {
        &self.rules
    }

    pub(crate) fn replace(&mut self, rules: Rules) {
        if rules == self.rules {
            return;
        }
        self.progress = (0..rules.0.len()).map(|_| Progress::default()).collect();
        self.decoder = Decoder::default();
        self.rules = rules;
    }

    #[cfg(test)]
    fn feed(&mut self, bytes: &[u8], now: Instant) -> Vec<u8> {
        self.matches(bytes, now)
            .into_iter()
            .flat_map(|(_, reply)| reply)
            .collect()
    }

    /// At most one hit per rule per cooldown. Split the parser only at hits,
    /// preserving configured order for triggers ending at the same byte.
    pub(crate) fn matches(&mut self, bytes: &[u8], now: Instant) -> Vec<(usize, Vec<u8>)> {
        let mut hits = Vec::new();
        self.decoder.feed(bytes, |text, end| {
            for (i, (word, _)) in self.rules.iter().enumerate() {
                let p = &mut self.progress[i];
                if p.last
                    .is_some_and(|t| now.saturating_duration_since(t) < THROTTLE)
                {
                    continue;
                }
                if let Some(remaining) = p.advance(word, text) {
                    hits.push((end - remaining, i));
                    p.last = Some(now);
                }
            }
        });
        hits.sort_unstable();
        let mut replies: Vec<(usize, Vec<u8>)> = Vec::new();
        for (end, i) in hits {
            let reply = self.rules.0[i].1.as_bytes();
            if let Some((last, bytes)) = replies.last_mut()
                && *last == end
            {
                bytes.extend_from_slice(reply);
            } else {
                replies.push((end, reply.to_vec()));
            }
        }
        replies
    }
}

#[derive(Default)]
struct Progress {
    /// Byte offset of the next scalar in the trigger, always a boundary.
    next: usize,
    last: Option<Instant>,
}

impl Progress {
    fn advance(&mut self, word: &str, mut text: &str) -> Option<usize> {
        let first = word.chars().next().expect("nonempty trigger");
        while !text.is_empty() {
            if self.next == 0 {
                let Some(pos) = text.find(first) else {
                    break;
                };
                text = &text[pos..];
            }
            let ch = text.chars().next().expect("nonempty input");
            text = &text[ch.len_utf8()..];
            if word[self.next..].starts_with(ch) {
                self.next += ch.len_utf8();
                if self.next == word.len() {
                    self.next = 0;
                    return Some(text.len());
                }
            } else {
                // Match RSCode's reset: consume the mismatching character
                // even if it would also start the next match.
                self.next = 0;
            }
        }
        None
    }
}

/// At most three unfinished bytes can survive a call. Invalid sequences
/// are U+FFFD, with the same grouping as String::from_utf8_lossy.
#[derive(Default)]
struct Decoder {
    prefix: [u8; 4],
    len: usize,
}

impl Decoder {
    fn feed(&mut self, mut data: &[u8], mut emit: impl FnMut(&str, usize)) {
        let len = data.len();
        while self.len != 0 {
            let Some((&byte, rest)) = data.split_first() else {
                return;
            };
            self.prefix[self.len] = byte;
            match std::str::from_utf8(&self.prefix[..=self.len]) {
                Ok(text) => {
                    emit(text, len - rest.len());
                    self.len = 0;
                }
                Err(e) if e.error_len().is_none() => self.len += 1,
                Err(_) => {
                    // The new byte did not extend the saved valid prefix;
                    // reconsider it as part of the ordinary input below.
                    self.len = 0;
                    emit("\u{fffd}", len - data.len());
                    break;
                }
            }
            data = rest;
        }
        let mut offset = len - data.len();
        let mut chunks = data.utf8_chunks().peekable();
        while let Some(chunk) = chunks.next() {
            if !chunk.valid().is_empty() {
                offset += chunk.valid().len();
                emit(chunk.valid(), offset);
            }
            let invalid = chunk.invalid();
            if !invalid.is_empty() {
                if chunks.peek().is_none()
                    && std::str::from_utf8(invalid).is_err_and(|e| e.error_len().is_none())
                {
                    self.prefix[..invalid.len()].copy_from_slice(invalid);
                    self.len = invalid.len();
                } else {
                    offset += invalid.len();
                    emit("\u{fffd}", offset);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rules(value: Value) -> Rules {
        Rules::from_setting(Some(&value)).unwrap()
    }

    fn state(value: Value) -> State {
        let mut state = State::default();
        state.replace(rules(value));
        state
    }

    #[test]
    fn ignore_disabled_entries_but_keep_literal_controls_and_spaces() {
        assert!(Rules::from_setting(None).unwrap().is_empty());
        for value in [Value::Null, json!(true), json!([]), json!("invalid")] {
            assert!(rules(value).is_empty());
        }
        let value = json!({
            "": "ignored", "removed": null, "empty": "", "other": 1,
            " \x1b[0m": " Y\r\0\u{202e}"
        });
        let rules = rules(value.clone());
        assert_eq!(
            rules.iter().collect::<Vec<_>>(),
            [(" \x1b[0m", " Y\r\0\u{202e}")]
        );
        assert_eq!(
            state(value).feed(b" \x1b[0m", Instant::now()),
            " Y\r\0\u{202e}".as_bytes()
        );
    }

    #[test]
    fn reject_over_budget_settings_as_a_whole_without_disclosing_values() {
        let mut map = serde_json::Map::new();
        for n in 0..64 {
            map.insert(n.to_string(), json!("reply"));
        }
        map.insert("disabled".into(), Value::Null);
        assert_eq!(rules(Value::Object(map.clone())).iter().count(), 64);
        map.insert("one more".into(), json!("secret"));
        let error = Rules::from_setting(Some(&Value::Object(map))).unwrap_err();
        assert!(!error.contains("secret"));

        let full = "界".repeat(1365) + "x";
        assert_eq!(full.len(), 4096);
        let mut map = serde_json::Map::new();
        for ch in ["a", "b", "c", "d"] {
            map.insert(ch.repeat(4096), Value::String(full.clone()));
        }
        assert_eq!(rules(Value::Object(map.clone())).iter().count(), 4);
        map.insert("x".into(), json!("y"));
        assert!(Rules::from_setting(Some(&Value::Object(map))).is_err());
        let too_long = full + "!";
        assert!(Rules::from_setting(Some(&json!({"word": too_long}))).is_err());
        assert!(Rules::from_setting(Some(&json!({(too_long): "reply"}))).is_err());
    }

    #[test]
    fn retain_only_exact_reviewed_pairs() {
        let reviewed = rules(json!({"a": "old", "b": "same", "c": "removed"}));
        let current = rules(json!({"d": "new", "a": "changed", "b": "same"}));
        assert_eq!(reviewed.retained(&current), rules(json!({"b": "same"})));
        assert!(reviewed.retained(&Rules::default()).is_empty());
    }

    #[test]
    fn utf8_matches_with_every_scalar_split_and_unchanged_rules() {
        let now = Instant::now();
        let word = "你🌍e\u{301}?";
        let mut responder = state(json!({(word): "好\r"}));
        let mut result = Vec::new();
        for byte in word.bytes() {
            result.extend(responder.feed(&[byte], now));
            responder.replace(responder.rules().clone());
        }
        assert_eq!(result, "好\r".as_bytes());
        assert!(responder.feed(word.as_bytes(), now).is_empty());
    }

    #[test]
    fn decoding_invalid_utf8_preserves_the_following_input_at_every_boundary() {
        let bytes = b"\xf0\x9f\x8c\x8d\xe2\x82Q\xff\x80\xe0\x80\xc3\xa9Z";
        for a in 0..=bytes.len() {
            for b in a..=bytes.len() {
                let mut decoder = Decoder::default();
                let mut result = String::new();
                for chunk in [&bytes[..a], &bytes[a..b], &bytes[b..]] {
                    decoder.feed(chunk, |part, _| result.push_str(part));
                    assert!(decoder.len <= 3);
                }
                assert_eq!(result, String::from_utf8_lossy(bytes), "{a} {b}");
                assert_eq!(decoder.len, 0);
            }
        }
    }

    #[test]
    fn mismatch_consumes_the_character_and_ansi_is_not_stripped() {
        let now = Instant::now();
        let mut replies = state(json!({"aab": "Y"}));
        assert!(replies.feed(b"aa", now).is_empty());
        assert!(replies.feed(b"ab", now).is_empty());
        assert!(replies.feed(b"aa\x1b[0mb", now).is_empty());
        assert_eq!(replies.feed(b"aab", now), b"Y");
    }

    #[test]
    fn deliver_in_stream_order_with_independent_cooldowns() {
        let now = Instant::now();
        let mut replies = state(json!({"aa": "1", "bb": "2", "cc": "3"}));
        assert_eq!(replies.feed(b"bb\xff aa bb", now), b"21");
        let later = now + Duration::from_millis(999);
        assert_eq!(replies.feed(b"aabbcca", later), b"3");
        assert!(replies.feed(b"acc", now + THROTTLE).is_empty());
        assert_eq!(replies.feed(b"ccbbaa", now + THROTTLE), b"21");
        assert_eq!(replies.feed(b"cc", later + THROTTLE), b"3");
    }

    #[test]
    fn rule_changes_reset_throttle_and_discard_partial_input_in_one_session_only() {
        let now = Instant::now();
        let mut a = state(json!({"ab": "old", "你": "ok"}));
        let mut b = state(json!({"ab": "old", "你": "ok"}));
        assert_eq!(a.feed(b"ab\xe4", now), b"old");
        assert!(b.feed(b"a", now).is_empty());
        a.replace(rules(json!({"ab": "new", "你": "ok"})));
        assert!(a.feed(b"\xbd\xa0", now).is_empty());
        assert_eq!(a.feed(b"ab", now), b"new");
        assert_eq!(b.feed(b"b", now), b"old");
        assert!(a.feed(b"a", now + THROTTLE).is_empty());
        a.replace(Rules::default());
        assert!(a.feed(b"ab", now + THROTTLE).is_empty());
        a.replace(rules(json!({"ab": "new"})));
        assert!(a.feed(b"b", now + THROTTLE).is_empty());
    }
}
