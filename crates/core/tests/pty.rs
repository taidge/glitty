#![cfg(windows)]

use glitty_core::{Command, Geometry, Session};
use std::{
    thread,
    time::{Duration, Instant},
};

fn wait_for(session: &mut Session, needle: &str) {
    let start = Instant::now();
    loop {
        session.poll();
        let frame = session
            .snapshot()
            .into_iter()
            .map(|r| r.text)
            .collect::<String>();
        if frame.contains(needle) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(12),
            "waiting for {needle:?}, got {frame:?}"
        );
        thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn conpty_input_resize_history_and_exit() {
    let script = r#"
        Write-Host 'PTY_READY'
        $line=[Console]::ReadLine()
        1..24 | ForEach-Object { Write-Host "line-$_" }
        Write-Host "received=$line width=$([Console]::WindowWidth)"
        [Console]::ReadLine() | Out-Null
    "#;
    let cmd = Command {
        program: "powershell.exe".into(),
        args: vec!["-NoProfile".into(), "-Command".into(), script.into()],
        cwd: std::env::current_dir().unwrap(),
    };
    let mut session = Session::spawn(&cmd, Geometry::new(80, 10, 9., 20.), || {}).unwrap();
    wait_for(&mut session, "PTY_READY");
    session.select(0, 0, false, 1);
    session.select(8, 0, true, 0);
    assert_eq!(session.selected().as_deref(), Some("PTY_READY"));
    session.resize(Geometry::new(96, 12, 9., 20.));
    session.input("glitty\r".into());
    wait_for(&mut session, "received=glitty width=96");
    session.scroll(6);
    assert!(session.offset() > 0);
    session.key("Enter", false, false, false);
    assert_eq!(session.offset(), 0);
    let start = Instant::now();
    while !session.exited() {
        assert!(
            start.elapsed() < Duration::from_secs(6),
            "child did not exit"
        );
        session.poll();
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn concurrent_sessions_keep_output_separate() {
    let cmd = Command {
        program: "powershell.exe".into(),
        args: vec![
            "-NoProfile".into(), "-Command".into(),
            "Write-Host READY; $v=[Console]::ReadLine(); Write-Host ('reply='+$v); [Console]::ReadLine() | Out-Null".into(),
        ],
        cwd: std::env::current_dir().unwrap(),
    };
    let g = Geometry::new(90, 20, 9., 20.);
    let mut first = Session::spawn(&cmd, g, || {}).unwrap();
    let mut second = Session::spawn(&cmd, g, || {}).unwrap();
    wait_for(&mut first, "READY");
    wait_for(&mut second, "READY");
    first.input("first\r".into());
    second.input("second\r".into());
    wait_for(&mut second, "reply=second");
    wait_for(&mut first, "reply=first");
    assert!(!first.snapshot().iter().any(|r| r.text.contains("second")));
    drop(first);
    second.input("still-here\r".into());
    wait_for(&mut second, "still-here");
}

#[test]
fn output_survives_fast_exit_and_resize() {
    let cmd = Command {
        program: "cmd.exe".into(),
        args: vec![
            "/D".into(),
            "/C".into(),
            "echo".into(),
            "GLITTY_RENDER_OK".into(),
        ],
        cwd: std::env::current_dir().unwrap(),
    };
    for immediate in [false, true].into_iter().cycle().take(8) {
        let mut s = Session::spawn(&cmd, Geometry::new(100, 30, 9., 21.), || {}).unwrap();
        if immediate {
            s.resize(Geometry::new(48, 30, 9., 21.));
        }
        let start = Instant::now();
        while !s.exited() {
            assert!(start.elapsed() < Duration::from_secs(5));
            s.poll();
            thread::sleep(Duration::from_millis(10));
        }
        let visible = |s: &Session| {
            s.snapshot()
                .iter()
                .any(|r| r.text.contains("GLITTY_RENDER_OK"))
        };
        assert!(visible(&s), "before resize, immediate={immediate}");
        s.resize(Geometry::new(60, 25, 9., 21.));
        assert!(visible(&s), "after resize, immediate={immediate}");
    }
}

#[test]
fn shell_reports_local_directory_and_status() {
    let fallback = std::env::current_dir().unwrap();
    let dir = std::env::temp_dir().join(format!("glitty 中文 {}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let cmd=Command{program:"powershell.exe".into(),args:vec!["-NoProfile".into(),"-Command".into(),
        r#"$u=([uri]$pwd.Path).AbsoluteUri; $e=[char]27; $b=[char]7; [Console]::Write("$e]7;$u$b$e]133;D;42$b$e]133;A$b"); Write-Host 'REPORTED'; [Console]::ReadLine() | Out-Null"#.into()],cwd:dir.clone()};
    let mut s = Session::spawn(&cmd, Geometry::new(80, 12, 9., 20.), || {}).unwrap();
    wait_for(&mut s, "REPORTED");
    // Windows may shorten TEMP to an 8.3 path while PowerShell reports
    // the long name. Resolve both while the directory still exists.
    let expected = dir.canonicalize().unwrap();
    let reported = s.directory().unwrap().canonicalize().unwrap();
    let status = s.exit_status();
    let child = s.child_directory(&fallback).canonicalize().unwrap();
    s.input("\r".into());
    let start = Instant::now();
    while !s.exited() && start.elapsed() < Duration::from_secs(3) {
        s.poll();
        thread::sleep(Duration::from_millis(10));
    }
    std::fs::remove_dir(&dir).unwrap();
    assert_eq!(s.child_directory(&fallback), fallback);
    drop(s);
    assert_eq!(status, Some(42));
    assert_eq!(reported, expected);
    assert_eq!(child, expected);
}

#[test]
fn powershell_hook_follows_location_and_feeds_a_child_session() {
    let base = std::env::current_dir().unwrap();
    let hook = base.join("integrations/glitty.ps1").canonicalize().unwrap();
    let mut cmd = Command {
        program: "powershell.exe".into(),
        args: vec![
            "-NoProfile".into(),
            "-Command".into(),
            format!(
                ". '{}'; Set-Location -LiteralPath 'src'; Write-Host (prompt); Write-Host 'HOOK_READY'; [Console]::ReadLine() | Out-Null",
                hook.to_string_lossy()
                    .trim_start_matches(r"\\?\")
                    .replace('\'', "''")
            ),
        ],
        cwd: base.clone(),
    };
    let size = Geometry::new(120, 12, 8., 18.);
    let mut parent = Session::spawn(&cmd, size, || {}).unwrap();
    wait_for(&mut parent, "HOOK_READY");
    cmd.cwd = parent.child_directory(&base);
    assert_eq!(cmd.cwd, base.join("src"));
    cmd.args[2] = "Write-Host ('child-dir='+$pwd.Path); [Console]::ReadLine() | Out-Null".into();
    let mut child = Session::spawn(&cmd, size, || {}).unwrap();
    wait_for(&mut child, &format!("child-dir={}", cmd.cwd.display()));
}

#[test]
fn conpty_png_preview() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let mut bytes = vec![];
    let mut png = png::Encoder::new(&mut bytes, 1, 1).write_header().unwrap();
    png.write_image_data(&[20]).unwrap();
    png.finish().unwrap();
    let script = format!(
        r#"$e=[char]27; $b=[char]7; [Console]::Write("$e]1337;File=inline=1:{}$b"); Write-Host READY; [Console]::ReadLine() | Out-Null"#,
        STANDARD.encode(bytes)
    );
    let cmd = Command {
        program: "powershell.exe".into(),
        args: vec!["-NoProfile".into(), "-Command".into(), script],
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
    wait_for(&mut s, "READY");
    assert!(s.preview().is_some());
    s.configure(Default::default());
    assert!(!s.has_image());
}

#[test]
fn alacritty_driver_automatic_shell_integration_emits_marks_and_cwd() {
    use glitty_core::{Driver, default_shell};
    let temp = tempfile::tempdir().unwrap();
    let sub = temp.path().join("child");
    let roaming = temp.path().join("roaming");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::create_dir_all(&roaming).unwrap();
    let mut session = Session::builder(default_shell())
        .args(["-NoLogo", "-NoProfile"])
        .cwd(temp.path())
        .driver(Driver::Alacritty)
        .shell_integration(true)
        .env("GLITTY_SHELL_INTEGRATION", "1")
        .env("USERPROFILE", temp.path().to_str().unwrap())
        .env("APPDATA", roaming.to_str().unwrap())
        .geometry(Geometry::new(120, 20, 8., 18.))
        .spawn()
        .unwrap();
    wait_for(&mut session, ">");
    session.input("Set-Location -LiteralPath child; Write-Output ('AUTO-' + 'HOOK')\r".into());
    wait_for(&mut session, "AUTO-HOOK");
    let deadline = Instant::now() + Duration::from_secs(8);
    while session.last_command_output().as_deref() != Ok("AUTO-HOOK") {
        assert!(
            Instant::now() < deadline,
            "expected marked output, got {:?}",
            session.last_command_output()
        );
        session.poll();
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        session.directory().unwrap().canonicalize().unwrap(),
        sub.canonicalize().unwrap()
    );
    assert_eq!(session.exit_status(), Some(0));
    session
        .close()
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
}
