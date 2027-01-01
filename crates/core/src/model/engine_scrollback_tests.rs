use super::*;

fn display(limit: usize) -> Display {
    Display::new(3, 16, limit, mpsc::sync_channel(4).0)
}

fn filled() -> Display {
    let mut d = display(20);
    d.process(b"0\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9");
    assert_eq!((d.base(), d.term.history_size()), (0, 7));
    d
}

fn contents(d: &Display) -> Vec<String> {
    let mut rows = Vec::new();
    d.capture().for_each_line(|line, _| {
        rows.push(line.to_owned());
        true
    });
    rows
}

#[test]
fn immediate_retention_change_preserves_surviving_view_and_clamps_evicted_view() {
    let mut d = filled();
    d.update(Control::Scroll(3));
    let frozen = d.capture();
    assert_eq!(frozen.top(), 4);
    assert!(d.set_scrollback(4));
    assert_eq!(
        (d.frame().base, d.frame().top, d.frame().scrollback),
        (3, 4, 3)
    );
    assert!(d.set_scrollback(2));
    assert_eq!(
        (d.frame().base, d.frame().top, d.frame().scrollback),
        (5, 5, 2)
    );
    assert_eq!(contents(&d), ["5", "6", "7", "8", "9"]);
    assert_eq!((frozen.base(), frozen.top(), frozen.bottom()), (0, 4, 9));
    d.update(Control::Reveal(7, frozen.revision()));
    assert_eq!(d.frame().top, 5);
    assert!(d.set_scrollback(20));
    assert_eq!((d.term.history_size(), d.frame().top), (2, 5));
    d.process(b"\r\n10");
    assert_eq!((d.term.history_size(), d.frame().top), (3, 5));
}

#[test]
fn growth_exceeds_the_previous_batch_capacity_and_zero_does_not_retain_it() {
    let mut d = display(0);
    assert!(d.set_scrollback(usize::MAX));
    assert_eq!(d.scrollback(), HISTORY);
    assert!(!d.set_scrollback(HISTORY + 1));
    d.process(&b"\r\n".repeat(EXTRA + 500));
    assert_eq!((d.base(), d.term.history_size()), (0, EXTRA + 498));
    d.update(Control::Scroll(isize::MAX));
    assert!(d.set_scrollback(0));
    assert_eq!(d.frame().scrollback, 0);
    d.process(&b"\r\n".repeat(BATCH * 4));
    assert_eq!(d.base(), EXTRA + 498 + BATCH * 4);
    assert_eq!(d.term.history_size(), 0);
    assert!(!d.move_view(1));
    d.set_scrollback(1);
    assert_eq!(d.term.history_size(), 0);
    d.process(b"A\r\nB\r\nC\r\nD");
    assert_eq!(contents(&d), ["A", "B", "C", "D"]);
}

#[test]
fn changing_a_limit_invalidates_captures_and_animation_only_once() {
    let mut d = filled();
    let revision = d.revision;
    let mouse = d.mouse_state();
    let epoch = d.scrollback_epoch;
    d.motion.start(7, 7, 3, 3, Instant::now());
    assert!(!d.set_scrollback(20));
    assert_eq!(
        (d.revision, d.mouse_state(), d.scrollback_epoch),
        (revision, mouse, epoch)
    );
    assert!(d.motion.running());
    assert!(d.set_scrollback(21));
    assert!(!d.motion.running());
    assert_ne!(d.mouse_state().epoch, mouse.epoch);
    assert_ne!(d.scrollback_epoch, epoch);
    assert_eq!(d.revision, revision + 1);
    assert_eq!((d.base(), d.term.history_size()), (0, 7));
}

#[test]
fn dragging_epoch_tracks_screen_identity_but_not_output_or_wheel() {
    let mut d = filled();
    let epoch = d.scrollback_epoch;
    d.update(Control::Scroll(2));
    d.process(b"\r\nnew line\x1b[?1000h");
    d.update(Control::Resize(size(3, 16)));
    assert_eq!(d.scrollback_epoch, epoch);
    d.update(Control::Resize(size(4, 16)));
    assert_ne!(d.scrollback_epoch, epoch);
    let mut epoch = d.scrollback_epoch;
    for input in ["\x1b[?1049h", "\x1b[?1049l", "\x1b[2J", "\x1b[3J", "\x1bc"] {
        d.process(input.as_bytes());
        assert_ne!(d.scrollback_epoch, epoch);
        epoch = d.scrollback_epoch;
    }
    d.update(Control::Clear);
    assert_ne!(d.scrollback_epoch, epoch);
}

#[test]
fn hidden_primary_is_trimmed_before_growth_without_mutating_the_tui() {
    let mut d = filled();
    d.update(Control::Scroll(5));
    d.process(b"\x1b[?1049h\x1b[H\x1b[?1002h\x1b[?1006h\x1b]2;tui\x07app");
    let alt = d.frame();
    let mode = *d.term.mode();
    assert!(alt.alternate);
    assert!(d.set_scrollback(2));
    assert!(d.set_scrollback(5000));
    assert_eq!(d.frame().lines, alt.lines);
    assert_eq!(d.frame().cursor, alt.cursor);
    assert_eq!(*d.term.mode(), mode);
    assert_eq!(d.title.as_deref(), Some("tui"));
    assert_eq!((d.base(), d.term.history_size()), (0, 0));
    d.process(b"\r\nmore\r\napp\r\noutput");
    assert_eq!(d.term.history_size(), 0);
    d.process(b"\x1b[?1049l");
    assert_eq!(contents(&d), ["5", "6", "7", "8", "9"]);
    assert_eq!((d.base(), d.frame().top, d.frame().scrollback), (5, 5, 2));
    d.process(&b"\r\n".repeat(1800));
    assert_eq!((d.base(), d.term.history_size()), (5, 1802));
}

#[test]
fn a_hidden_resize_cannot_reintroduce_discarded_primary_rows() {
    let mut d = filled();
    d.process(b"\x1b[?1049h");
    d.update(Control::Resize(size(5, 16)));
    d.set_scrollback(1);
    d.update(Control::Resize(size(4, 16)));
    d.set_scrollback(0);
    d.set_scrollback(40);
    d.update(Control::Resize(size(6, 24)));
    d.process(b"\x1b[?1049l");
    assert_eq!(d.base(), 6);
    assert_eq!(d.term.history_size(), 0);
    assert_eq!(contents(&d), ["6", "7", "8", "9", "", ""]);
}

#[test]
fn trim_keeps_directory_runs_and_only_surviving_prompt_metadata() {
    let mut d = display(20);
    let parent = if cfg!(windows) { "C:/tmp" } else { "/tmp" };
    for n in 0..7 {
        if n == 0 || n == 5 {
            d.process(format!("\x1b]633;P;Cwd={parent}/{n}\x07").as_bytes());
        }
        d.process(
            format!("\x1b]633;A\x07$ \x1b]633;B\x07cmd{n}\x1b]633;C\x07\x1b]633;D;0\x07\r\n")
                .as_bytes(),
        );
    }
    d.set_scrollback(1);
    assert_eq!(d.base(), 4);
    assert_eq!(d.directory_at(3), None);
    let cwd = |n| {
        Some(Directory::Local(Arc::new(PathBuf::from(format!(
            "{parent}/{n}"
        )))))
    };
    assert_eq!(d.directory_at(4), cwd(0));
    assert_eq!(d.directory_at(5), cwd(5));
    assert!(d.marks.at_or_before(3).is_none());
    let commands = d.capture().recent_commands();
    assert_eq!(
        commands.iter().map(|e| e.row).collect::<Vec<_>>(),
        [6, 5, 4]
    );
    d.process(b"\x1b[?1049h");
    d.set_scrollback(0);
    d.set_scrollback(20);
    d.process(b"\x1b[?1049l");
    assert_eq!(d.base(), 5);
    assert!(d.marks.at_or_before(4).is_none());
    assert_eq!(d.directory_at(5), cwd(5));
    assert_eq!(d.capture().recent_commands().len(), 2);
}

#[test]
fn synchronized_bytes_are_accounted_before_lowering_the_limit() {
    let mut d = filled();
    d.process(b"\x1b[?2026h\r\n10\r\n11");
    assert!(d.synchronizing());
    d.set_scrollback(1);
    assert!(!d.synchronizing());
    assert_eq!((d.base(), d.term.history_size()), (8, 1));
    assert_eq!(contents(&d), ["8", "9", "10", "11"]);
}
