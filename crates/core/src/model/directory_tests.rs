use crate::*;

fn path(name: &str) -> String {
    if cfg!(windows) {
        format!("C:/tmp/{name}")
    } else {
        format!("/tmp/{name}")
    }
}

fn local(name: &str) -> Directory {
    Directory::Local(Arc::new(PathBuf::from(path(name))))
}

fn osc(name: &str) -> String {
    format!("\x1b]633;P;Cwd={}\x07", path(name))
}

fn display(rows: u16, cols: u16, history: usize) -> Display {
    let (input, _) = mpsc::sync_channel(4);
    Display::new(rows, cols, history, input)
}

#[test]
fn absolute_rows_keep_distinct_directories_for_the_same_file() {
    let input = format!(
        "x.rs\r\n{}x.rs\r\n{}x.rs\r\n\x1b]633;P;Cwd=relative\x07x.rs",
        osc("a"),
        osc("b")
    );
    let mut b = Buffer::from_ansi(2, 20, 8, input.as_bytes(), 90, 45);
    assert_eq!(b.top(), 92);
    assert_eq!(b.directory_at(89), None);
    assert_eq!(b.directory_at(90), Some(Directory::Launch));
    assert_eq!(b.directory_at(91), Some(local("a")));
    assert_eq!(b.directory_at(92), Some(local("b")));
    assert_eq!(b.directory_at(93), Some(Directory::Unavailable));
    assert_eq!(b.directory_at(94), None);
    b.frame(90);
    assert_eq!(b.directory_at(92), Some(local("b")));
}

#[test]
fn fragmented_synchronized_notifications_do_not_reassign_printed_text() {
    let mut d = display(4, 30, 8);
    let text = format!(
        "\x1b[?2026h{}\x1b]633;A\x07src/old.rs\x1b]1337;CurrentDir={}\x1b\\\r\nsrc/new.rs\x1b[?2026l",
        osc("项目 A"),
        path("b")
    );
    for byte in text.as_bytes() {
        d.process(std::slice::from_ref(byte));
    }
    d.flush_sync();
    assert_eq!(d.directory_at(0), Some(local("项目 A")));
    assert_eq!(d.directory_at(1), Some(local("b")));
    assert_eq!(d.directory(), &local("b"));
    assert_eq!(d.frame().marks.len(), 1);
    let frozen = d.capture();
    d.process(b"\r\n\x1b]7;file://unavailable.invalid/foo\x07new");
    assert_eq!(d.directory_at(2), Some(Directory::Unavailable));
    assert_eq!(frozen.directory_at(2), Some(local("b")));
}

#[test]
fn eviction_clear_and_saved_lines_keep_only_their_own_provenance() {
    let mut d = display(2, 16, 2);
    d.process(format!("{}0\r\n1\r\n2\r\n{}3\r\n4", osc("a"), osc("b")).as_bytes());
    assert_eq!(d.base(), 1);
    assert_eq!(d.directory_at(0), None);
    assert_eq!(d.directory_at(1), Some(local("a")));
    assert_eq!(d.directory_at(2), Some(local("a")));
    assert_eq!(d.directory_at(3), Some(local("b")));
    d.process(format!("\r\n{}5\x1b[3J", osc("c")).as_bytes());
    assert_eq!(d.base(), 4);
    assert_eq!(d.directory_at(3), None);
    assert_eq!(d.directory_at(4), Some(local("b")));
    assert_eq!(d.directory_at(5), Some(local("c")));
    d.update(Control::Clear);
    assert_eq!(d.directory_at(d.base()), Some(local("c")));
    d.process(format!("{}after\x1bc", osc("d")).as_bytes());
    assert_eq!(d.directory_at(d.base()), Some(local("d")));
}

#[test]
fn reflow_matches_logical_lines_even_when_primary_grid_is_hidden() {
    for hidden in [false, true] {
        let mut d = display(6, 30, 50);
        d.process(format!("{}src/folder/file.rs\r\n{}next.rs", osc("a"), osc("b")).as_bytes());
        if hidden {
            d.process(format!("\x1b[?1049h\x1b[H{}alt", osc("other")).as_bytes());
            assert!(d.frame().alternate);
            assert_eq!(d.capture().directory_at(0), Some(local("b")));
            assert_eq!(d.directory(), &local("b"));
        }
        d.update(Control::Resize(size(6, 8)));
        if hidden {
            d.process(b"\x1b[?1049l");
        }
        assert!(!d.frame().alternate);
        let mut b = d.capture();
        let mut actual = vec![];
        b.for_each_line(|text, cells| {
            if !text.is_empty() {
                actual.push((
                    text.to_string(),
                    cells.hit(0).start.0,
                    cells.hit(text.len() - 1).start.0,
                ));
            }
            true
        });
        assert_eq!(actual.len(), 2);
        assert_eq!(actual[0].0, "src/folder/file.rs");
        assert_eq!(actual[0].2 - actual[0].1, 2);
        for row in actual[0].1..=actual[0].2 {
            assert_eq!(b.directory_at(row), Some(local("a")));
        }
        assert_eq!(b.directory_at(actual[1].1), Some(local("b")));
        d.update(Control::Resize(size(6, 30)));
        assert_eq!(d.directory_at(d.base()), Some(local("a")));
        assert_eq!(d.directory_at(d.base() + 1), Some(local("b")));
    }
}

#[test]
fn live_view_requires_matching_geometry_revision_and_screen() {
    let mut d = display(2, 8, 10);
    d.process(format!("{}src/very-long-file.rs", osc("a")).as_bytes());
    let view = links::View::from(&d.frame());
    let source = BufferSource(Arc::new(Mutex::new(d)));
    assert!(view.top > view.base);
    assert_eq!(source.directory_at(view, view.base), Some(local("a")));
    assert_eq!(source.directory_at(view, usize::MAX), None);
    assert_eq!(
        source.directory_at(
            links::View {
                alternate: true,
                ..view
            },
            view.top
        ),
        None
    );
    source.0.lock().unwrap().update(Control::Scroll(1));
    assert_eq!(source.directory_at(view, view.top), None);
    let current = links::View::from(&source.0.lock().unwrap().frame());
    source.0.lock().unwrap().process(osc("b").as_bytes());
    assert_eq!(source.directory_at(current, current.top), None);
}

#[test]
fn background_notifications_can_be_consumed_independently_of_repaints_and_titles() {
    let (input, _) = mpsc::sync_channel(1);
    let (commands, _) = mpsc::channel();
    let (tx, rx) = mpsc::channel();
    let shared = Arc::new(Shared {
        source: BufferSource(Arc::new(Mutex::new(display(3, 20, 6)))),
        frame: Default::default(),
        title: Default::default(),
        directory: Default::default(),
        notify: Box::new(move |event| tx.send(event).unwrap()),
        pending: AtomicBool::new(true),
        closing: AtomicBool::new(false),
        exited: AtomicBool::new(false),
        application_cursor: AtomicBool::new(false),
    });
    let term = Terminal {
        title: "shell".into(),
        shared,
        input,
        commands,
        finished: None,
    };
    let feed = |text: &str| {
        let mut d = term.shared.source.0.lock().unwrap();
        d.process(text.as_bytes());
        term.shared.publish(&d);
    };
    assert_eq!(term.directory(), Directory::Launch);
    feed(&format!("\x1b]2;title\x07{}", osc("a")));
    feed(&osc("b"));
    assert!(matches!(rx.try_recv(), Ok(Event::Changed)));
    assert!(rx.try_recv().is_err());
    assert_eq!(term.directory(), local("b"));
    feed(&osc("a"));
    assert!(matches!(rx.try_recv(), Ok(Event::Changed)));
    assert_eq!(term.directory(), local("a"));
    assert_eq!(term.dynamic_title().as_deref(), Some("title"));
    assert!(term.shared.pending.load(Ordering::Acquire));
}

#[test]
fn remote_and_cross_platform_locations_survive_scrollback_and_reflow_without_leaking_to_local_links()
 {
    use crate::buffer::{PathFlavor, ReportedDirectory, ReportedLocation};
    let mut d = display(4, 36, 16);
    d.process(
        concat!(
            "\x1b]7;file://prod-linux-01/var/log/%E4%B8%AD%20nginx\x07access.log\r\n",
            "\x1b]633;P;Cwd=/etc/nginx/conf.d\x07default.conf\r\n",
            "\x1b]7;file://win-build-02/D:/Builds/app%201\x07build.ps1\r\n",
            "\x1b]633;P;Cwd=./relative\x07ignored.txt"
        )
        .as_bytes(),
    );
    // Remote authorities never satisfy the local filesystem trust boundary.
    assert_eq!(d.directory(), &Directory::Unavailable);
    assert_eq!(d.directory_at(0), Some(Directory::Unavailable));

    d.update(Control::Resize(size(4, 14)));
    d.update(Control::Resize(size(4, 36)));
    let frozen = d.capture();
    assert_eq!(
        frozen.reported_directory_at(0),
        Some(ReportedDirectory::Location(ReportedLocation {
            host: Some(Arc::from("prod-linux-01")),
            path: Arc::from("/var/log/中 nginx"),
            flavor: PathFlavor::Posix,
        }))
    );
    assert_eq!(
        frozen.reported_directory_at(1),
        Some(ReportedDirectory::Location(ReportedLocation {
            host: None,
            path: Arc::from("/etc/nginx/conf.d"),
            flavor: PathFlavor::Posix,
        }))
    );
    let win = ReportedLocation {
        host: Some(Arc::from("win-build-02")),
        path: Arc::from(r"D:\Builds\app 1"),
        flavor: PathFlavor::Windows,
    };
    assert!(!win.is_local_host());
    assert_eq!(
        frozen.reported_directory_at(2),
        Some(ReportedDirectory::Location(win))
    );
    assert_eq!(
        frozen.reported_directory_at(3),
        Some(ReportedDirectory::Unavailable)
    );
    assert_eq!(frozen.reported_directory(), &ReportedDirectory::Unavailable);
    assert_eq!(
        Directory::parse_reported(&[b"7", b"file:////fileserver/share"]),
        Some(ReportedDirectory::Unavailable)
    );
    assert_eq!(
        Directory::parse_reported(&[b"7", b"file://bad@host/etc"]),
        Some(ReportedDirectory::Unavailable)
    );
}
