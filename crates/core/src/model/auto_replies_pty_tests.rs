//! A real child consumes replies as data, never as shell commands. A file
//! barrier separates the first prompt into distinct PTY reads without sleeps
//! in the test or assumptions about how quickly the reader thread runs.
use crate::{Event, SpawnOptions, Terminal, auto_replies::Rules, profiles::Profile};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[cfg(unix)]
fn program() -> (PathBuf, Vec<String>) {
    let bash = ["/bin/bash", "/usr/bin/bash", "/usr/local/bin/bash"]
        .into_iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
        .expect("installed Bash");
    let script = r#"
        printf GLITTY_
        while [[ ! -f release ]]; do sleep 0.02; done
        printf 'ASK?\n'
        IFS= read -r first
        printf '\nFIRST_%s\n' "$first"
        IFS= read -r next
        printf '\nGATE_%s\nGLITTY_ASK?GLITTY_ASK?GLITTY_ASK?\n' "$next"
        IFS= read -r second
        printf '\nSECOND_%s\n' "$second"
        IFS= read -r stop
        printf '\nSTOP_%s\nGLITTY_ASK?\nDISABLED_READY\n' "$stop"
        IFS= read -r last
        printf '\nLAST_%s\n' "$last"
        IFS= read -r hold
    "#;
    (
        bash,
        vec![
            "--noprofile".into(),
            "--norc".into(),
            "-c".into(),
            script.into(),
        ],
    )
}

#[cfg(windows)]
fn program() -> (PathBuf, Vec<String>) {
    let path = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    // ConPTY can insert cursor controls on a repaint. Include an intact
    // second occurrence as well, so the two occurrences must share a limit.
    let script = concat!(
        "[Console]::Write('GLITTY_');",
        "while (!(Test-Path -LiteralPath release)) { Start-Sleep -Milliseconds 20 };",
        "[Console]::WriteLine('ASK?GLITTY_ASK?');",
        "$first=[Console]::ReadLine();[Console]::WriteLine();[Console]::WriteLine('FIRST_'+$first);",
        "$next=[Console]::ReadLine();[Console]::WriteLine();[Console]::WriteLine('GATE_'+$next);",
        "[Console]::WriteLine('GLITTY_ASK?GLITTY_ASK?GLITTY_ASK?');",
        "$second=[Console]::ReadLine();[Console]::WriteLine();[Console]::WriteLine('SECOND_'+$second);",
        "$stop=[Console]::ReadLine();[Console]::WriteLine();[Console]::WriteLine('STOP_'+$stop);",
        "[Console]::WriteLine('GLITTY_ASK?');[Console]::WriteLine('DISABLED_READY');",
        "$last=[Console]::ReadLine();[Console]::WriteLine();[Console]::WriteLine('LAST_'+$last);",
        "$null=[Console]::ReadLine()",
    );
    (
        path,
        vec![
            "-NoLogo".into(),
            "-NoProfile".into(),
            "-Command".into(),
            script.into(),
        ],
    )
}

fn profile(root: &Path) -> Profile {
    let (path, args) = program();
    let mut env = BTreeMap::new();
    for key in ["HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA"] {
        env.insert(key.into(), Some(root.to_str().unwrap().into()));
    }
    for key in ["ENV", "BASH_ENV", "PROMPT_COMMAND", "HISTFILE"] {
        env.insert(key.into(), None);
    }
    Profile {
        name: "Auto reply fixture".into(),
        path,
        args,
        env,
        icon: None,
        color: None,
        override_name: false,
        configured: false,
    }
}

fn wait(term: &Terminal, expected: &[&str]) {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        let frame = term.frame();
        let lines: Vec<String> = frame
            .lines
            .iter()
            .map(|line| line.iter().map(|part| part.text.as_str()).collect())
            .collect();
        if expected
            .iter()
            .all(|&s| lines.iter().any(|line| line.trim() == s))
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "expected {expected:?}, got {lines:?}"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

#[test]
#[ignore = "starts Windows PowerShell on ConPTY or Bash on a Unix PTY"]
fn child_reads_a_single_return_terminated_reply_per_burst_and_honors_live_changes() {
    let root = tempfile::tempdir().unwrap();
    let rules = |reply: &str| {
        Rules::from_setting(Some(&serde_json::json!({"GLITTY_ASK?": reply}))).unwrap()
    };
    let (tx, exit) = std::sync::mpsc::channel();
    let term = Terminal::spawn_with_options(
        root.path(),
        32,
        120,
        move |event| {
            if let Event::Exit(status) = event {
                let _ = tx.send(status);
            }
        },
        SpawnOptions {
            replay: None,
            profile: Some(profile(root.path())),
            fixture: true,
            shell_integration: true,
            notifications: false,
            palette: Default::default(),
            auto_replies: rules("alpha\r"),
            scrollback: Default::default(),
            interaction: Default::default(),
        },
    )
    .unwrap();
    wait(&term, &["GLITTY_"]);
    assert_eq!(term.auto_replies(), rules("alpha\r"));
    fs::write(root.path().join("release"), b"").unwrap();
    wait(&term, &["FIRST_alpha"]);

    // The second read must be our explicit gate, not a second auto reply.
    term.set_auto_replies(rules("beta\r")).unwrap();
    assert_eq!(term.auto_replies(), rules("beta\r"));
    term.write(b"next\r").unwrap();
    wait(&term, &["GATE_next", "SECOND_beta"]);

    // Same check for the three adjacent matches. After disabling, a fresh
    // occurrence cannot fill the last read ahead of our explicit answer.
    term.set_auto_replies(Rules::default()).unwrap();
    assert_eq!(term.auto_replies(), Rules::default());
    term.write(b"stop\r").unwrap();
    wait(&term, &["STOP_stop", "DISABLED_READY"]);
    term.write(b"manual\r").unwrap();
    wait(&term, &["LAST_manual"]);
    term.write(b"finish\r").unwrap();
    let status = exit.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(status.ends_with("exited with code 0"), "{status}");
    assert!(term.set_auto_replies(rules("late\r")).is_err());
    term.close().recv_timeout(Duration::from_secs(10)).unwrap();
}
