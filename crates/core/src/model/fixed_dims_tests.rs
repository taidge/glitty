use super::*;

fn display(rows: u16, cols: u16, history: usize, text: &str) -> Display {
    let mut d = Display::new(rows, cols, history, mpsc::sync_channel(4).0);
    d.process(text.as_bytes());
    d
}

#[test]
fn longest_logical_line_shrinks_back_to_no_proposal_when_it_fits() {
    let mut d = display(4, 10, 100, "short\r\n0123456789abcdefghij0123\r\n$ ");
    assert_eq!(d.content_columns(8.), Some(24));
    d.update(Control::Resize(size(4, 24)));
    assert_eq!(d.content_columns(8.), None);
    let d = display(3, 5, 100, "12345\r\nabcde\r\n$ ");
    assert_eq!(d.content_columns(8.), None);
}

#[test]
fn occupied_cells_account_for_wide_wrap_padding_and_combining_marks() {
    for (text, expected) in [
        ("abcd界", Some(6)),
        ("abcde界", Some(7)),
        ("abcd界界界", Some(10)),
        ("abcdeA\u{301}  ", Some(6)),
        ("abcd  xy   ", Some(8)),
        ("abcde\x1b[31mX\x1b[0m  ", Some(6)),
        ("abcde\x1b[8mXXX\x1b[0m", None),
        ("abcde         ", None),
    ] {
        assert_eq!(
            display(4, 5, 10, text).content_columns(8.),
            expected,
            "{text:?}"
        );
    }
}

#[test]
fn measures_across_viewport_top_without_scrolling_or_reading_evicted_rows() {
    let mut d = display(2, 5, 10, "1234567890123");
    assert_eq!(d.content_columns(8.), Some(13));
    d.process(b"\r\nq\r\nz");
    assert_eq!(d.content_columns(8.), None);
    d.update(Control::Scroll(1));
    let before = d.frame();
    assert_eq!(before.scrollback, 1);
    assert_eq!(d.content_columns(8.), Some(13));
    assert_eq!(d.frame(), before);

    let mut d = display(2, 5, 10, "abc\r\ndef\r\n123456789");
    d.update(Control::Scroll(isize::MAX));
    assert_eq!(d.content_columns(8.), Some(9));

    let d = display(2, 5, 0, "1234567890123");
    assert_eq!(d.content_columns(8.), Some(8));
}

#[test]
fn only_the_active_grid_contributes_to_the_width() {
    let mut d = display(4, 6, 20, "1234567890123");
    d.process(b"\x1b[?1049h\x1b[Hshort");
    assert_eq!(d.content_columns(8.), None);
    d.process(b"\r\nalternate");
    assert_eq!(d.content_columns(8.), Some(9));
    d.process(b"\x1b[?1049l");
    assert_eq!(d.content_columns(8.), Some(13));
}

#[test]
fn respects_texture_and_pty_caps_even_for_extreme_metrics() {
    let d = display(3, 10, 128, &"x".repeat(1000));
    for width in [0., -1., f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 410.] {
        assert_eq!(d.content_columns(width), None);
    }
    assert_eq!(d.content_columns(10.), Some(409));
    assert_eq!(d.content_columns(8.), Some(512));
    assert_eq!(d.content_columns(1.), Some(600));
    assert_eq!(d.content_columns(f64::MIN_POSITIVE), Some(600));
}

#[test]
#[cfg(any(feature = "pty-portable", feature = "pty-alacritty"))]
#[ignore = "starts Windows PowerShell on ConPTY or /bin/sh on a Unix PTY"]
fn real_pty_content_width_measures_reflowed_scrollback_without_scrolling() {
    let root = tempfile::tempdir().unwrap();
    let long = "x".repeat(71);
    #[cfg(windows)]
    let (path, args) = (
        shell(),
        vec![
            "-NoLogo".into(),
            "-NoProfile".into(),
            "-Command".into(),
            format!(
                "[Console]::WriteLine('{long}');\
                 1..14 | ForEach-Object {{ [Console]::WriteLine('row') }};\
                 [Console]::WriteLine('READY');$null=[Console]::ReadLine()"
            ),
        ],
    );
    #[cfg(unix)]
    let (path, args) = (
        PathBuf::from("/bin/sh"),
        vec![
            "-c".into(),
            format!(
                "echo {long}; i=0; while [ $i -lt 14 ]; do echo row; i=$((i+1)); done; \
                 echo READY; read -r hold"
            ),
        ],
    );
    let profile = profiles::Profile {
        name: "Width fixture".into(),
        path,
        args,
        env: crate::fixture_env(),
        icon: None,
        color: None,
        override_name: false,
        configured: false,
    };
    let term =
        Terminal::spawn_configured(root.path(), 8, 96, |_| {}, Some(profile), true, false).unwrap();
    let wait = |ready: fn(&Frame) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !ready(&term.frame()) {
            crate::check_fixture(&term);
            assert!(Instant::now() < deadline, "timed out waiting for PTY frame");
            thread::sleep(Duration::from_millis(15));
        }
    };
    // Keep the long line in history, outside any live ConPTY repaint.
    wait(|f| f.lines.iter().flatten().any(|s| s.text.contains("READY")));
    assert_eq!(term.content_columns(8.), None);
    term.resize(8, 24);
    wait(|f| f.cols == 24);
    term.scroll(isize::MAX);
    wait(|f| {
        f.scrollback > 0
            && f.lines
                .iter()
                .flatten()
                .any(|s| s.text.contains("xxxxxxxx"))
    });
    let top = term.frame().top;
    assert_eq!(term.content_columns(8.), Some(71));
    assert_eq!(term.frame().top, top);
    term.close().recv_timeout(Duration::from_secs(10)).unwrap();
}
