//! Terminal titles are display-only labels, never commands or file names.

/// Keep both process-provided titles and user aliases on one bounded line.
/// A blank sequence restores the launch title. The caller decides whether
/// to accept a blank user edit.
pub fn clean_title(raw: &str) -> Option<String> {
    let mut title: String = raw
        .chars()
        .filter(|&c| {
            !c.is_control()
                && !matches!(
                    c,
                    '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
                    | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
                    | '\u{e0000}'..='\u{e007f}'
                )
        })
        .skip_while(|c| c.is_whitespace())
        .take(128)
        .collect();
    title.truncate(title.trim_end().len());
    (!title.is_empty()).then_some(title)
}

/// One outstanding notification covers subsequent changes until the
/// workbench reads the latest title or directory, even if no frame is read.
#[derive(Default)]
pub(super) struct Published<T> {
    latest: T,
    pending: bool,
}

impl<T: Clone + PartialEq> Published<T> {
    pub(super) fn publish(&mut self, value: &T) -> bool {
        if self.latest == *value {
            return false;
        }
        self.latest.clone_from(value);
        !std::mem::replace(&mut self.pending, true)
    }

    pub(super) fn read(&mut self) -> T {
        self.pending = false;
        self.latest.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Display;
    use std::sync::mpsc;

    fn display() -> Display {
        let (tx, _) = mpsc::sync_channel(2);
        Display::new(3, 60, 20, tx)
    }

    #[test]
    fn fragmented_osc_titles_handle_bel_st_and_unicode() {
        let mut d = display();
        for &byte in "\x1b]0;  Build;模块  ".as_bytes() {
            d.process(&[byte]);
            assert!(d.title.is_none());
        }
        d.process(b"\x07");
        assert_eq!(d.title.as_deref(), Some("Build;模块"));
        d.process(b"\x1b]2;next");
        assert_eq!(d.title.as_deref(), Some("Build;模块"));
        d.process(b"\x1b\\output\x1b]1;icon only\x07");
        assert_eq!(d.title.as_deref(), Some("next"));
        assert_eq!(d.frame().lines[0][0].text, "output");
        d.process(b"\x1b]2;\x07");
        assert_eq!(d.title, None);
    }

    #[test]
    fn title_stack_and_resets_preserve_parser_order() {
        let mut d = display();
        d.process(b"\x1b[22;0t\x1b]2;build\x07\x1b[22;0t\x1b]0;subtask\x07");
        assert_eq!(d.title.as_deref(), Some("subtask"));
        d.process(b"\x1b[23;0t\x1b[3J");
        assert_eq!(d.title.as_deref(), Some("build"));
        d.process(b"\x1b[23;0t");
        assert!(d.title.is_none());
        d.process(b"\x1b]2;old\x07\x1bc");
        assert!(d.title.is_none());
        d.process(b"\x1b]2;old\x07\x1bc\x1b]2;new\x07");
        assert_eq!(d.title.as_deref(), Some("new"));
    }

    #[test]
    fn control_formatting_and_oversized_titles_are_bounded() {
        let mut d = display();
        d.process("\x1b]2;  work\u{202e}space\u{2028} 好  \x07".as_bytes());
        assert_eq!(d.title.as_deref(), Some("workspace 好"));
        d.process(format!("\x1b]0;{}\x07", "界".repeat(160)).as_bytes());
        assert_eq!(d.title, Some("界".repeat(128)));
        assert!(clean_title(" \t\n\u{feff}\u{2067}\x7f\u{85} ").is_none());
        assert_eq!(clean_title(" \x1ba\rb\n c\t "), Some("ab c".into()));
    }

    #[test]
    fn pending_background_titles_coalesce_and_reset_independently() {
        let mut first = Published::<Option<String>>::default();
        let mut other = Published::<Option<String>>::default();
        assert!(!first.publish(&None));
        assert!(first.publish(&Some("initial".into())));
        assert!(!first.publish(&Some("latest".into())));
        assert_eq!(other.read(), None);
        assert_eq!(first.read().as_deref(), Some("latest"));
        assert!(!first.publish(&Some("latest".into())));
        assert!(first.publish(&None));
        assert_eq!(first.read(), None);
    }
}
