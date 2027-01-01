//! Tests for the complete chain from profile launch through the real Bash
//! line editor to the terminal grid. No simulated OSC sequences are sent.
use crate::{
    Directory, Event, Frame, Terminal,
    completion::{Item, Kind, Prompt},
    profiles::Profile,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

fn bash() -> PathBuf {
    #[cfg(windows)]
    let path = PathBuf::from(std::env::var_os("ProgramFiles").unwrap()).join(r"Git\bin\bash.exe");
    #[cfg(unix)]
    let path = [
        "/bin/bash",
        "/usr/bin/bash",
        "/usr/local/bin/bash",
        "/opt/homebrew/bin/bash",
    ]
    .into_iter()
    .map(PathBuf::from)
    .find(|p| p.is_file())
    .expect("installed Bash");
    assert!(path.is_file(), "Bash not found at {path:?}");
    path
}

const RC: &str = "fixture_trace+=R\nPS1='RC_READY> '\nPROMPT_COMMAND='saved_code=$?'\n";
const LOGIN: &str = "fixture_trace+=L\nPS1='LOGIN_READY> '\nPROMPT_COMMAND='saved_code=$?'\nfixture_status() { return 23; }\n";

struct Shell {
    term: Terminal,
    exit: mpsc::Receiver<String>,
    root: PathBuf,
    home: PathBuf,
    login: &'static str,
    _tmp: tempfile::TempDir,
}

impl Shell {
    fn start(args: &[&str], enabled: bool) -> Self {
        Self::with_login(args, enabled, LOGIN, true)
    }

    fn with_login(args: &[&str], enabled: bool, login: &'static str, fixture: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work tree");
        let home = tmp.path().join("test home");
        fs::create_dir_all(root.join("next dir;part")).unwrap();
        fs::create_dir(&home).unwrap();
        fs::write(home.join(".bashrc"), RC).unwrap();
        fs::write(home.join(".bash_profile"), login).unwrap();
        for fallback in [".bash_login", ".profile"] {
            fs::write(home.join(fallback), "fixture_trace+=WRONG\n").unwrap();
        }
        fs::write(home.join(".inputrc"), "set editing-mode emacs\n").unwrap();
        let mut env = BTreeMap::new();
        for key in [
            "BASH_ENV",
            "ENV",
            "CDPATH",
            "BASHOPTS",
            "SHELLOPTS",
            "POSIXLY_CORRECT",
            "PROMPT_COMMAND",
            "PS0",
            "PS1",
            "fixture_trace",
        ] {
            env.insert(key.to_owned(), None);
        }
        let local = home.to_str().unwrap().replace('\\', "/");
        env.insert("HOME".into(), Some(local.clone()));
        env.insert("INPUTRC".into(), Some(format!("{local}/.inputrc")));
        env.insert("HISTFILE".into(), Some("/dev/null".into()));
        env.insert("GLITTY_SHELL_INTEGRATION".into(), Some("1".into()));
        env.insert("BASH_SILENCE_DEPRECATION_WARNING".into(), Some("1".into()));
        #[cfg(windows)]
        env.insert(
            "USERPROFILE".into(),
            Some(home.to_str().unwrap().to_owned()),
        );
        let profile = Profile {
            name: "Bash PTY fixture".into(),
            path: bash(),
            args: args.iter().map(|a| a.to_string()).collect(),
            env,
            icon: None,
            color: None,
            override_name: false,
            configured: false,
        };
        let (tx, exit) = mpsc::channel();
        let term = Terminal::spawn_configured(
            &root,
            22,
            132,
            move |event| {
                if let Event::Exit(message) = event {
                    let _ = tx.send(message);
                }
            },
            Some(profile),
            fixture,
            enabled,
        )
        .unwrap();
        Self {
            term,
            exit,
            root,
            home,
            login,
            _tmp: tmp,
        }
    }

    fn wait(&self, reason: &str, ready: impl Fn(&Frame) -> bool) -> Frame {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut stable = None;
        loop {
            let frame = self.term.frame();
            let revision = ready(&frame).then_some(frame.revision);
            if revision.is_some() && stable == revision {
                return frame;
            }
            stable = revision;
            if let Ok(exit) = self.exit.try_recv() {
                panic!("Bash exited before {reason}: {exit}");
            }
            assert!(
                Instant::now() < deadline,
                "waiting for {reason}, marks {:?}, directory {:?}, display {:?}",
                frame.marks,
                self.term.directory(),
                lines(&frame).collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn in_dir(&self, path: &Path) -> bool {
        matches!(self.term.directory(), Directory::Local(actual)
            if fs::canonicalize(actual.as_path()).is_ok_and(|p| p == fs::canonicalize(path).unwrap()))
    }

    fn prompt(&self, expected: &str) -> Prompt {
        self.wait("editable prompt", |frame| {
            self.term.completion_prompt().is_some_and(|p| {
                p.revision == frame.revision && p.text == expected && p.cursor == expected.len()
            })
        });
        self.term.completion_prompt().unwrap()
    }

    fn run(&self, command: &str, code: i32, output: &str) {
        let start = self.term.frame().marks.last().unwrap().row;
        self.term.write(format!("{command}\r").as_bytes()).unwrap();
        self.wait(command, |frame| {
            frame
                .marks
                .iter()
                .any(|mark| mark.row == start && mark.exit.is_some())
                && frame.marks.last().is_some_and(|mark| {
                    mark.row > start && mark.command.is_some() && mark.end.is_none()
                })
        });
        let mut buffer = self.term.source().capture();
        let commands = buffer.recent_commands();
        let latest = commands
            .first()
            .expect("finished command from prompt markers");
        assert_eq!(latest.row, start);
        assert_eq!(latest.command, command);
        assert_eq!(latest.exit, Some(code));
        assert!(!latest.running);
        assert_eq!(buffer.command_output(latest).trim(), output);
    }

    fn close(self) {
        // Let Bash perform its normal history shutdown before checking HOME.
        self.term.write(b"exit 0\r").unwrap();
        let status = self.exit.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(status.ends_with("exited with code 0"), "{status}");
        self.term
            .close()
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
        assert_eq!(fs::read_to_string(self.home.join(".bashrc")).unwrap(), RC);
        assert_eq!(
            fs::read_to_string(self.home.join(".bash_profile")).unwrap(),
            self.login
        );
        assert!(!self.home.join(".bash_history").exists());
    }
}

#[cfg(windows)]
#[test]
#[ignore = "uses the installed Git for Windows login scripts with a private HOME"]
fn git_bash_system_profile_and_dynamic_prompt_survive_real_login() {
    // Load the installed /etc/profile too. Preserve a title OSC and let
    // the user's array of prompt hooks rebuild PS1 after each command.
    const DYNAMIC: &str = r#"
HISTFILE=/dev/null
PS1='INITIAL> '
fixture_status() { return 23; }
fixture_prompt() { PS1='\[\033]0;glitty-test-title\007\]'"LIVE_${saved_code}> "; }
PROMPT_COMMAND=('saved_code=$?' fixture_prompt)
"#;
    let shell = Shell::with_login(&["--login", "-i"], true, DYNAMIC, false);
    shell.wait("Git Bash login", |f| {
        lines(f).any(|s| s.contains("LIVE_"))
            && f.marks
                .last()
                .is_some_and(|m| m.command.is_some() && m.end.is_none())
    });
    assert!(shell.in_dir(&shell.root));
    assert_eq!(
        shell.term.dynamic_title().as_deref(),
        Some("glitty-test-title")
    );
    shell.prompt("");
    shell.run("fixture_status", 23, "");
    shell.wait("dynamic PS1", |f| lines(f).any(|s| s.trim() == "LIVE_23>"));
    shell.run(r"printf 'OK_%s\n' profile", 0, "OK_profile");
    shell.close();
}

fn lines(frame: &Frame) -> impl Iterator<Item = String> + '_ {
    frame
        .lines
        .iter()
        .map(|line| line.iter().map(|s| s.text.as_str()).collect())
}

fn interactive(args: &[&str], prompt: &str, trace: &str) -> Shell {
    let shell = Shell::start(args, true);
    shell.wait("custom prompt and initial directory", |frame| {
        lines(frame).any(|line| line.trim() == prompt)
            && frame
                .marks
                .last()
                .is_some_and(|m| m.command.is_some() && m.end.is_none())
            && shell.in_dir(&shell.root)
    });
    shell.prompt("");
    shell.run(r#"printf 'START_%s\n' "$fixture_trace""#, 0, trace);
    shell
}

#[test]
#[ignore = "starts Git Bash on Windows or Bash on Unix in a private PTY"]
fn interactive_bash_preserves_prompt_status_history_and_completes_live_input() {
    let shell = interactive(&[], "RC_READY>", "START_R");
    shell.run("cd 'next dir;part'", 0, "");
    assert!(shell.in_dir(&shell.root.join("next dir;part")));
    shell.run("false", 1, "");
    shell.run(r#"printf 'STATUS_%s\n' "$saved_code""#, 0, "STATUS_1");

    shell.term.write(b"pr").unwrap();
    let prompt = shell.prompt("pr");
    let item = Item {
        kind: Kind::Command,
        label: "printf".into(),
        detail: "Bash builtin".into(),
        insert: "printf".into(),
        replace: 0..2,
    };
    shell
        .term
        .accept_completion(&prompt, &item, false, false)
        .unwrap();
    shell.prompt("printf");
    assert!(
        shell
            .term
            .accept_completion(&prompt, &item, false, true)
            .is_err()
    );
    // A standalone output marker cannot be satisfied by the echoed command.
    shell.term.write(b" 'DONE_%s\\n' BASH\r").unwrap();
    shell.wait("completed printf", |f| {
        lines(f).any(|line| line.trim() == "DONE_BASH")
            && f.marks
                .last()
                .is_some_and(|m| m.command.is_some() && m.end.is_none())
    });
    let mut buffer = shell.term.source().capture();
    let entries = buffer.recent_commands();
    assert_eq!(entries[0].command, r"printf 'DONE_%s\n' BASH");
    assert_eq!(entries[0].exit, Some(0));
    assert_eq!(buffer.command_output(&entries[0]).trim(), "DONE_BASH");
    assert_eq!(entries[2].command, "false");
    assert_eq!(entries[2].exit, Some(1));
    shell.close();
}

#[test]
#[ignore = "sends reviewed multiline input to a real Bash line editor in an isolated HOME"]
fn multiline_history_inserts_a_draft_and_runs_only_on_explicit_submission() {
    let shell = interactive(&[], "RC_READY>", "START_R");
    let term = &shell.term;
    // Older Readline releases support the protocol but leave it off by default.
    if !term.bracketed_paste() {
        let old = term.prompt_generation();
        term.write(b"bind 'set enable-bracketed-paste on'\r")
            .unwrap();
        shell.wait("Readline configuration", |_| {
            term.prompt_generation() != old
        });
    }
    shell.prompt("");
    let prompt = term.prompt_generation();
    let draft = "printf 'DRAFT_%s\\n' FIRST\nprintf 'DRAFT_%s\\n' SECOND";
    if term.bracketed_paste() {
        term.send_recent_multiline(prompt, draft, false).unwrap();
        let frame = shell.wait("second line in the unsubmitted draft", |f| {
            lines(f).any(|line| line.contains("DRAFT_") && line.contains("SECOND"))
        });
        assert_eq!(term.prompt_generation(), prompt);
        assert!(
            frame
                .marks
                .last()
                .is_some_and(|m| m.executed.is_none() && m.end.is_none())
        );
        assert!(!lines(&frame).any(|line| matches!(line.trim(), "DRAFT_FIRST" | "DRAFT_SECOND")));
        term.write(b"\r").unwrap();
        shell.wait("Return submits both lines of the draft", |f| {
            lines(f).any(|line| line.trim() == "DRAFT_FIRST")
                && lines(f).any(|line| line.trim() == "DRAFT_SECOND")
                && term.prompt_generation() != prompt
        });
        shell.prompt("");
    } else {
        eprintln!("PTY did not advertise bracketed paste, verifying Insert is blocked");
        assert!(term.send_recent_multiline(prompt, draft, false).is_err());
        assert_eq!(term.prompt_generation(), prompt);
    }

    // No separate Return here. Only printf, never its echo, produces these markers.
    let prompt = term.prompt_generation();
    let run = "printf 'RUN_%s\\n' FIRST\nprintf 'RUN_%s\\n' SECOND";
    term.send_recent_multiline(prompt, run, true).unwrap();
    shell.wait("Run executes both reviewed lines", |f| {
        lines(f).any(|line| line.trim() == "RUN_FIRST")
            && lines(f).any(|line| line.trim() == "RUN_SECOND")
            && term.prompt_generation() != prompt
            && f.marks
                .last()
                .is_some_and(|m| m.command.is_some() && m.end.is_none())
    });
    shell.prompt("");
    shell.close();
}

#[test]
#[ignore = "starts login Bash with an isolated home and skips system login scripts"]
fn bash_login_reads_only_the_first_user_profile_and_reports_exit_codes() {
    let shell = interactive(&["--login", "-i"], "LOGIN_READY>", "START_L");
    shell.run("fixture_status", 23, "");
    shell.run(r#"printf 'LOGIN_%s\n' "$saved_code""#, 0, "LOGIN_23");
    shell.close();
}

#[test]
#[ignore = "starts unmodified interactive Bash in an isolated home"]
fn disabled_integration_preserves_real_bash_input_without_synthesizing_history() {
    let shell = Shell::start(&["-i"], false);
    shell.wait("original rc prompt", |f| {
        lines(f).any(|line| line.trim() == "RC_READY>")
    });
    shell
        .term
        .write(b"printf 'PLAIN_%s\\n' \"$fixture_trace\"\r")
        .unwrap();
    let frame = shell.wait("plain Bash output and next prompt", |f| {
        lines(f).any(|line| line.trim() == "PLAIN_R")
            && lines(f).any(|line| line.trim() == "RC_READY>")
    });
    assert!(frame.marks.is_empty());
    assert_eq!(shell.term.directory(), Directory::Launch);
    assert!(shell.term.completion_prompt().is_none());
    assert!(shell.term.source().capture().recent_commands().is_empty());
    shell.close();
}
