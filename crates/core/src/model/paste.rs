//! Terminal clipboard decisions. The text to send and the short, display-only
//! preview are kept separate so escaping never changes the accepted paste.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Warning {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PasteCheck {
    Paste(String),
    /// The first few original lines. Render through paste_prompt before display.
    Ask {
        count: usize,
        preview: Vec<String>,
    },
}

const PREVIEW_LINES: usize = 3;
const PREVIEW_UNITS: usize = 30;

fn js_whitespace(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

fn lines(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(text);
    std::iter::from_fn(move || {
        let line = rest.take()?;
        if let Some(index) = line.find(['\r', '\n']) {
            let (head, tail) = line.split_at(index);
            rest = Some(tail.strip_prefix("\r\n").unwrap_or(&tail[1..]));
            Some(head)
        } else {
            Some(line)
        }
    })
}

/// Count CR, LF and CRLF as Enter. A final empty line
/// counts, but Auto removes a single trailing line of whitespace outside
/// bracketed paste so that copying a command need not immediately run it.
pub fn check_paste(text: &str, bracketed: bool, warning: Warning) -> PasteCheck {
    if warning == Warning::Never || (warning == Warning::Auto && bracketed) {
        return PasteCheck::Paste(text.to_owned());
    }
    let mut parts = lines(text);
    let first = parts.next().unwrap();
    let Some(second) = parts.next() else {
        return PasteCheck::Paste(text.to_owned());
    };
    let count = 2 + parts.count();
    if warning == Warning::Auto && count == 2 && second.chars().all(js_whitespace) {
        return PasteCheck::Paste(first.to_owned());
    }
    let preview = lines(text).take(PREVIEW_LINES).map(str::to_owned).collect();
    PasteCheck::Ask { count, preview }
}

/// Remove all Enter delimiters without inserting separator spaces.
pub fn one_line(text: &str) -> String {
    text.replace(['\r', '\n'], "")
}

// Render controls as visible single glyphs. In particular, pasted line
// separators and bidi overrides cannot create or reorder dialog content.
fn visible(c: char) -> char {
    match c {
        '\0'..='\x1f' => char::from_u32(0x2400 + c as u32).unwrap(),
        '\x7f' => '\u{2421}',
        '\u{80}'..='\u{9f}'
        | '\u{ad}'
        | '\u{61c}'
        | '\u{180e}'
        | '\u{200b}'..='\u{200f}'
        | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}'
        | '\u{feff}'
        | '\u{e0000}'..='\u{e007f}' => char::REPLACEMENT_CHARACTER,
        _ => c,
    }
}

/// JavaScript slices each line at 30 UTF-16 units. Decoding the bounded
/// slice replaces a high surrogate at the cut with the visible U+FFFD.
pub fn paste_prompt(count: usize, preview: &[String]) -> String {
    let mut prompt = format!(
        "Are you sure you want to paste {count} lines of text into the terminal?\nPreview:"
    );
    for line in preview.iter().take(PREVIEW_LINES) {
        prompt.push('\n');
        let mut units = line.encode_utf16();
        for decoded in char::decode_utf16(units.by_ref().take(PREVIEW_UNITS)) {
            prompt.push(visible(decoded.unwrap_or(char::REPLACEMENT_CHARACTER)));
        }
        if units.next().is_some() {
            prompt.push('…');
        }
    }
    if count > PREVIEW_LINES {
        prompt.push_str("\n…");
    }
    prompt
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paste(text: &str) -> PasteCheck {
        PasteCheck::Paste(text.to_owned())
    }
    fn ask(count: usize, lines: &[&str]) -> PasteCheck {
        PasteCheck::Ask {
            count,
            preview: lines.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    #[test]
    fn policies_apply_only_to_multiline_clipboards() {
        assert_eq!(Warning::default(), Warning::Auto);
        for warning in [Warning::Auto, Warning::Always, Warning::Never] {
            for bracketed in [false, true] {
                for input in ["", "echo hello"] {
                    assert_eq!(check_paste(input, bracketed, warning), paste(input));
                }
            }
        }
        let input = "one\r\ntwo\n";
        for bracketed in [false, true] {
            assert_eq!(check_paste(input, bracketed, Warning::Never), paste(input));
            assert_eq!(
                check_paste(input, bracketed, Warning::Always),
                ask(3, &["one", "two", ""])
            );
        }
        assert_eq!(check_paste(input, true, Warning::Auto), paste(input));
        assert_eq!(
            check_paste(input, false, Warning::Auto),
            ask(3, &["one", "two", ""])
        );
    }

    #[test]
    fn automatic_trailing_line_uses_ecmascript_whitespace() {
        for trailing in ["", "  \t", "\u{feff}", "\u{a0}\u{2028}"] {
            let input = format!("echo hi\r\n{trailing}");
            assert_eq!(check_paste(&input, false, Warning::Auto), paste("echo hi"));
            assert_eq!(check_paste(&input, true, Warning::Auto), paste(&input));
            assert_eq!(
                check_paste(&input, true, Warning::Always),
                ask(2, &["echo hi", trailing])
            );
        }
        assert_eq!(check_paste("\n", false, Warning::Auto), paste(""));
        assert_eq!(
            check_paste("a\n\u{85}", false, Warning::Auto),
            ask(2, &["a", "\u{85}"])
        );
        assert_eq!(
            check_paste("a\n\n", false, Warning::Auto),
            ask(3, &["a", "", ""])
        );
    }

    #[test]
    fn crlf_and_bare_cr_count_as_enter() {
        assert_eq!(
            check_paste("first\rsecond", false, Warning::Auto),
            ask(2, &["first", "second"])
        );
        assert_eq!(
            check_paste("first\r", true, Warning::Always),
            ask(2, &["first", ""])
        );
        assert_eq!(check_paste("first\r", false, Warning::Auto), paste("first"));
        assert_eq!(
            check_paste("a\r\r\nb\r", false, Warning::Auto),
            ask(4, &["a", "", "b"])
        );
        assert_eq!(
            check_paste("1\r\n2\n3\r\n4\n5", false, Warning::Auto),
            ask(5, &["1", "2", "3"])
        );
        assert_eq!(
            check_paste(&"\n".repeat(50_000), false, Warning::Always),
            ask(50_001, &["", "", ""])
        );
        assert_eq!(one_line("a\r\nb\nc\rd\r\n"), "abcd");
        assert_eq!(one_line("\r\r\n好\n🙂\r"), "好🙂");
    }

    #[test]
    fn prompt_has_line_and_utf16_limits_including_a_split_surrogate() {
        let lines = [
            "😀".repeat(15),
            "😀".repeat(16),
            format!("a{}", "😀".repeat(16)),
            "hidden".into(),
        ];
        assert_eq!(
            paste_prompt(4, &lines),
            format!(
                "Are you sure you want to paste 4 lines of text into the terminal?\nPreview:\n{}\n{}…\na{}�…\n…",
                "😀".repeat(15),
                "😀".repeat(15),
                "😀".repeat(14)
            )
        );
        assert!(
            paste_prompt(2, &["a".repeat(31), "".into()])
                .ends_with(&format!("{}\u{2026}\n", "a".repeat(30)))
        );
    }

    #[test]
    fn clipboard_controls_cannot_rewrite_prompt_or_introduce_extra_rows() {
        let lines = [
            "\x1b[2J\rA\tB\x07\x08\x7f".into(),
            "\n\u{85}\u{2028}\u{2029}\u{202e}\u{2069}\u{feff}".into(),
        ];
        let prompt = paste_prompt(2, &lines);
        assert!(prompt.ends_with("␛[2J␍A␉B␇␈␡\n␊������"));
        assert_eq!(prompt.lines().count(), 4);
        assert!(!prompt.chars().any(|c| c.is_control() && c != '\n'));
    }
}
