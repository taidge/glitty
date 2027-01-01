//! Terminal links are resolved against a specific viewport.
use crate::{Frame, Hit};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct View {
    pub top: usize,
    pub base: usize,
    pub revision: u64,
    pub cols: usize,
    pub rows: usize,
    pub alternate: bool,
}
impl From<&Frame> for View {
    fn from(f: &Frame) -> Self {
        Self {
            top: f.top,
            base: f.base,
            revision: f.revision,
            cols: f.cols,
            rows: f.lines.len(),
            alternate: f.alternate,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Web(String),
    File {
        path: PathBuf,
        line: usize,
        column: usize,
    },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub hit: Hit,
    pub target: Target,
}

#[cfg(test)]
#[path = "links_tests.rs"]
mod tests;

use regex::Regex;
use std::{ops::Range, sync::LazyLock};
use url::Url;

const MAX_LINK: usize = 8192;

// Keep the original text for opening. URL parsing is validation only: in
// particular do not repair a missing authority, a backslash or userinfo.
fn valid_url(text: &str) -> bool {
    let Some((scheme, rest)) = text.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        || text.len() > MAX_LINK
        || authority.is_empty()
        || authority.contains('@')
        || text.contains('\\')
        || text.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    for (i, _) in text.match_indices('%') {
        let Some(escape) = text.as_bytes().get(i + 1..i + 3) else {
            return false;
        };
        if !escape.iter().all(u8::is_ascii_hexdigit)
            || escape.eq_ignore_ascii_case(b"00")
            || escape.eq_ignore_ascii_case(b"0a")
            || escape.eq_ignore_ascii_case(b"0d")
        {
            return false;
        }
    }
    Url::parse(text).is_ok_and(|url| {
        url.username().is_empty()
            && url.password().is_none()
            && url
                .host_str()
                .is_some_and(|host| !host.trim_matches('.').is_empty() && !host.contains(".."))
    })
}

fn punctuation(c: char) -> bool {
    matches!(
        c,
        '.' | ',' | ';' | '!' | '?' | ':' | '。' | '，' | '！' | '？' | '；' | '：' | '、' | '…'
    )
}

fn url_text(token: &str) -> &str {
    let mut pairs = [0usize; 3];
    let mut end = token.len();
    for (i, c) in token.char_indices() {
        match c {
            '(' => pairs[0] += 1,
            '[' => pairs[1] += 1,
            '{' => pairs[2] += 1,
            ')' | ']' | '}' => {
                let index = match c {
                    ')' => 0,
                    ']' => 1,
                    _ => 2,
                };
                if pairs[index] == 0 {
                    end = i;
                    break;
                }
                pairs[index] -= 1;
            }
            '"' | '<' | '>' | '|' | '\x60' | '”' | '’' | '»' | '）' | '】' | '》' => {
                end = i;
                break;
            }
            _ => (),
        }
    }
    token[..end].trim_end_matches(|c| punctuation(c) || c == '\'')
}

// Numeric suffixes are one-based and refer to source text, not terminal
// columns. Include quotes and the complete location in the clickable range.
const SUFFIX: &str = r"(?x)(?:
    [:\x23]([0-9]+)(?:[:.]([0-9]+))?(?:-(?:[0-9]+\.)?[0-9]+)?
    | :?\s? \(([0-9]+)(?:[,:]\s?([0-9]+))?\)
    | :?\s? \[([0-9]+)(?:[,:]\s?([0-9]+))?\]
    | (?:,?\s+|:\s*|\s+on\s+)lines?\s+([0-9]+)(?:-[0-9]+)?(?:,?\s+(?:col(?:umn)?|characters?)\s+([0-9]+)(?:-[0-9]+)?)?
    | ,\s?([0-9]+)(?:[:.]([0-9]+))?
)";
static AFTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("^{SUFFIX}")).unwrap());
static INSIDE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("{SUFFIX}$")).unwrap());
static PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?:^|[\s\[\(<\{=,\x60])(?P<path>"[^"]+"|'[^']+'|"#,
        r#"(?:[a-zA-Z]:[\\/])?[^\s:'"<>\[\]\(\),;#|\x60]+)"#,
    ))
    .unwrap()
});
static DRIVE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?:^|[\s\[\(<])(?P<path>[a-zA-Z]:[\\/][^\r\n:'"<>|,()]*? [^\r\n:'"<>|,()]+?)[:(][0-9]"#,
    )
    .unwrap()
});

fn file_link(line: &str, byte: usize, pattern: &Regex) -> Option<(Range<usize>, Target)> {
    for cap in pattern.captures_iter(line) {
        let raw = cap.name("path")?;
        if raw.start() > byte {
            break;
        }
        if byte - raw.start() > MAX_LINK {
            continue;
        }
        let mut path = raw.as_str();
        let quoted = path.starts_with(['\'', '"']);
        let mut end = raw.end();
        let mut suffix = AFTER.captures(&line[end..]);
        if let Some(s) = &suffix {
            end += s.get(0)?.end();
        }
        if quoted {
            path = &path[1..path.len() - 1];
            if suffix.is_none()
                && let Some(s) = INSIDE.captures(path)
            {
                path = &path[..s.get(0)?.start()];
                suffix = Some(s);
            }
        } else if suffix.is_none() {
            path = path.trim_end_matches(punctuation);
            end = raw.start() + path.len();
        }
        if end <= byte {
            continue;
        }
        if end - raw.start() > MAX_LINK
            || path.trim().is_empty()
            || path == "."
            || path == ".."
            || path.starts_with("//")
            || path.starts_with(r"\\")
            || path.chars().any(char::is_control)
        {
            return None;
        }
        let windows =
            matches!(path.as_bytes(),[letter,b':',b'/'|b'\\',..] if letter.is_ascii_alphabetic());
        if path[if windows { 2 } else { 0 }..].contains(':') {
            return None;
        }
        let (row, col) = if let Some(s) = suffix {
            let number = |i| {
                s.get(i).map_or(Some(1), |m| {
                    m.as_str().parse::<u32>().ok().map(|n| n.max(1) as usize)
                })
            };
            let row = (1..s.len()).step_by(2).find(|i| s.get(*i).is_some())?;
            (number(row)?, number(row + 1)?)
        } else {
            (1, 1)
        };
        return Some((
            raw.start()..end,
            Target::File {
                path: path.into(),
                line: row,
                column: col,
            },
        ));
    }
    None
}

pub fn parse(line: &str, byte: usize) -> Option<(Range<usize>, Target)> {
    if byte >= line.len() || !line.is_char_boundary(byte) {
        return None;
    }
    // Check the entire token first so credentials, a malformed URL or an
    // unsafe URI cannot fall through as a filename under the pointer.
    static SCHEME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)(?:^|[\[\(\{<"'\x60=“‘«（【《])([a-z][a-z0-9+.-]*):"#).unwrap()
    });
    let left = line[..byte]
        .char_indices()
        .rev()
        .find_map(|(i, c)| c.is_whitespace().then_some(i + c.len_utf8()))
        .unwrap_or(0);
    let right = byte
        + line[byte..]
            .find(char::is_whitespace)
            .unwrap_or(line.len() - byte);
    let token = &line[left..right];
    if let Some(c) = SCHEME.captures(token) {
        let scheme = c.get(1)?;
        let name = scheme.as_str();
        let rest = &token[scheme.end() + 1..];
        if name.eq_ignore_ascii_case("http") || name.eq_ignore_ascii_case("https") {
            // Do not turn a delimiter in userinfo into a shorter, seemingly
            // safe hostname by trimming it before the credential check.
            if rest
                .strip_prefix("//")?
                .split(['/', '?', '#'])
                .next()?
                .contains('@')
            {
                return None;
            }
            let raw = url_text(&token[scheme.start()..]);
            let start = left + scheme.start();
            let range = start..start + raw.len();
            return (range.contains(&byte) && valid_url(raw))
                .then(|| (range, Target::Web(raw.to_owned())));
        }
        let drive = name.len() == 1 && rest.starts_with(['\\', '/']);
        let location = rest.starts_with(|c: char| c.is_ascii_digit() || c == '(' || c == '[');
        if !drive
            && (!rest.is_empty() && !location
                || matches!(
                    name.to_ascii_lowercase().as_str(),
                    "javascript"
                        | "data"
                        | "vbscript"
                        | "file"
                        | "ftp"
                        | "mailto"
                        | "command"
                        | "vscode"
                ))
        {
            return None;
        }
    }
    if token.contains("://") {
        return None;
    }
    file_link(line, byte, &DRIVE).or_else(|| file_link(line, byte, &PATH))
}
