use alacritty_terminal::term::TermMode;

pub(super) fn paste(text: &str, mode: TermMode) -> String {
    let text = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace(['\x1b', '\x03', '\0'], "");
    if mode.contains(TermMode::BRACKETED_PASTE) {
        format!("\x1b[200~{text}\x1b[201~")
    } else {
        text.replace('\n', "\r")
    }
}

pub(super) fn key(key: &str, ctrl: bool, alt: bool, shift: bool, mode: TermMode) -> Option<String> {
    key_event(key, ctrl, alt, shift, 1, mode)
}

// Event numbers follow Kitty's press (1), repeat (2), release (3) convention.
pub(crate) fn key_event(
    key: &str,
    ctrl: bool,
    alt: bool,
    shift: bool,
    event: u8,
    mode: TermMode,
) -> Option<String> {
    let modifier = 1 + shift as u8 + 2 * alt as u8 + 4 * ctrl as u8;
    let all = mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC);
    let types = mode.contains(TermMode::REPORT_EVENT_TYPES);
    let enhanced = all || mode.contains(TermMode::DISAMBIGUATE_ESC_CODES);
    if event == 3 && !types {
        return None;
    }
    let number = if types && event != 1 {
        format!("{modifier}:{event}")
    } else {
        modifier.to_string()
    };
    let extension = if modifier > 1 || (types && event != 1) {
        format!(";{number}")
    } else {
        String::new()
    };
    if enhanced || types {
        let code = match key {
            "Escape" => 27,
            "Enter" | "Tab" | "Backspace" if !all && event == 3 => return None,
            "Enter" if all || modifier > 1 => 13,
            "Tab" if all || modifier > 1 => 9,
            "Backspace" if all || modifier > 1 => 127,
            "ShiftLeft" if all => 57441,
            "ShiftRight" if all => 57447,
            "ControlLeft" if all => 57442,
            "ControlRight" if all => 57448,
            "AltLeft" if all => 57443,
            "AltRight" if all => 57449,
            "F3" => return Some(format!("\x1b[13{extension}~")),
            _ if key.chars().count() == 1 && (all || ctrl || alt) => {
                let c = key.chars().next()?;
                let mut base = c.to_lowercase().next()?;
                if shift && let Some(i) = "~!@#$%^&*()_+{}|:\"<>?".find(c) {
                    base = "`1234567890-=[]\\;',./".as_bytes()[i] as char;
                }
                let mut code = (base as u32).to_string();
                if shift && base != c && mode.contains(TermMode::REPORT_ALTERNATE_KEYS) {
                    code.push_str(&format!(":{}", c as u32));
                }
                let suffix = if event != 3
                    && !ctrl
                    && !alt
                    && mode.contains(TermMode::REPORT_ASSOCIATED_TEXT)
                {
                    format!(";{number};{}", c as u32)
                } else {
                    extension
                };
                return Some(format!("\x1b[{code}{suffix}u"));
            }
            _ => 0,
        };
        if code != 0 {
            return Some(format!("\x1b[{code}{extension}u"));
        }
    }
    let cursor = match key {
        "ArrowUp" => "A",
        "ArrowDown" => "B",
        "ArrowRight" => "C",
        "ArrowLeft" => "D",
        "Home" => "H",
        "End" => "F",
        "F1" => "P",
        "F2" => "Q",
        "F3" => "R",
        "F4" => "S",
        _ => "",
    };
    if !cursor.is_empty() {
        if enhanced || types {
            return Some(if extension.is_empty() {
                format!("\x1b[{cursor}")
            } else {
                format!("\x1b[1{extension}{cursor}")
            });
        }
        let app = mode.contains(TermMode::APP_CURSOR) || key.starts_with('F');
        return Some(match (modifier, app) {
            (1, true) => format!("\x1bO{cursor}"),
            (1, false) => format!("\x1b[{cursor}"),
            _ => format!("\x1b[1;{modifier}{cursor}"),
        });
    }
    let tilde = match key {
        "Insert" => 2,
        "Delete" => 3,
        "PageUp" => 5,
        "PageDown" => 6,
        "F5" => 15,
        "F6" => 17,
        "F7" => 18,
        "F8" => 19,
        "F9" => 20,
        "F10" => 21,
        "F11" => 23,
        "F12" => 24,
        _ => 0,
    };
    if tilde > 0 {
        if enhanced || types {
            return Some(format!("\x1b[{tilde}{extension}~"));
        }
        return Some(if modifier == 1 {
            format!("\x1b[{tilde}~")
        } else {
            format!("\x1b[{tilde};{modifier}~")
        });
    }
    if event == 3 {
        return None;
    }
    let ch = match key {
        "Enter" => '\r',
        "Backspace" if ctrl => '\x08',
        "Backspace" => '\x7f',
        "Tab" if shift => return Some("\x1b[Z".into()),
        "Tab" => '\t',
        "Escape" => '\x1b',
        _ if key.chars().count() == 1 => {
            let c = key.chars().next()?;
            if ctrl {
                match c.to_ascii_uppercase() {
                    ' ' | '2' => '\0',
                    '@'..='_' => ((c.to_ascii_uppercase() as u8) & 31) as char,
                    '?' => '\x7f',
                    _ => return None,
                }
            } else {
                c
            }
        }
        _ => return None,
    };
    Some(if alt {
        format!("\x1b{ch}")
    } else {
        ch.to_string()
    })
}

// Glitty's public API uses the xterm button numbers. Encoding, bounds,
// negotiated mouse modes and stale-state checks belong to the shared core.
pub(super) fn mouse_event(
    column: usize,
    row: usize,
    code: u8,
    release: bool,
) -> crate::mouse::Event {
    use crate::mouse::{Action, Button, Event, Modifiers};
    let button = match code & 3 {
        0 => Button::Left,
        1 => Button::Middle,
        2 => Button::Right,
        _ => Button::None,
    };
    Event {
        column,
        row,
        button,
        action: if release {
            Action::Up
        } else if code & 32 != 0 {
            Action::Move
        } else {
            Action::Down
        },
        modifiers: Modifiers {
            shift: code & 4 != 0,
            alt: code & 8 != 0,
            control: code & 16 != 0,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn mouse(mode: TermMode, x: usize, y: usize, code: u8, release: bool) -> Vec<u8> {
        let state = crate::mouse::State {
            mode: mode | TermMode::MOUSE_REPORT_CLICK,
            rows: 300,
            cols: 600,
            offset: 0,
            epoch: 0,
        };
        state
            .report(mouse_event(x - 1, y - 1, code, release))
            .unwrap_or_default()
    }
    #[test]
    fn mouse_reports_are_one_based() {
        assert_eq!(mouse(TermMode::SGR_MOUSE, 7, 1, 0, false), b"\x1b[<0;7;1M");
        assert_eq!(mouse(TermMode::SGR_MOUSE, 7, 1, 0, true), b"\x1b[<0;7;1m");
        assert_eq!(mouse(TermMode::default(), 1, 1, 0, false), b"\x1b[M !!");
        assert!(mouse(TermMode::default(), 224, 1, 0, false).is_empty());
    }
    #[test]
    fn keys_follow_modes() {
        let normal = TermMode::default();
        assert_eq!(
            key("ArrowUp", false, false, false, normal).unwrap(),
            "\x1b[A"
        );
        assert_eq!(
            key("ArrowUp", false, false, false, TermMode::APP_CURSOR).unwrap(),
            "\x1bOA"
        );
        assert_eq!(
            key("ArrowLeft", true, false, false, normal).unwrap(),
            "\x1b[1;5D"
        );
        assert_eq!(key("c", true, false, false, normal).unwrap(), "\x03");
        assert_eq!(key("Tab", false, false, true, normal).unwrap(), "\x1b[Z");
    }
    #[test]
    fn kitty_negotiation_and_events() {
        let mut m = crate::client::fixture(16);
        m.process(b"\x1b[>1u");
        let mode = *m.mode();
        assert_eq!(key("c", true, false, false, mode).unwrap(), "\x1b[99;5u");
        assert_eq!(
            key("Escape", false, false, false, mode).unwrap(),
            "\x1b[27u"
        );
        assert_eq!(key("Enter", false, false, false, mode).unwrap(), "\r");
        assert_eq!(key_event("c", true, false, false, 3, mode), None);
        m.process(b"\x1b[>31u");
        let mode = *m.mode();
        assert_eq!(
            key_event("A", false, false, true, 2, mode).unwrap(),
            "\x1b[97:65;2:2;65u"
        );
        assert_eq!(
            key_event("ArrowUp", false, false, false, 3, mode).unwrap(),
            "\x1b[1;1:3A"
        );
        assert_eq!(
            key_event("Tab", false, false, false, 3, mode).unwrap(),
            "\x1b[9;1:3u"
        );
        assert_eq!(
            key_event("F3", false, false, false, 1, mode).unwrap(),
            "\x1b[13~"
        );
        m.process(b"\x1b[<2u");
        assert_eq!(key("c", true, false, false, *m.mode()).unwrap(), "\x03");
    }
    #[test]
    fn bracketed_paste_cannot_end_early() {
        assert_eq!(
            paste("a\r\nb\x1b[201~", TermMode::BRACKETED_PASTE),
            "\x1b[200~a\nb[201~\x1b[201~"
        );
        assert_eq!(paste("a\r\nb", TermMode::default()), "a\rb");
    }
}
