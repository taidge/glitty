use super::*;
use crate::{Buffer, BufferSource, Control, Display};
use std::sync::{Arc, Mutex, mpsc};

fn file(path: &str, line: usize, column: usize) -> Target {
    Target::File {
        path: path.into(),
        line,
        column,
    }
}

fn frozen(rows: u16, cols: u16, text: &str) -> Buffer {
    Buffer::from_ansi(rows, cols, 100, text.as_bytes(), 41, 7)
}

#[test]
fn compiler_locations_keep_quotes_spaces_and_one_based_suffixes() {
    for (sample, target) in [
        ("src/main.rs:42:3", file("src/main.rs", 42, 3)),
        ("../src/模块.rs:8", file("../src/模块.rs", 8, 1)),
        (
            r#""source files/foo.c"(9,7)"#,
            file("source files/foo.c", 9, 7),
        ),
        ("'source files/foo.c':0:0", file("source files/foo.c", 1, 1)),
        (
            r#""source files/foo.c:123:7""#,
            file("source files/foo.c", 123, 7),
        ),
        (r"D:\src\lib.rs:6", file(r"D:\src\lib.rs", 6, 1)),
        (
            r"C:\My Sources\main.cpp(5, 41)",
            file(r"C:\My Sources\main.cpp", 5, 41),
        ),
        ("./src/lib.rs[6:11]", file("./src/lib.rs", 6, 11)),
        ("./notes.md#7", file("./notes.md", 7, 1)),
        (r#""main.py", line 13, column 7"#, file("main.py", 13, 7)),
        ("Makefile", file("Makefile", 1, 1)),
    ] {
        let prefix = "告警 --> ";
        let line = format!("{prefix}{sample}: error");
        let expected = prefix.len()..prefix.len() + sample.len();
        for (offset, _) in sample.char_indices() {
            let actual = parse(&line, prefix.len() + offset)
                .unwrap_or_else(|| panic!("{sample} at {offset}"));
            assert_eq!(actual.0, expected, "{sample} at {offset}");
            assert_eq!(actual.1, target, "{sample} at {offset}");
        }
        assert!(parse(&line, expected.end).is_none(), "{sample}");
    }
    assert!(parse("src/main.rs:999999999999:8", 3).is_none());
    assert!(parse(" src/main.rs:2:3", 0).is_none());
}

#[test]
fn urls_preserve_spelling_and_balance_punctuation() {
    for (line, raw) in [
        (
            "Go (https://example.invalid/demo_(test)).",
            "https://example.invalid/demo_(test)",
        ),
        (
            "[read](HTTP://example.invalid:8080/x?x=42&y=3#demo)",
            "HTTP://example.invalid:8080/x?x=42&y=3#demo",
        ),
        (
            "'https://[::1]:8000/hello%20世界'",
            "https://[::1]:8000/hello%20世界",
        ),
        ("See <http://localhost:8080/>", "http://localhost:8080/"),
        (
            "网址（https://域名.example/文件）。",
            "https://域名.example/文件",
        ),
    ] {
        let start = line.find(raw).unwrap();
        let expected = start..start + raw.len();
        for (i, _) in raw.char_indices() {
            let (range, target) = parse(line, start + i).unwrap_or_else(|| panic!("{raw} at {i}"));
            assert_eq!(range, expected);
            assert_eq!(target, Target::Web(raw.into()));
        }
        assert!(parse(line, expected.end).is_none(), "{line}");
    }
}

#[test]
fn invalid_urls_never_fall_back_to_partial_file_names() {
    for input in [
        "javascript:alert(1)",
        "data:text/plain,src/foo.rs",
        "ftp://host/file",
        "file:///src/main.rs",
        "http://",
        "https:///path",
        "https://user:password@host/path",
        "https://@example.invalid",
        "https://name@example.invalid",
        "https://[::1",
        "https://x:65536",
        "http://example.invalid/%GG",
        "http://example.invalid/%0a",
        "https://host\\other/path",
        r"\\share\outside",
        "//share/outside",
    ] {
        for (i, _) in input.char_indices() {
            assert!(parse(input, i).is_none(), "{input} at byte {i}");
        }
    }
}

#[test]
fn wraps_on_both_sides_of_the_viewport_restore_original_scroll() {
    let text = format!("https://example.invalid/{}", "abc".repeat(20));
    let mut buffer = frozen(2, 10, &format!("{text}\r\nend"));
    let view = View::from(&buffer.frame(44));
    let last = text.len() - 1;
    let expected = Link {
        hit: Hit {
            start: (41, 0),
            end: (41 + last / 10, last % 10 + 1),
        },
        target: Target::Web(text),
    };
    assert_eq!(buffer.link_at(view, (44, 3)), Some(expected.clone()));
    assert_eq!(buffer.top(), view.top);
    assert_eq!(buffer.link_at(view, (45, 9)), Some(expected.clone()));
    assert_eq!(buffer.top(), view.top);
    assert!(buffer.link_at(view, (43, 8)).is_none());
    assert!(buffer.link_at(view, (46, 0)).is_none());
    assert!(buffer.link_at(view, (44, 10)).is_none());
    let last_view = View::from(&buffer.frame(usize::MAX));
    assert_eq!(
        buffer.link_at(last_view, (expected.hit.end.0, last % 10)),
        Some(expected)
    );
    assert_eq!(buffer.top(), last_view.top);
}

#[test]
fn wide_and_combining_cells_share_one_absolute_hit() {
    let mut buffer = frozen(2, 6, "> 界e\u{301}.rs:3:5");
    let view = View::from(&buffer.frame(41));
    let expected = Link {
        hit: Hit {
            start: (41, 2),
            end: (42, 6),
        },
        target: file("界e\u{301}.rs", 3, 5),
    };
    for point in [(41, 2), (41, 3), (41, 4), (42, 0), (42, 5)] {
        assert_eq!(buffer.link_at(view, point), Some(expected.clone()));
    }
    assert!(buffer.link_at(view, (41, 1)).is_none());
    let mut separate = frozen(2, 10, "src/foo.rs\r\nbar.rs:2:3");
    let view = View::from(&separate.frame(41));
    assert_eq!(
        separate.link_at(view, (42, 2)).unwrap().target,
        file("bar.rs", 2, 3)
    );
}

#[test]
fn leading_wide_character_spacer_is_not_an_extra_path_character_or_click_target() {
    let mut buffer = frozen(2, 5, "src/界.rs");
    let view = View::from(&buffer.frame(41));
    let expected = Link {
        hit: Hit {
            start: (41, 0),
            end: (42, 5),
        },
        target: file("src/界.rs", 1, 1),
    };
    for point in [(41, 3), (42, 0), (42, 1), (42, 4)] {
        assert_eq!(buffer.link_at(view, point), Some(expected.clone()));
    }
    assert!(buffer.link_at(view, (41, 4)).is_none());
}

#[test]
fn live_queries_reject_stale_views_without_copying_history() {
    let (tx, _) = mpsc::sync_channel(8);
    let source = BufferSource(Arc::new(Mutex::new(Display::new(2, 10, 10, tx))));
    let view = {
        let mut live = source.0.lock().unwrap();
        live.process(b"start\r\nsrc/price.rs:3:5");
        View::from(&live.frame())
    };
    let point = (view.top, 5);
    let link = source.link_at(view, point).unwrap();
    assert_eq!(link.target, file("src/price.rs", 3, 5));
    assert_eq!(
        link.hit,
        Hit {
            start: (1, 0),
            end: (2, 6)
        }
    );
    for changed in [
        View {
            revision: view.revision + 1,
            ..view
        },
        View {
            top: view.top + 1,
            ..view
        },
        View {
            base: view.base + 1,
            ..view
        },
        View {
            cols: view.cols + 1,
            ..view
        },
        View {
            rows: view.rows + 1,
            ..view
        },
        View {
            alternate: true,
            ..view
        },
    ] {
        assert!(source.link_at(changed, point).is_none());
    }
    let mut frozen = source.capture();
    source.0.lock().unwrap().update(Control::Scroll(1));
    assert!(source.link_at(view, point).is_none());
    source.0.lock().unwrap().update(Control::Scroll(-1));
    assert_eq!(source.link_at(view, point), Some(link.clone()));
    source.0.lock().unwrap().process(b"\r\nnext");
    assert!(source.link_at(view, point).is_none());
    assert_eq!(frozen.link_at(view, point), Some(link));
}
