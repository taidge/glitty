use super::*;

fn stream() -> Stream {
    let mut s = Stream::default();
    s.configure(true);
    s
}

#[test]
fn ansi_redraw_can_end_in_split_osc_and_string_terminator() {
    let mut s = stream();
    let redraw = b"\x1b[H\x1b[32mstatus\x1b[0m\r\n\x1b";
    assert_eq!(&*s.filter(redraw), redraw);
    assert_eq!(&*s.filter(b"]99;i=a;done\x1b"), b"]99;\x1b");
    assert_eq!(&*s.filter(b"\\plain"), b"\\plain");
    assert_eq!(s.drain().unwrap(), ["i=a;done"]);
}

#[test]
fn all_splits_preserve_vt_bytes_semicolons_utf8_and_order() {
    let payload = format!("i=task;{}完成", "a;".repeat(20));
    let wire = format!("A\x1b]633;A\x07B\x1b]99;{payload}\x1b\\\x1b]99;p=body;done\x07C");
    let bytes = wire.as_bytes();
    for split in 0..=bytes.len() {
        let mut s = stream();
        let mut filtered = s.filter(&bytes[..split]).into_owned();
        filtered.extend_from_slice(&s.filter(&bytes[split..]));
        assert_eq!(filtered, b"A\x1b]633;A\x07B\x1b]99;\x1b\\\x1b]99;\x07C");
        assert!(s.notify());
        assert!(!s.notify());
        assert_eq!(s.drain().unwrap(), [payload.as_str(), "p=body;done"]);
        assert!(!s.notify());
    }
}

#[test]
fn disabled_or_interrupted_osc_cannot_be_completed_later() {
    let mut s = Stream::default();
    for byte in b"\x1b]99;i=a;hidden\x07\x1b]99;i=b;unfinished" {
        drop(s.filter(&[*byte]));
    }
    s.configure(true);
    drop(s.filter(b"suffix\x07\x1b]99;i=c;cancel\x18\x1b]99;i=d;broken\x1b[2J"));
    assert!(s.drain().unwrap().is_empty());
    drop(s.filter(b"\x1b]99;i=z;visible\x1b"));
    assert!(s.drain().unwrap().is_empty());
    drop(s.filter(b"\\"));
    assert_eq!(s.drain().unwrap(), ["i=z;visible"]);
    drop(s.filter(b"\x1b]99;i=pending;revoke\x07"));
    s.configure(false);
    assert!(s.drain().unwrap().is_empty());
}

#[test]
fn queues_and_unterminated_messages_are_bounded_and_recover() {
    let mut s = stream();
    for _ in 0..=COUNT {
        drop(s.filter(b"\x1b]99;;title\x07"));
    }
    assert!(s.notify());
    assert!(s.drain().is_err());
    drop(s.filter(b"\x1b]99;"));
    drop(s.filter(&vec![b'a'; WIRE + 200]));
    assert!(s.body.len() <= WIRE);
    assert!(s.drain().is_err());
    drop(s.filter(b"\x07\x1b]99;i=b;ok\x07"));
    assert_eq!(s.drain().unwrap(), ["i=b;ok"]);
}

#[test]
fn replies_are_limited_to_fixed_osc_fields() {
    for invalid in [
        "echo",
        "\x1b]99;i=a;1\r\x1b\\",
        "\x1b]99;i=a;bad\x1b\\",
        "\x1b]99;i=a;2\x1b\\\x1b]99;i=q;1\x1b\\",
        "\x1b]99;i=q:p=alive;hi,echo x\x1b\\",
        "\x1b]99;i=x:p=close;1\x1b\\",
        "\x1b]99;i=q;9\x1b\\",
    ] {
        assert!(!valid_reply(invalid));
    }
    use crate::osc99::{Effect, Env, Osc99};
    let env = Env {
        enabled: true,
        window_focused: true,
        terminal_visible: true,
    };
    let mut osc = Osc99::default();
    for request in ["i=q:p=?;", "p=alive;"] {
        let reply = osc.handle(request, &env);
        assert!(matches!(&reply[..],[Effect::Write(text)] if valid_reply(text)));
    }
    assert!(valid_reply("\x1b]99;i=0;2\x1b\\"));
    assert!(valid_reply("\x1b]99;i=0:p=close;\x1b\\"));
    assert!(valid_reply("\x1b]99;i=q:p=alive;one,two\x1b\\"));
}

#[cfg(unix)]
#[test]
#[cfg(any(feature = "pty-portable", feature = "pty-alacritty"))]
#[ignore = "real PTY sends OSC 99 and checks the bytes returned over the same channel"]
fn real_pty_acknowledges_exact_button_response_without_a_newline() {
    use crate::{SpawnOptions, profiles::Profile};
    use std::time::{Duration, Instant};
    let tmp = tempfile::tempdir().unwrap();
    let script = r#"stty raw -echo
printf '\033]99;i=job:a=report:d=0;Test\007\033]99;i=job:p=buttons;Done\033\\'
IFS= read -r -N 14 response
printf '%s' "$response" > receipt
"#;
    let profile = Profile {
        name: "Notification test".into(),
        path: "/bin/bash".into(),
        args: vec![
            "--noprofile".into(),
            "--norc".into(),
            "-c".into(),
            script.into(),
        ],
        env: Default::default(),
        icon: None,
        color: None,
        override_name: false,
        configured: false,
    };
    let term = Terminal::spawn_with_options(
        tmp.path(),
        8,
        72,
        |_| {},
        SpawnOptions {
            profile: Some(profile),
            shell_integration: false,
            notifications: true,
            fixture: true,
            ..Default::default()
        },
    )
    .unwrap();
    let start = Instant::now();
    let mut parts = vec![];
    while parts.len() < 2 {
        parts.extend(term.take_notifications().unwrap());
        assert!(start.elapsed() < Duration::from_secs(10), "{parts:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(parts, ["i=job:a=report:d=0;Test", "i=job:p=buttons;Done"]);
    let response = "\x1b]99;i=job;1\x1b\\";
    assert_eq!(response.len(), 14);
    assert!(term.notification_reply("forbidden\n").is_err());
    term.notification_reply(response).unwrap();
    while std::fs::read(tmp.path().join("receipt")).ok().as_deref() != Some(response.as_bytes()) {
        assert!(start.elapsed() < Duration::from_secs(12));
        std::thread::sleep(Duration::from_millis(10));
    }
}
