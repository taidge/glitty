//! Search the full Alacritty grid, including wrapped lines outside the viewport.
use alacritty_terminal::{
    event::EventListener,
    grid::Dimensions,
    index::{Boundary, Column, Direction, Point, Side},
    selection::{Selection, SelectionType},
    term::{Term, search::RegexSearch},
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SearchResult {
    Found,
    Missing,
    Invalid,
}

#[derive(Debug, Default)]
pub struct Search<'a> {
    pub text: &'a str,
    pub regex: bool,
    pub case_sensitive: bool,
    pub backward: bool,
    pub repeat: bool,
}

impl super::Session {
    pub fn find(&self, query: Search<'_>) -> SearchResult {
        self.invalidate();
        find(&mut self.term.lock(), query)
    }
}

impl Search<'_> {
    pub(super) fn pattern(&self) -> Option<String> {
        if self.text.is_empty() || self.text.len() > 4096 {
            return None;
        }
        let text = if self.regex {
            self.text.to_owned()
        } else {
            regex_syntax::escape(self.text)
        };
        let flags = if self.case_sensitive { "(?-i)" } else { "(?i)" };
        Some(format!("{flags}{text}"))
    }
}

fn find<T: EventListener>(term: &mut Term<T>, query: Search<'_>) -> SearchResult {
    let Some(pattern) = query.pattern() else {
        return SearchResult::Invalid;
    };
    let Ok(mut regex) = RegexSearch::new(&pattern) else {
        return SearchResult::Invalid;
    };
    let range = term
        .selection
        .as_ref()
        .and_then(|s| s.to_range(term))
        .filter(|_| query.repeat);
    let (origin, direction, side) = if query.backward {
        (
            range
                .map(|s| s.start.sub(term, Boundary::None, 1))
                .unwrap_or_else(|| Point::new(term.bottommost_line(), term.last_column())),
            Direction::Left,
            Side::Right,
        )
    } else {
        (
            range
                .map(|s| s.end.add(term, Boundary::None, 1))
                .unwrap_or_else(|| Point::new(term.topmost_line(), Column(0))),
            Direction::Right,
            Side::Left,
        )
    };
    let Some(found) = term.search_next(&mut regex, origin, direction, side, None) else {
        term.selection = None;
        return SearchResult::Missing;
    };
    let mut selection = Selection::new(SelectionType::Simple, *found.start(), Side::Left);
    selection.update(*found.end(), Side::Right);
    term.selection = Some(selection);
    term.scroll_to_point(*found.end());
    term.scroll_to_point(*found.start());
    SearchResult::Found
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{
        event::VoidListener,
        vte::ansi::{Processor, StdSyncHandler},
    };
    fn fixture() -> Term<VoidListener> {
        let mut term = Term::new(
            Default::default(),
            &crate::Geometry::new(12, 3, 8., 18.),
            VoidListener,
        );
        Processor::<StdSyncHandler>::new().advance(
            &mut term,
            "ab.cd\r\n中文\r\nlong-wrapped-match\r\nAB.CD\r\nend".as_bytes(),
        );
        term
    }
    #[test]
    fn searches_history_in_both_directions_and_wraps() {
        let mut t = fixture();
        let mut q = Search {
            text: "ab.cd",
            backward: true,
            ..Default::default()
        };
        assert_eq!(find(&mut t, q), SearchResult::Found);
        assert_eq!(t.selection_to_string().as_deref(), Some("AB.CD"));
        q = Search {
            text: "ab.cd",
            backward: true,
            repeat: true,
            ..Default::default()
        };
        assert_eq!(find(&mut t, q), SearchResult::Found);
        assert_eq!(t.selection_to_string().as_deref(), Some("ab.cd"));
        assert!(t.grid().display_offset() > 0);
        assert_eq!(
            find(
                &mut t,
                Search {
                    text: "ab.cd",
                    repeat: true,
                    backward: true,
                    ..Default::default()
                }
            ),
            SearchResult::Found
        );
        assert_eq!(t.selection_to_string().as_deref(), Some("AB.CD"));
        assert_eq!(
            find(
                &mut t,
                Search {
                    text: "ab.cd",
                    repeat: true,
                    ..Default::default()
                }
            ),
            SearchResult::Found
        );
        assert_eq!(t.selection_to_string().as_deref(), Some("ab.cd"));
    }
    #[test]
    fn searches_wide_wrapped_and_regex_text() {
        let mut t = fixture();
        for needle in ["中文", "wrapped-match"] {
            assert_eq!(
                find(
                    &mut t,
                    Search {
                        text: needle,
                        ..Default::default()
                    }
                ),
                SearchResult::Found
            );
            assert_eq!(t.selection_to_string().as_deref(), Some(needle));
        }
        assert_eq!(
            find(
                &mut t,
                Search {
                    text: "AB[.]CD",
                    regex: true,
                    case_sensitive: true,
                    ..Default::default()
                }
            ),
            SearchResult::Found
        );
        assert_eq!(t.selection_to_string().as_deref(), Some("AB.CD"));
        assert_eq!(
            find(
                &mut t,
                Search {
                    text: "[",
                    regex: true,
                    ..Default::default()
                }
            ),
            SearchResult::Invalid
        );
        assert_eq!(
            find(
                &mut t,
                Search {
                    text: "ab.cd$",
                    ..Default::default()
                }
            ),
            SearchResult::Missing
        );
    }
}
