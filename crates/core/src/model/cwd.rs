//! Directory hints emitted by a shell. They never change the host process cwd.
use std::{path::PathBuf, sync::Arc};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum Directory {
    /// No prompt has reported a directory. Use the launch directory.
    #[default]
    Launch,
    Local(Arc<PathBuf>),
    /// An explicit location that cannot be used for local relative links.
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum PathFlavor {
    Posix,
    Windows,
}

/// Sanitized directory location reported via OSC 7, OSC 633 or OSC 1337,
/// preserved across host platforms and remote SSH authorities.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct ReportedLocation {
    pub host: Option<Arc<str>>,
    pub path: Arc<str>,
    pub flavor: PathFlavor,
}

impl ReportedLocation {
    /// Whether the reported authority omits a host or names this machine.
    pub fn is_local_host(&self) -> bool {
        self.host.as_deref().is_none_or(|host| {
            host.eq_ignore_ascii_case("localhost")
                || local_hostname().is_some_and(|name| host.eq_ignore_ascii_case(name))
        })
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum ReportedDirectory {
    #[default]
    Launch,
    Location(ReportedLocation),
    Unavailable,
}

impl Directory {
    /// Parse an OSC parameter list into a platform-neutral directory report
    /// suitable for SSH, WSL and cross-platform terminal hosts.
    pub fn parse_reported(params: &[&[u8]]) -> Option<ReportedDirectory> {
        parse_pair(params).map(|(_, reported)| reported)
    }
}

const MAX_BYTES: usize = 16 * 1024;

/// Only a directory report supersedes a previous value. An explicit but
/// unusable report must not send later links back to an earlier directory.
#[cfg(test)]
pub(crate) fn parse(params: &[&[u8]]) -> Option<Directory> {
    parse_pair(params).map(|(local, _)| local)
}

pub(crate) fn parse_pair(params: &[&[u8]]) -> Option<(Directory, ReportedDirectory)> {
    match params {
        [b"633", b"P", property, ..] => {
            let raw = property.strip_prefix(b"Cwd=")?;
            let parsed = text(raw).map(unescape);
            let local_dir = parsed
                .clone()
                .and_then(local)
                .unwrap_or(Directory::Unavailable);
            let reported = parsed
                .and_then(|v| reported_raw(&v))
                .map_or(ReportedDirectory::Unavailable, ReportedDirectory::Location);
            Some((local_dir, reported))
        }
        [b"1337", property, ..] => {
            // iTerm's CurrentDir takes a literal path, not OSC 633 escapes.
            property.strip_prefix(b"CurrentDir=")?;
            let parsed = join(&params[1..])
                .and_then(|bytes| text(&bytes)?.strip_prefix("CurrentDir=").map(str::to_owned));
            let local_dir = parsed
                .clone()
                .and_then(local)
                .unwrap_or(Directory::Unavailable);
            let reported = parsed
                .and_then(|v| reported_raw(&v))
                .map_or(ReportedDirectory::Unavailable, ReportedDirectory::Location);
            Some((local_dir, reported))
        }
        [b"7", parts @ ..] => {
            let local_dir = uri_path(parts)
                .and_then(local)
                .unwrap_or(Directory::Unavailable);
            let reported = reported_uri(parts)
                .map_or(ReportedDirectory::Unavailable, ReportedDirectory::Location);
            Some((local_dir, reported))
        }
        _ => None,
    }
}

fn text(raw: &[u8]) -> Option<&str> {
    if raw.len() > MAX_BYTES {
        return None;
    }
    std::str::from_utf8(raw).ok()
}

fn valid_host(host: &str) -> bool {
    host.is_empty()
        || (!host.trim_matches('.').is_empty()
            && !host.contains("..")
            && !host.chars().any(|c| {
                c.is_control()
                    || c.is_whitespace()
                    || matches!(c, '@' | '\\' | '/' | '?' | '#' | '%')
            }))
}

fn reported_raw(value: &str) -> Option<ReportedLocation> {
    let path = value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value);
    if path.is_empty()
        || path.len() > MAX_BYTES
        || path.chars().any(char::is_control)
        || path.starts_with("//")
        || path.starts_with(r"\\")
    {
        return None;
    }
    if path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && path.as_bytes().get(1) == Some(&b':')
        && matches!(path.as_bytes().get(2), Some(b'\\' | b'/'))
        && !path[2..].contains(':')
    {
        return Some(ReportedLocation {
            host: None,
            path: Arc::from(path),
            flavor: PathFlavor::Windows,
        });
    }
    if path.starts_with('/') {
        return Some(ReportedLocation {
            host: None,
            path: Arc::from(path),
            flavor: PathFlavor::Posix,
        });
    }
    None
}

fn decode_uri_path(path: &str) -> Option<String> {
    if path.starts_with("//") || path.contains(['?', '#', '\\']) {
        return None;
    }
    let mut decoded = Vec::with_capacity(path.len());
    let mut bytes = path.as_bytes();
    while let Some((&byte, rest)) = bytes.split_first() {
        if byte == b'%' {
            decoded.push(hex(rest)?);
            bytes = &rest[2..];
        } else {
            decoded.push(byte);
            bytes = rest;
        }
    }
    let decoded = String::from_utf8(decoded).ok()?;
    (!decoded.contains('\\') && !decoded.chars().any(char::is_control)).then_some(decoded)
}

fn reported_uri(parts: &[&[u8]]) -> Option<ReportedLocation> {
    let bytes = join(parts)?;
    let uri = text(&bytes)?;
    let rest = uri.strip_prefix("file://")?;
    let pos = rest.find('/')?;
    let raw_host = &rest[..pos];
    if !valid_host(raw_host) {
        return None;
    }
    let decoded = decode_uri_path(&rest[pos..])?;
    let host = (!raw_host.is_empty()).then(|| Arc::from(raw_host));
    if decoded
        .as_bytes()
        .get(1)
        .is_some_and(u8::is_ascii_alphabetic)
        && decoded.as_bytes().get(2) == Some(&b':')
        && decoded.as_bytes().get(3).is_none_or(|&b| b == b'/')
        && !decoded[3..].contains(':')
    {
        let mut win = decoded[1..].replace('/', "\\");
        if win.len() == 2 {
            win.push('\\');
        }
        return Some(ReportedLocation {
            host,
            path: Arc::from(win),
            flavor: PathFlavor::Windows,
        });
    }
    (decoded.starts_with('/') && !decoded.starts_with("//")).then(|| ReportedLocation {
        host,
        path: Arc::from(decoded),
        flavor: PathFlavor::Posix,
    })
}

fn local(value: String) -> Option<Directory> {
    let path = value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(&value);
    if path.len() > MAX_BYTES
        || path.chars().any(char::is_control)
        || path.starts_with("//")
        || path.starts_with(r"\\")
    {
        return None;
    }
    // A shell may print a device path or network drive syntax. Never
    // probe any directory here: output parsing runs under the grid lock.
    #[cfg(windows)]
    if !path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        || path.as_bytes().get(1) != Some(&b':')
        || path[2..].contains(':')
    {
        return None;
    }
    let path = PathBuf::from(path);
    path.is_absolute().then(|| Directory::Local(Arc::new(path)))
}

fn hex(bytes: &[u8]) -> Option<u8> {
    let pair = bytes.first_chunk::<2>()?;
    if !pair.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()
}

// OSC 633 serializes literal backslashes as \\ and delimiters as \xNN.
fn unescape(mut s: &str) -> String {
    let mut value = String::with_capacity(s.len());
    while let Some((before, rest)) = s.split_once('\\') {
        value.push_str(before);
        if let Some(after) = rest.strip_prefix('\\') {
            value.push('\\');
            s = after;
        } else if let Some(digits) = rest.strip_prefix(['x', 'X'])
            && let Some(byte) = hex(digits.as_bytes())
        {
            value.push(char::from(byte));
            s = &digits[2..];
        } else {
            value.push('\\');
            s = rest;
        }
    }
    value.push_str(s);
    value
}

fn join(parts: &[&[u8]]) -> Option<Vec<u8>> {
    if parts.iter().map(|p| p.len()).sum::<usize>() + parts.len() > MAX_BYTES {
        return None;
    }
    Some(parts.join(&b';'))
}

fn uri_path(parts: &[&[u8]]) -> Option<String> {
    let bytes = join(parts)?;
    let uri = text(&bytes)?;
    let rest = uri.strip_prefix("file://")?;
    let pos = rest.find('/')?;
    let host = &rest[..pos];
    if !host.is_empty()
        && !host.eq_ignore_ascii_case("localhost")
        && !local_hostname().is_some_and(|name| host.eq_ignore_ascii_case(name))
    {
        return None;
    }
    let path = &rest[pos..];
    if path.contains(['?', '#', '\\']) {
        return None;
    }
    let mut decoded = Vec::with_capacity(path.len());
    let mut bytes = path.as_bytes();
    while let Some((&byte, rest)) = bytes.split_first() {
        if byte == b'%' {
            decoded.push(hex(rest)?);
            bytes = &rest[2..];
        } else {
            decoded.push(byte);
            bytes = rest;
        }
    }
    let path = String::from_utf8(decoded).ok()?;
    if path.contains('\\') {
        return None;
    }
    #[cfg(windows)]
    let path = path.strip_prefix('/')?.replace('/', "\\");
    Some(path)
}

fn local_hostname() -> Option<&'static str> {
    static HOST: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    HOST.get_or_init(|| {
        let env = if cfg!(windows) {
            "COMPUTERNAME"
        } else {
            "HOSTNAME"
        };
        std::env::var(env).ok().filter(|s| !s.is_empty())
    })
    .as_deref()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(s: &str) -> Directory {
        Directory::Local(Arc::new(s.into()))
    }

    #[test]
    fn unrelated_sequences_are_not_directory_changes() {
        for params in [
            &[b"633".as_slice(), b"P", b"IsWindows=True"][..],
            &[b"1337", b"SetMark"],
            &[b"633", b"E", b"Cwd=/bogus"],
            &[b"0", b"Cwd=not-a-path"],
        ] {
            assert_eq!(parse(params), None);
        }
    }

    #[test]
    fn local_file_uri_decodes_utf8_once_and_handles_semicolons() {
        let uri = if cfg!(windows) {
            "file://localhost/C:/a%20%25"
        } else {
            "file://localhost/a%20%25"
        };
        let tail = b"%E7%94%B2%2520";
        let expected = if cfg!(windows) {
            r"C:\a %;甲%20"
        } else {
            "/a %;甲%20"
        };
        assert_eq!(parse(&[b"7", uri.as_bytes(), tail]), Some(dir(expected)));
    }

    #[test]
    fn property_escapes_do_not_change_literal_backslashes() {
        let property = if cfg!(windows) {
            r"Cwd=C:\\jobs\\x20\x20build\x3b2"
        } else {
            r"Cwd=/jobs/x20\x20build\x3b2"
        };
        let path = if cfg!(windows) {
            r"C:\jobs\x20 build;2"
        } else {
            "/jobs/x20 build;2"
        };
        assert_eq!(parse(&[b"633", b"P", property.as_bytes()]), Some(dir(path)));
        let quoted = format!("CurrentDir=\"{path}\"");
        let chunks = quoted.split_once(';').unwrap();
        assert_eq!(
            parse(&[b"1337", chunks.0.as_bytes(), chunks.1.as_bytes()]),
            Some(dir(path))
        );
        assert_eq!(unescape(r"\x41\X42\\x43\q"), r"AB\x43\q");
    }

    #[test]
    fn malformed_and_remote_locations_disable_relative_resolution() {
        for params in [
            &[b"633".as_slice(), b"P", b"Cwd="][..],
            &[b"633", b"P", br"Cwd=\\server\\share"],
            &[b"633", b"P", br"Cwd=/unsafe\x00path"],
            &[b"633", b"P", b"Cwd=./relative"],
            &[b"1337", b"CurrentDir=//server/share"],
            &[b"7", b"file://untrusted.invalid/c:/file"],
            &[b"7", b"file:////fileserver/share"],
            &[b"7", b"file:///C:/bad%"],
            &[b"7", b"file:///C:/bad%a!"],
            &[b"7", b"file:///C:/bad%FF"],
            &[b"7", b"file:///C:/bad%00"],
            &[b"7", b"file:///C:/bad?no"],
            &[b"7", b"https://example.invalid/no"],
        ] {
            assert_eq!(parse(params), Some(Directory::Unavailable), "{params:?}");
        }
        let oversize = format!("Cwd=/{}", "X".repeat(MAX_BYTES));
        assert_eq!(
            parse(&[b"633", b"P", oversize.as_bytes()]),
            Some(Directory::Unavailable)
        );
    }
}
