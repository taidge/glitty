//! Optional native Zsh and Fish fixtures. A requested executable is mandatory,
//! while a host without the optional shell can still run the rest of the suite.
use crate::{Directory, Event, Frame, Terminal, profiles::Profile};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Shell {
    Zsh,
    Fish,
}

impl Shell {
    fn program(self) -> Option<PathBuf> {
        let (name, key) = match self {
            Self::Zsh => ("zsh", "GLITTY_TEST_ZSH"),
            Self::Fish => ("fish", "GLITTY_TEST_FISH"),
        };
        let executable = |p: &Path| {
            p.is_absolute()
                && p.metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        };
        if let Some(value) = std::env::var_os(key) {
            let path = PathBuf::from(value);
            assert!(
                executable(&path),
                "{key} is not an absolute executable: {path:?}"
            );
            return Some(path);
        }
        let path = std::env::var_os("PATH").unwrap_or_default();
        let found = ["/bin", "/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"]
            .into_iter()
            .map(PathBuf::from)
            .chain(std::env::split_paths(&path))
            .map(|dir| dir.join(name))
            .find(|path| executable(path));
        if found.is_none() {
            eprintln!(
                "Skipping {name} PTY fixture: install {name} or set {key} to its absolute path"
            );
        }
        found
    }

    fn prompt(self) -> &'static str {
        match self {
            Self::Zsh => "Z_READY>",
            Self::Fish => "MODE:F_READY[",
        }
    }
}

// The original ZDOTDIR must be visible in each user startup file, including
// the login files. A skipped, duplicated or misordered file changes the trace.
fn zsh_files(dot: &Path) -> Vec<(PathBuf, String)> {
    let files = [
        (
            ".zshenv",
            "E",
            r#"
if [[ -n $GLITTY_TEST_ZSH_MODULES ]]; then
    module_path=("$GLITTY_TEST_ZSH_MODULES" $module_path)
fi
HISTFILE=/dev/null
SAVEHIST=0
"#,
        ),
        (".zprofile", "P", ""),
        (
            ".zshrc",
            "R",
            r#"
PROMPT='Z_READY> '
RPROMPT=''
PROMPT_EOL_MARK=''
precmd() { saved_code=$?; }
"#,
        ),
        (".zlogin", "L", ""),
    ];
    files.into_iter().map(|(file, letter, contents)| {
        let text = format!(
            "{contents}\nif [[ $ZDOTDIR == \"$FIXTURE_DOT\" ]]; then fixture_trace+={letter}; else fixture_trace+=WRONG; fi\n"
        );
        (dot.join(file), text)
    }).collect()
}

const FISH_CONFIG: &str = r#"
set -g fish_greeting ''
if status is-login
    set -g fixture_trace LOGIN
    set -g fish_color_autosuggestion 555
else
    set -g fixture_trace INTERACTIVE
end
if set -q fish_private_mode
    set fixture_trace "$fixture_trace"_PRIVATE
end
function fish_mode_prompt
    printf 'MODE:'
end
function fish_prompt
    printf 'F_READY[%s]> ' $status
end
"#;

struct Fixture {
    shell: Shell,
    term: Terminal,
    exit: mpsc::Receiver<String>,
    root: PathBuf,
    originals: Vec<(PathBuf, String)>,
    _tmp: tempfile::TempDir,
}

impl Fixture {
    fn start(shell: Shell, login: bool, enabled: bool) -> Option<Self> {
        Self::start_with_config(shell, login, enabled, FISH_CONFIG)
    }

    fn start_with_config(
        shell: Shell,
        login: bool,
        enabled: bool,
        fish_config: &str,
    ) -> Option<Self> {
        let program = shell.program()?;
        let tmp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        let root = base.join("work tree");
        let home = base.join("test home");
        let dot = home.join("owner's dot files");
        let config = home.join("xdg config");
        fs::create_dir_all(root.join("next dir;part")).unwrap();
        fs::create_dir_all(&dot).unwrap();
        fs::create_dir_all(config.join("fish")).unwrap();
        let originals = match shell {
            Shell::Zsh => zsh_files(&dot),
            Shell::Fish => vec![(config.join("fish/config.fish"), fish_config.to_owned())],
        };
        for (file, contents) in &originals {
            fs::write(file, contents).unwrap();
        }

        let mut env = BTreeMap::new();
        for key in [
            "ENV",
            "CDPATH",
            "BASH_ENV",
            "PROMPT_COMMAND",
            "PS1",
            "fixture_trace",
            "GLITTY_ZSH_FIXTURE",
            "GLITTY_ORIGINAL_ZDOTDIR",
            "fish_private_mode",
            "fish_history",
        ] {
            env.insert(key.to_owned(), None);
        }
        for (key, path) in [
            ("HOME", home.clone()),
            ("ZDOTDIR", dot.clone()),
            ("FIXTURE_DOT", dot),
            ("XDG_CONFIG_HOME", config),
            ("XDG_STATE_HOME", home.join("state")),
            ("XDG_CACHE_HOME", home.join("cache")),
            ("XDG_DATA_HOME", home.join("data")),
        ] {
            fs::create_dir_all(&path).unwrap();
            env.insert(key.to_owned(), Some(path.to_str().unwrap().to_owned()));
        }
        env.insert("GLITTY_SHELL_INTEGRATION".into(), Some("1".into()));
        env.insert("HISTFILE".into(), Some("/dev/null".into()));
        let profile = Profile {
            name: format!("{shell:?} PTY fixture"),
            path: program,
            args: if login {
                vec!["-l".into(), "-i".into()]
            } else {
                vec!["-i".into()]
            },
            env,
            icon: None,
            color: None,
            override_name: false,
            configured: false,
        };
        let (tx, exit) = mpsc::channel();
        let term = Terminal::spawn_configured(
            &root,
            24,
            140,
            move |event| {
                if let Event::Exit(message) = event {
                    let _ = tx.send(message);
                }
            },
            Some(profile),
            true,
            enabled,
        )
        .unwrap();
        Some(Self {
            shell,
            term,
            exit,
            root,
            originals,
            _tmp: tmp,
        })
    }

    fn wait(&self, reason: &str, ready: impl Fn(&Frame) -> bool) -> Frame {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut stable = None;
        loop {
            let frame = self.term.frame();
            let revision = ready(&frame).then_some(frame.revision);
            if revision.is_some() && revision == stable {
                return frame;
            }
            stable = revision;
            if let Ok(message) = self.exit.try_recv() {
                panic!("{:?} exited before {reason}: {message}", self.shell);
            }
            assert!(
                Instant::now() < deadline,
                "{:?} waiting for {reason}, marks {:?}, directory {:?}, screen {:?}",
                self.shell,
                frame.marks,
                self.term.directory(),
                lines(&frame).collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn cwd(&self, expected: &Path) -> bool {
        matches!(self.term.directory(), Directory::Local(path)
            if fs::canonicalize(path.as_path()).is_ok_and(|actual| actual == expected))
    }

    fn run(&self, command: &str, status: i32, output: &str) -> Frame {
        self.submit(command, command, status, output)
    }

    fn submit(&self, command: &str, remaining: &str, status: i32, output: &str) -> Frame {
        let start = self.term.frame().marks.last().unwrap().row;
        self.term
            .write(format!("{remaining}\r").as_bytes())
            .unwrap();
        let frame = self.wait(command, |f| {
            f.marks.iter().any(|m| m.row == start && m.exit.is_some())
                && f.marks
                    .last()
                    .is_some_and(|m| m.row > start && m.command.is_some() && m.end.is_none())
        });
        let mut buffer = self.term.source().capture();
        let entries = buffer.recent_commands();
        let entry = entries
            .first()
            .expect("a completed command between prompt marks");
        assert_eq!(entry.row, start);
        assert_eq!(entry.command, command);
        assert_eq!(entry.exit, Some(status));
        assert!(!entry.running);
        assert_eq!(buffer.command_output(entry).trim(), output);
        frame
    }

    fn complete_echo(&self) {
        use crate::completion::{Item, Kind};
        self.term.write(b"ec").unwrap();
        let editable = |text: &str| {
            self.wait(text, |frame| {
                self.term.completion_prompt().is_some_and(|p| {
                    p.revision == frame.revision && p.text == text && p.cursor == text.len()
                })
            });
            self.term.completion_prompt().unwrap()
        };
        let before = editable("ec");
        let item = Item {
            label: "echo".into(),
            insert: "echo".into(),
            kind: Kind::Command,
            detail: String::new(),
            replace: 0..2,
        };
        self.term
            .accept_completion(&before, &item, false, false)
            .unwrap();
        editable("echo");
        assert!(
            self.term
                .accept_completion(&before, &item, false, true)
                .is_err()
        );
        self.submit("echo 'ACCEPT_'OK", " 'ACCEPT_'OK", 0, "ACCEPT_OK");
    }

    fn finish(self) {
        self.term.write(b"exit 0\r").unwrap();
        let exit = self.exit.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(exit.ends_with("exited with code 0"), "{exit}");
        self.term
            .close()
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
        for (path, original) in self.originals {
            assert_eq!(fs::read_to_string(path).unwrap(), original);
        }
    }
}

fn lines(frame: &Frame) -> impl Iterator<Item = String> + '_ {
    frame
        .lines
        .iter()
        .map(|line| line.iter().map(|s| s.text.as_str()).collect())
}

fn integrated(shell: Shell, login: bool, trace: &str) {
    let Some(fixture) = Fixture::start(shell, login, true) else {
        return;
    };
    fixture.wait("initial editable prompt", |frame| {
        lines(frame).any(|line| line.contains(shell.prompt()))
            && fixture.cwd(&fixture.root)
            && fixture
                .term
                .completion_prompt()
                .is_some_and(|p| p.text.is_empty() && p.cursor == 0)
    });
    fixture.run(r#"printf 'INIT_%s\n' "$fixture_trace""#, 0, trace);
    fixture.run("cd 'next dir;part'", 0, "");
    assert!(fixture.cwd(&fixture.root.join("next dir;part")));
    let failed = fixture.run("false", 1, "");
    match shell {
        Shell::Zsh => {
            fixture.run(r#"printf 'STATUS_%s\n' "$saved_code""#, 0, "STATUS_1");
            fixture.run(r#"[[ $ZDOTDIR == "$FIXTURE_DOT" ]]"#, 0, "");
        }
        Shell::Fish => {
            assert!(lines(&failed).any(|s| s.contains("MODE:F_READY[1]>")));
            fixture.run(r#"printf 'STATUS_%s\n' "$status""#, 0, "STATUS_1");
            fixture.run("set -q fish_color_autosuggestion", 0, "");
            if login {
                fixture.run(
                    r#"printf 'THEME_%s\n' "$fish_color_autosuggestion""#,
                    0,
                    "THEME_555",
                );
            }
        }
    }
    fixture.complete_echo();
    fixture.finish();
}

fn plain(shell: Shell, trace: &str) {
    let Some(fixture) = Fixture::start(shell, false, false) else {
        return;
    };
    fixture.wait("unmodified prompt", |f| {
        lines(f).any(|line| line.contains(shell.prompt()))
    });
    // Require the actual printf output and a second prompt, not command echo.
    fixture
        .term
        .write(b"printf 'PLAIN_%s\\n' \"$fixture_trace\"\r")
        .unwrap();
    let frame = fixture.wait("output without integration", |f| {
        let mut text = lines(f);
        text.any(|line| line.trim() == trace) && text.any(|line| line.contains(shell.prompt()))
    });
    assert!(frame.marks.is_empty());
    assert!(fixture.term.completion_prompt().is_none());
    assert!(fixture.term.source().capture().recent_commands().is_empty());
    fixture.finish();
}

#[test]
#[ignore = "requires Zsh on a native Unix PTY"]
fn zsh_interactive_forwards_zshenv_and_zshrc() {
    integrated(Shell::Zsh, false, "INIT_ER");
}

#[test]
#[ignore = "requires Zsh on a native Unix PTY"]
fn zsh_login_preserves_all_four_user_files_in_order() {
    integrated(Shell::Zsh, true, "INIT_EPRL");
}

#[test]
#[ignore = "requires Zsh on a native Unix PTY"]
fn disabled_zsh_keeps_the_users_prompt_without_command_markers() {
    plain(Shell::Zsh, "PLAIN_ER");
}

#[test]
#[ignore = "requires Fish on a native Unix PTY"]
fn fish_interactive_retains_user_prompt_and_excludes_it_from_history() {
    integrated(Shell::Fish, false, "INIT_INTERACTIVE_PRIVATE");
}

#[test]
#[ignore = "requires Fish on a native Unix PTY"]
fn fish_login_retains_login_flag_and_mode_prompt() {
    integrated(Shell::Fish, true, "INIT_LOGIN_PRIVATE");
}

#[test]
#[ignore = "requires Fish on a native Unix PTY"]
fn disabled_fish_keeps_the_users_prompt_without_command_markers() {
    plain(Shell::Fish, "PLAIN_INTERACTIVE");
}

#[test]
#[ignore = "requires Fish on a native Unix PTY"]
fn fish_without_shared_prompt_functions_keeps_an_editable_prompt() {
    let config = r#"
set -g fish_greeting ''
set -g fish_function_path
functions --erase fish_prompt
"#;
    let Some(fixture) = Fixture::start_with_config(Shell::Fish, false, true, config) else {
        return;
    };
    let first = fixture.wait("Fish fallback prompt", |frame| {
        lines(frame).any(|s| s.contains("work tree >"))
            && fixture
                .term
                .completion_prompt()
                .is_some_and(|p| p.text.is_empty())
    });
    assert!(!lines(&first).any(|s| s.contains("does not exist")));
    fixture.complete_echo();
    fixture.finish();
}
