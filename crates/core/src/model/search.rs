//! Search complete logical lines, including scrollback. Matches use absolute
//! cell coordinates so scrolling the viewport does not change their meaning.
use crate::{Buffer, Hit, Point};
use regex::RegexBuilder;

pub const HIGHLIGHT_LIMIT: usize = 1000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchOptions {
    pub regex: bool,
    pub whole_word: bool,
    pub case_sensitive: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Next,
    Previous,
}

fn whole_word(text: &str, start: usize, end: usize) -> bool {
    // Shell delimiters such as '-' and '/' separate words. Underscores in
    // identifiers and adjoining Unicode characters stay part of a word.
    let separator = |c: char| c.is_whitespace() || (c.is_ascii_punctuation() && c != '_');
    text[..start].chars().next_back().is_none_or(separator)
        && text[end..].chars().next().is_none_or(separator)
}

pub fn find_matches(
    buffer: &mut Buffer,
    query: &str,
    options: SearchOptions,
) -> Result<Vec<Hit>, String> {
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let literal;
    let pattern = if options.regex {
        query
    } else {
        literal = regex::escape(query);
        &literal
    };
    let regex = RegexBuilder::new(pattern)
        .case_insensitive(!options.case_sensitive)
        .build()
        .map_err(|error| {
            let message = error.to_string();
            let reason = message
                .lines()
                .last()
                .unwrap_or("Invalid search expression");
            reason.strip_prefix("error: ").unwrap_or(reason).to_owned()
        })?;
    let mut hits = Vec::new();
    buffer.for_each_line(|text, cells| {
        for found in regex.find_iter(text) {
            if found.is_empty()
                || (options.whole_word && !whole_word(text, found.start(), found.end()))
            {
                continue;
            }
            // Both byte endpoints can belong to the same multi-byte glyph.
            // Cell extents include the continuation column of a wide glyph.
            let hit = Hit {
                start: cells.hit(found.start()).start,
                end: cells.hit(found.end() - 1).end,
            };
            // A base character and combining marks can be separate regex
            // matches painted on the same cell. Navigate to it only once.
            if hits.last() != Some(&hit) {
                hits.push(hit);
                if hits.len() == HIGHLIGHT_LIMIT {
                    return false;
                }
            }
        }
        true
    });
    Ok(hits)
}

/// Step cyclically from a selected result. After a query change, keep a
/// match starting exactly at the selection, otherwise skip a partial hit.
pub fn next_index(
    matches: &[Hit],
    current: Option<usize>,
    from: Point,
    direction: Direction,
) -> Option<usize> {
    let last = matches.len().checked_sub(1)?;
    if let Some(current) = current {
        let index = current.min(last);
        return Some(match direction {
            Direction::Next if index == last => 0,
            Direction::Next => index + 1,
            Direction::Previous if index == 0 => last,
            Direction::Previous => index - 1,
        });
    }
    let index = matches.partition_point(|hit| hit.start < from);
    match direction {
        Direction::Next => Some(if index > last { 0 } else { index }),
        Direction::Previous if matches.get(index).is_some_and(|hit| hit.start == from) => {
            Some(index)
        }
        Direction::Previous => Some(
            matches
                .partition_point(|hit| hit.end <= from)
                .checked_sub(1)
                .unwrap_or(last),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(cols: u16, text: &str) -> Buffer {
        Buffer::from_ansi(2, cols, 100, text.as_bytes(), 30, 1)
    }

    fn hit(start: Point, end: Point) -> Hit {
        Hit { start, end }
    }

    #[test]
    fn literal_case_and_word_delimiters() {
        let mut b = buffer(50, "PATH/path-x path_var 路path path2");
        let options = SearchOptions {
            whole_word: true,
            ..Default::default()
        };
        assert_eq!(
            find_matches(&mut b, "path", options).unwrap(),
            [hit((30, 0), (30, 4)), hit((30, 5), (30, 9))]
        );
        assert_eq!(
            find_matches(
                &mut b,
                "path",
                SearchOptions {
                    case_sensitive: true,
                    ..options
                }
            )
            .unwrap(),
            [hit((30, 5), (30, 9))]
        );
        assert_eq!(
            find_matches(&mut b, "path", Default::default())
                .unwrap()
                .len(),
            5
        );
        assert!(find_matches(&mut b, "", options).unwrap().is_empty());
    }

    #[test]
    fn invalid_patterns_differ_from_empty_matches_and_literal_specials() {
        let mut b = buffer(20, "a[12] 90");
        let regex = SearchOptions {
            regex: true,
            ..Default::default()
        };
        assert_eq!(
            find_matches(&mut b, "[", Default::default()).unwrap(),
            [hit((30, 1), (30, 2))]
        );
        let error = find_matches(&mut b, "[", regex).unwrap_err();
        assert!(!error.is_empty() && !error.contains('\n'));
        assert!(find_matches(&mut b, "x*", regex).unwrap().is_empty());
        assert!(find_matches(&mut b, "none", regex).unwrap().is_empty());
        assert_eq!(
            find_matches(&mut b, r"\d+", regex).unwrap(),
            [hit((30, 2), (30, 4)), hit((30, 6), (30, 8))]
        );
    }

    #[test]
    fn hard_breaks_separate_soft_wraps_across_scrollback_boundary() {
        let mut b = buffer(6, "rare\r\nabcdef123456XYZ\r\nrare");
        assert_eq!(
            find_matches(&mut b, "rare", Default::default()).unwrap(),
            [hit((30, 0), (30, 4)), hit((34, 0), (34, 4))]
        );
        assert_eq!(
            find_matches(&mut b, "f123456x", Default::default()).unwrap(),
            [hit((31, 5), (33, 1))]
        );
        assert!(
            find_matches(&mut b, "zrare", Default::default())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn long_logical_line_retains_regex_context_across_history_pages() {
        // The marker crosses a row boundary after more than 256 KiB of
        // unbroken output. Neither side of that boundary is a line anchor.
        let mut text = vec![b'x'; 437 * 600 - 1];
        text.extend_from_slice(b"Abz");
        let mut b = Buffer::from_ansi(3, 600, 450, &text, 0, 2);
        let regex = SearchOptions {
            regex: true,
            ..Default::default()
        };
        assert_eq!(
            find_matches(&mut b, "A[b]z$", regex).unwrap(),
            [hit((436, 599), (437, 2))]
        );
        assert!(find_matches(&mut b, "^bz", regex).unwrap().is_empty());
    }

    #[test]
    fn wide_glyph_and_combining_marks_map_to_visible_cells() {
        let mut wrapped = buffer(5, "abc日x");
        assert_eq!(
            find_matches(&mut wrapped, "c日x", Default::default()).unwrap(),
            [hit((30, 2), (31, 1))]
        );
        // Alacritty reserves the last column when the next wide character
        // cannot fit. That cell contributes neither a space nor a line break.
        let mut padded = buffer(5, "abcd日x");
        assert_eq!(
            find_matches(&mut padded, "d日x", Default::default()).unwrap(),
            [hit((30, 3), (31, 3))]
        );
        let mut hard = buffer(5, "abcd\r\n日x");
        assert!(
            find_matches(&mut hard, "d日x", Default::default())
                .unwrap()
                .is_empty()
        );
        let mut b = buffer(8, "a界e\u{301}b");
        assert_eq!(
            find_matches(&mut b, "界", Default::default()).unwrap(),
            [hit((30, 1), (30, 3))]
        );
        assert_eq!(
            find_matches(&mut b, "\u{301}", Default::default()).unwrap(),
            [hit((30, 3), (30, 4))]
        );
        let hits = find_matches(
            &mut b,
            ".",
            SearchOptions {
                regex: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            hits,
            [
                hit((30, 0), (30, 1)),
                hit((30, 1), (30, 3)),
                hit((30, 3), (30, 4)),
                hit((30, 4), (30, 5))
            ]
        );
    }

    #[test]
    fn navigation_uses_exclusive_end_skips_partial_matches_and_wraps() {
        use Direction::{Next, Previous};
        let hits = [
            hit((30, 2), (30, 4)),
            hit((30, 5), (31, 2)),
            hit((31, 3), (31, 6)),
        ];
        assert_eq!(next_index(&[], None, (0, 0), Next), None);
        assert_eq!(next_index(&hits, None, (30, 5), Previous), Some(1));
        assert_eq!(next_index(&hits, None, (31, 1), Previous), Some(0));
        assert_eq!(next_index(&hits, None, (31, 2), Previous), Some(1));
        assert_eq!(next_index(&hits, None, (31, 1), Next), Some(2));
        assert_eq!(next_index(&hits, None, (99, 0), Next), Some(0));
        assert_eq!(next_index(&hits, None, (0, 0), Previous), Some(2));
        assert_eq!(next_index(&hits, Some(0), (0, 0), Previous), Some(2));
        assert_eq!(next_index(&hits, Some(2), (0, 0), Next), Some(0));
        assert_eq!(
            next_index(&hits, Some(usize::MAX), (0, 0), Previous),
            Some(1)
        );
    }

    #[test]
    fn caps_results_and_leaves_the_history_available_for_another_query() {
        let mut b = buffer(32, &format!("{}end", "x".repeat(HIGHLIGHT_LIMIT + 10)));
        let hits = find_matches(&mut b, "x", Default::default()).unwrap();
        assert_eq!(hits.len(), HIGHLIGHT_LIMIT);
        assert_eq!(hits[0], hit((30, 0), (30, 1)));
        assert_eq!(
            find_matches(&mut b, "end", Default::default()).unwrap(),
            [hit((61, 18), (61, 21))]
        );
    }
}
