use super::*;
use crate::{Control, mouse_tests::Harness, size};

const START: &str = "\x1b]633;A\x07$ \x1b]633;B\x07";

fn input(text: &str) -> Harness {
    let h = Harness::new(8);
    h.feed(START.as_bytes());
    h.feed(text.as_bytes());
    h
}

fn item(label: &str, replace: Range<usize>) -> Item {
    Item {
        label: label.to_owned(),
        insert: label.to_owned(),
        detail: "test".to_owned(),
        kind: Kind::Command,
        replace,
    }
}

#[test]
fn only_the_live_visible_editable_shell_prompt_is_eligible() {
    let h = Harness::new(4);
    let term = &h.term;
    assert!(term.completion_prompt().is_none());
    h.feed(b"no shell integration\r\n\r\n\r\n\r\n\r\n\r\n");
    assert!(term.completion_prompt().is_none());
    h.feed(START.as_bytes());
    let empty = term.completion_prompt().unwrap();
    assert_eq!(empty.text, "");
    assert_eq!(empty.generation, term.prompt_generation());
    assert_eq!((empty.cursor, empty.row, empty.col), (0, 5, 2));
    term.shared
        .source
        .0
        .lock()
        .unwrap()
        .update(Control::Scroll(1));
    assert!(term.completion_prompt().is_none());
    term.shared
        .source
        .0
        .lock()
        .unwrap()
        .update(Control::Scroll(-1));
    h.feed(b"echo x\x1b[?1049h");
    assert!(term.completion_prompt().is_none());
    h.feed(b"\x1b[?1049l");
    assert_eq!(term.completion_prompt().unwrap().text, "echo x");
    h.feed(b"\x1b]633;C\x07");
    assert!(term.completion_prompt().is_none());
    h.feed(b"\x1b]633;D;0\x07\r\n");
    h.feed(START.as_bytes());
    assert_ne!(
        term.completion_prompt().unwrap().generation,
        empty.generation
    );
    term.shared.exited.store(true, Ordering::Release);
    assert!(term.completion_prompt().is_none());
}

#[test]
fn cell_offsets_and_utf8_boundaries_are_independent_across_soft_wraps() {
    let h = Harness::new(4);
    h.term
        .shared
        .source
        .0
        .lock()
        .unwrap()
        .update(Control::Resize(size(5, 8)));
    h.feed(START.as_bytes());
    h.feed(b"abcde");
    h.feed("界e\u{301} next".as_bytes());
    // The wide character would straddle the edge of row 0, leaving a
    // leading spacer there. Row 1 fills exactly and defers another wrap.
    let full = h.term.completion_prompt().unwrap();
    assert_eq!(full.text, "abcde界e\u{301} next");
    assert_eq!(full.cursor, full.text.len());
    assert_eq!((full.row, full.col), (1, 7));
    h.feed(b"\x1b[2;4H");
    let middle = h.term.completion_prompt().unwrap();
    assert_eq!(middle.text, full.text);
    assert_eq!(middle.cursor, "abcde界e\u{301}".len());
    assert_eq!((middle.row, middle.col), (1, 3));
    h.feed(b"\x1b[1;6H");
    let previous = h.term.completion_prompt().unwrap();
    assert_eq!(previous.text, full.text);
    assert_eq!(previous.cursor, 3);
    h.feed(b"\x1b[2;2H");
    assert!(h.term.completion_prompt().is_none());
}

#[test]
fn prediction_is_neither_deleted_nor_mistaken_for_real_input() {
    for style in [
        "2",
        "3",
        "90",
        "38;5;238",
        "38;2;105;105;105",
        "38;2;255;0;0",
    ] {
        let h = input(&format!("foo\x1b[{style}m bar\x1b[0m\x1b[6D"));
        let prompt = h.term.completion_prompt().unwrap();
        assert_eq!(prompt.text, "foo", "style {style}");
        assert_eq!(prompt.cursor, 1);
        assert_eq!(prompt.prediction, None);
        assert!(prompt.inline_item().is_none());
        h.term
            .accept_completion(&prompt, &item("file", 0..3), false, false)
            .unwrap();
        h.expect(&[b"\x1b[3~\x1b[3~ile"]);
    }
    let h = input("\x1b[33mGet-Content\x1b[0m abc  ");
    let prompt = h.term.completion_prompt().unwrap();
    assert_eq!(prompt.text, "Get-Content abc  ");
    assert_eq!(prompt.cursor, prompt.text.len());
    h.feed(b"\x1b[4D");
    let prompt = h.term.completion_prompt().unwrap();
    assert_eq!(prompt.text, "Get-Content abc");
    assert_eq!(&prompt.text[prompt.cursor..], "bc");
    let prediction = input("Get-Con\x1b[38;5;238mtent\x1b[0m \x1b[38;5;238mfile\x1b[0m\x1b[9D");
    let p = prediction.term.completion_prompt().unwrap();
    assert_eq!(p.text, "Get-Con");
    assert_eq!(p.prediction.as_deref(), Some("tent file"));
    let inline = p.inline_item().unwrap();
    assert_eq!(inline.label, "Get-Content file");
    assert_eq!(inline.replace, 0..7);
}

#[test]
fn inline_prediction_retains_leading_space_and_sends_one_right_key_only() {
    for (style, app) in [
        ("2", false),
        ("3", true),
        ("90", true),
        ("38;5;238", false),
        ("38;2;105;105;105", true),
        ("38;2;255;0;0", false),
    ] {
        let h = input(&format!("git log\x1b[{style}m -p\x1b[0m\x1b[3D"));
        if app {
            h.feed(b"\x1b[?1h");
        }
        let p = h.term.completion_prompt().unwrap();
        assert_eq!(p.text, "git log");
        assert_eq!(p.prediction.as_deref(), Some(" -p"));
        let mut i = p.inline_item().unwrap();
        assert_eq!(i.kind, Kind::Inline);
        assert_eq!(i.label, "log -p");
        assert_eq!(i.insert, i.label);
        assert_eq!(i.replace, 4..7);
        i.detail = "History".into();
        h.term.accept_completion(&p, &i, true, true).unwrap();
        assert!(h.term.accept_completion(&p, &i, false, false).is_err());
        h.expect(&[if app { b"\x1bOC" } else { b"\x1b[C" }]);
    }
}

#[test]
fn inline_handles_soft_wrapping_a_wide_cell_and_combining_marks() {
    let h = Harness::new(4);
    h.term
        .shared
        .source
        .0
        .lock()
        .unwrap()
        .update(Control::Resize(size(5, 8)));
    h.feed(START.as_bytes());
    // The first prediction cell is wide. It won't fit in the last column,
    // so Alacritty leaves a leading spacer and draws it on the next row.
    h.feed("界 ab\x1b[2m文e\u{301} next\x1b[0m\x1b[1;8H".as_bytes());
    let p = h.term.completion_prompt().unwrap();
    assert_eq!(p.text, "界 ab");
    assert_eq!(p.cursor, p.text.len());
    assert_eq!(p.prediction.as_deref(), Some("文e\u{301} next"));
    let i = p.inline_item().unwrap();
    assert_eq!(i.replace, "界 ".len().."界 ab".len());
    assert_eq!(i.label, "ab文e\u{301} next");
    h.term.accept_completion(&p, &i, false, false).unwrap();
    h.expect(&[b"\x1b[C"]);
}

#[test]
fn inline_does_not_consume_a_right_prompt_or_an_editable_suffix() {
    for line in [
        "echo      \x1b[90mRP\x1b[0m\x1b[8D",
        "echo arg\x1b[3D",
        "\x1b[2mecho arg\x1b[0m\x1b[3D",
        "echo \x1b[2m   \x1b[0m\x1b[3D",
    ] {
        let h = input(line);
        let p = h.term.completion_prompt().unwrap();
        assert_eq!(p.prediction, None);
        assert!(p.inline_item().is_none());
    }
    let h = input("git \x1b[2mstatus\x1b[0m\x1b[6D");
    let p = h.term.completion_prompt().unwrap();
    assert_eq!(p.text, "git ");
    let i = p.inline_item().unwrap();
    assert_eq!(i.replace, 4..4);
    assert_eq!(i.label, "status");
    let h = input("git \x1b[90mstatus\x1b[0m\x1b[7D");
    let p = h.term.completion_prompt().unwrap();
    assert_eq!(p.text, "git");
    assert_eq!(p.prediction.as_deref(), Some(" status"));
}

#[test]
fn inline_needs_the_live_prediction_and_the_identical_edit() {
    let h = input("git st\x1b[2matus --short\x1b[0m\x1b[12D");
    let p = h.term.completion_prompt().unwrap();
    let i = p.inline_item().unwrap();
    assert_eq!(i.label, "status --short");
    for invalid in [
        Item {
            label: "stash".into(),
            ..i.clone()
        },
        Item {
            insert: "stash".into(),
            ..i.clone()
        },
        Item {
            replace: 0..p.cursor,
            ..i.clone()
        },
        Item {
            replace: 4..usize::MAX,
            ..i.clone()
        },
    ] {
        assert!(
            h.term
                .accept_completion(&p, &invalid, false, false)
                .is_err()
        );
    }
    let mut edited = p.clone();
    edited.prediction = Some("ash".into());
    let replacement = edited.inline_item().unwrap();
    assert!(
        h.term
            .accept_completion(&edited, &replacement, false, false)
            .is_err()
    );
    h.feed(b"\x1b[K\x1b[90mash\x1b[0m\x1b[3D");
    let changed = h.term.completion_prompt().unwrap();
    assert_eq!(changed.text, p.text);
    assert_eq!(changed.prediction, edited.prediction);
    assert!(h.term.accept_completion(&p, &i, false, false).is_err());
    assert!(
        h.term
            .accept_completion(&changed, &i, false, false)
            .is_err()
    );
    h.expect(&[]);
    h.term
        .accept_completion(&changed, &replacement, false, false)
        .unwrap();
    h.expect(&[b"\x1b[C"]);
}

#[test]
fn inline_rejects_malformed_snapshots_and_a_failed_write_can_be_retried() {
    let h = Harness::new(1);
    h.feed(START.as_bytes());
    h.feed("界\x1b[2m!\x1b[0m\x1b[D".as_bytes());
    let p = h.term.completion_prompt().unwrap();
    let i = p.inline_item().unwrap();
    for bad in [
        "",
        " ",
        "\n",
        "\x1b[C",
        "\u{2066}x",
        "\u{301}x",
        &"x".repeat(MAX_BYTES),
    ] {
        let q = Prompt {
            prediction: Some(bad.into()),
            ..p.clone()
        };
        assert!(q.inline_item().is_none());
    }
    for cursor in [0, 1, usize::MAX] {
        let q = Prompt {
            cursor,
            ..p.clone()
        };
        assert!(q.inline_item().is_none());
    }
    h.term.write(b"x").unwrap();
    assert!(h.term.accept_completion(&p, &i, false, false).is_err());
    h.expect(&[b"x"]);
    h.term.accept_completion(&p, &i, false, false).unwrap();
    h.expect(&[b"\x1b[C"]);
}

#[test]
fn hidden_stale_incomplete_or_multiline_input_yields_no_prompt() {
    for line in [
        "echo \x1b[8msecret\x1b[0m",
        "\x1b[8m",
        "one\r\ntwo",
        "\x1b[?25l",
        "bad\u{202e}format",
        "echo\x1b[?2026h buffering",
        "\x1b[H",
    ] {
        assert!(input(line).term.completion_prompt().is_none());
    }
    let h = input("list");
    let p = h.term.completion_prompt().unwrap();
    h.feed(b"\x1b[0m");
    assert!(
        h.term
            .accept_completion(&p, &item("ls", 0..4), false, false)
            .is_err()
    );
    let p = h.term.completion_prompt().unwrap();
    h.feed(b"\x1b]133;C\x07");
    assert!(
        h.term
            .accept_completion(&p, &item("ls", 0..4), false, false)
            .is_err()
    );
    h.expect(&[]);
}

#[test]
fn atomic_accept_preserves_the_prefix_consumes_the_real_suffix_and_rejects_replays() {
    let h = input("git cxyz --all\x1b[8D");
    let p = h.term.completion_prompt().unwrap();
    assert_eq!(&p.text[..p.cursor], "git cx");
    let choice = item("checkout", 4..8);
    h.term.accept_completion(&p, &choice, false, false).unwrap();
    assert!(h.term.accept_completion(&p, &choice, false, true).is_err());
    h.expect(&[b"\x7f\x1b[3~\x1b[3~heckout"]);
    let h = input("Get-Con");
    let p = h.term.completion_prompt().unwrap();
    h.term
        .accept_completion(&p, &item("Get-Content", 0..7), false, false)
        .unwrap();
    h.expect(&[b"tent"]);
}

#[test]
fn graphemes_and_escaped_path_are_not_split_or_requoted() {
    let h = input("cd 界e\u{301}x\x1b[D");
    let p = h.term.completion_prompt().unwrap();
    let mut folder = item("my dir", 3..p.text.len());
    folder.kind = Kind::Folder;
    folder.insert = "'my dir/'".into();
    h.term.accept_completion(&p, &folder, true, false).unwrap();
    h.expect(&[b"\x7f\x7f\x1b[3~'my dir/'"]);
    let h = input("e\u{301}");
    let p = h.term.completion_prompt().unwrap();
    for bad in [
        item("echo", 1..3),
        item("echo", 2..3),
        item("echo", 0..2),
        item("echo", 0..usize::MAX),
        item("a\r", 0..3),
        item("x\x1b[3~", 0..3),
        item("a\u{2067}b", 0..3),
        item(&"a".repeat(MAX_BYTES + 1), 0..3),
    ] {
        assert!(h.term.accept_completion(&p, &bad, false, true).is_err());
    }
    h.term
        .accept_completion(&p, &item("echo", 0..3), true, true)
        .unwrap();
    h.expect(&[b"\x7fecho \r"]);
}

#[test]
fn existing_suffix_and_separator_use_the_current_arrow_mode() {
    let h = input("git diff\x1b[6D");
    let p = h.term.completion_prompt().unwrap();
    h.term
        .accept_completion(&p, &item("git", 0..3), true, false)
        .unwrap();
    h.expect(&[b"\x1b[C\x1b[C"]);
    let h = input("foo\x1b[D\x1b[?1h");
    let p = h.term.completion_prompt().unwrap();
    h.term
        .accept_completion(&p, &item("foo", 0..3), false, false)
        .unwrap();
    h.expect(&[b"\x1bOC"]);
}
