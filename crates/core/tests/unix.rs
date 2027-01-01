#![cfg(unix)]
use glitty_core::{Command, Geometry, Session};
use std::{
    thread,
    time::{Duration, Instant},
};

fn spawn(script: &str) -> Session {
    let cmd = Command {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script.into()],
        cwd: std::env::current_dir().unwrap(),
    };
    Session::spawn(&cmd, Geometry::new(72, 10, 9., 18.), || {}).unwrap()
}

fn wait(s: &mut Session, needle: &str, exited: bool) {
    let start = Instant::now();
    loop {
        s.poll();
        let text = glitty_core::visible_text(&s.snapshot());
        if text.contains(needle) && s.exited() == exited {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "expected {needle:?}, exited={}, screen={text:?}",
            s.exited()
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn unix_shell_input_resize_and_exit() {
    let mut s = spawn(
        r#"printf '\033]7;file:///tmp\007\033]133;A\007ready\n'; read -r value; printf 'result=%s ' "$value"; stty size; printf '\033]133;D;17\007'"#,
    );
    wait(&mut s, "ready", false);
    assert_eq!(s.directory().unwrap(), std::path::Path::new("/tmp"));
    s.resize(Geometry::new(85, 13, 9., 18.));
    s.input("中文\r".into());
    wait(&mut s, "result=中文 13 85", true);
    assert_eq!(s.exit_status(), Some(17));
}
#[test]
fn unix_concurrent_short_lived_children_drain_tail() {
    let mut sessions: Vec<_> = (0..4)
        .map(|i| spawn(&format!("printf 'tail-{i}'")))
        .collect();
    for (i, s) in sessions.iter_mut().enumerate() {
        wait(s, &format!("tail-{i}"), true);
    }
}

#[test]
fn unix_png_and_negotiated_keyboard_round_trip() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let mut bytes = Vec::new();
    let mut png = png::Encoder::new(&mut bytes, 1, 1).write_header().unwrap();
    png.write_image_data(&[20]).unwrap();
    png.finish().unwrap();
    // BSD and GNU od use different padding between hex bytes.
    let script = format!(
        r#"stty raw -echo; printf '\033]1337;File=inline=1:{}\007\033[>1uREADY'; od -An -tx1 -N 7 | tr -s ' '; printf '\033[<u'"#,
        STANDARD.encode(bytes)
    );
    let cmd = Command {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script],
        cwd: std::env::current_dir().unwrap(),
    };
    let mut s = Session::spawn_with(
        &cmd,
        Geometry::new(72, 10, 9., 18.),
        glitty_core::SessionOptions {
            image_preview: true,
            ..Default::default()
        },
        || {},
    )
    .unwrap();
    wait(&mut s, "READY", false);
    assert!(s.preview().is_some());
    s.key("c", true, false, false);
    wait(&mut s, "1b 5b 39 39 3b 35 75", true);
}
