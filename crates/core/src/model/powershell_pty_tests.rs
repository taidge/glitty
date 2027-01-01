//! Actual PowerShell hosts on ConPTY and Unix PTYs. All input and terminal
//! replies use the ordinary reader/writer path, including cursor queries.
use crate::{Directory, Event, Frame, Terminal, profiles::Profile};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

const NO_PROFILE: &[&str] = &["-NoLogo", "-NoProfile"];
const CMDLET_FAILURE: &str = "Write-Error 'PTY_ERROR' -ErrorAction SilentlyContinue";
#[cfg(windows)]
const NATIVE_FAILURE: &str = r"& ($env:SystemRoot + '\System32\cmd.exe') /d /c 'exit 19'";
#[cfg(unix)]
const NATIVE_FAILURE: &str = "& /bin/sh -c 'exit 19'";

#[cfg(unix)]
const USER_PROFILE: &str = r#"
$global:FixtureCount = [int]$global:FixtureCount + 1
function global:prompt {
    $global:FixtureOk = $global:?
    'GLITTY_USER> '
}
"#;

#[cfg(windows)]
fn windows_powershell() -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
}

fn pwsh() -> Option<PathBuf> {
    #[cfg(windows)]
    let candidates =
        [PathBuf::from(std::env::var_os("ProgramFiles").unwrap()).join(r"PowerShell\7\pwsh.exe")];
    #[cfg(unix)]
    let candidates = {
        if let Some(value) = std::env::var_os("GLITTY_TEST_PWSH") {
            let path = PathBuf::from(value);
            assert!(
                path.is_absolute() && path.is_file(),
                "invalid GLITTY_TEST_PWSH: {path:?}"
            );
            return Some(path);
        }
        [
            "/usr/bin/pwsh",
            "/usr/local/bin/pwsh",
            "/opt/microsoft/powershell/7/pwsh",
            "/opt/homebrew/bin/pwsh",
        ]
        .map(PathBuf::from)
    };
    let path = candidates.into_iter().find(|p| p.is_file());
    if path.is_none() {
        eprintln!("Skipping optional PowerShell 7 PTY fixture: pwsh not installed");
    }
    path
}

struct Shell {
    term: Terminal,
    exit: mpsc::Receiver<String>,
    root: PathBuf,
    home: PathBuf,
    _temp: tempfile::TempDir,
}

impl Shell {
    fn start(path: PathBuf, args: &[&str], enabled: bool) -> Self {
        #[cfg(windows)]
        assert_eq!(args, NO_PROFILE, "never load Windows account profiles");
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("work tree");
        let home = temp.path().join("test home");
        fs::create_dir_all(root.join("space; child")).unwrap();
        let mut env = BTreeMap::new();
        for (key, location) in [
            ("HOME", home.clone()),
            ("USERPROFILE", home.clone()),
            ("APPDATA", home.join("roaming")),
            ("LOCALAPPDATA", home.join("local")),
            ("XDG_CONFIG_HOME", home.join("config")),
            ("XDG_DATA_HOME", home.join("data")),
            ("XDG_CACHE_HOME", home.join("cache")),
            ("XDG_STATE_HOME", home.join("state")),
            ("DOTNET_CLI_HOME", home.join("dotnet")),
        ] {
            fs::create_dir_all(&location).unwrap();
            env.insert(key.to_owned(), Some(location.to_str().unwrap().to_owned()));
        }
        env.insert("GLITTY_SHELL_INTEGRATION".into(), Some("1".into()));
        env.insert("POWERSHELL_TELEMETRY_OPTOUT".into(), Some("1".into()));
        env.insert("POWERSHELL_UPDATECHECK".into(), Some("Off".into()));
        env.insert(
            "PSModuleAnalysisCachePath".into(),
            Some(home.join("cache/analysis").to_str().unwrap().to_owned()),
        );
        #[cfg(unix)]
        {
            // The same file is deliberately present for -NoProfile cases.
            fs::write(home.join(".profile"), "export GLITTY_LOGIN_PROBE=loaded\n").unwrap();
            let folder = home.join("config/powershell");
            fs::create_dir_all(&folder).unwrap();
            fs::write(
                folder.join("Microsoft.PowerShell_profile.ps1"),
                USER_PROFILE,
            )
            .unwrap();
        }
        let profile = Profile {
            name: "PowerShell PTY fixture".into(),
            path,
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
            36,
            164,
            move |e| {
                if let Event::Exit(status) = e {
                    let _ = tx.send(status);
                }
            },
            Some(profile),
            true,
            enabled,
        )
        .unwrap();
        Self {
            term,
            exit,
            root,
            home,
            _temp: temp,
        }
    }

    fn wait(&self, reason: &str, ready: impl Fn(&Frame) -> bool) -> Frame {
        let deadline = Instant::now() + Duration::from_secs(35);
        let mut stable = None;
        loop {
            let frame = self.term.frame();
            let revision = ready(&frame).then_some(frame.revision);
            if revision.is_some() && revision == stable {
                return frame;
            }
            stable = revision;
            if let Ok(status) = self.exit.try_recv() {
                panic!("{} exited before {reason}: {status}", self.term.title());
            }
            assert!(
                Instant::now() < deadline,
                "{} waiting for {reason}: {:?}, marks {:?}, screen {:?}",
                self.term.title(),
                self.term.directory(),
                frame.marks,
                lines(&frame).collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    fn in_directory(&self, path: &Path) -> bool {
        matches!(self.term.directory(), Directory::Local(dir)
            if fs::canonicalize(dir.as_path()).is_ok_and(|p| p == fs::canonicalize(path).unwrap()))
    }

    fn ready(&self, custom: bool) {
        self.wait("editable PowerShell prompt", |frame| {
            frame
                .marks
                .last()
                .is_some_and(|m| m.command.is_some() && m.end.is_none())
                && self.in_directory(&self.root)
                && lines(frame).any(|line| {
                    if custom {
                        line.trim() == "GLITTY_USER>"
                    } else {
                        default_prompt(&line)
                    }
                })
                && self
                    .term
                    .completion_prompt()
                    .is_some_and(|p| p.text.is_empty() && p.cursor == 0)
        });
    }

    fn run(&self, command: &str, code: i32, output: &str) -> Frame {
        let row = self.term.frame().marks.last().unwrap().row;
        self.term.write(format!("{command}\r").as_bytes()).unwrap();
        let frame = self.wait(command, |f| {
            f.marks.iter().any(|m| m.row == row && m.exit.is_some())
                && f.marks
                    .last()
                    .is_some_and(|m| m.row > row && m.command.is_some() && m.end.is_none())
        });
        let mut buffer = self.term.source().capture();
        let commands = buffer.recent_commands();
        let latest = commands.first().expect("completed PowerShell command");
        // Repeating an identical command must give the latest occurrence.
        assert_eq!(latest.row, row);
        assert_eq!(latest.command, command);
        assert_eq!(latest.exit, Some(code), "{command}");
        assert!(!latest.running);
        assert_eq!(buffer.command_output(latest).trim(), output, "{command}");
        frame
    }

    fn finish(self) {
        self.term.write(b"exit 0\r").unwrap();
        let status = self.exit.recv_timeout(Duration::from_secs(15)).unwrap();
        assert!(status.ends_with("exited with code 0"), "{status}");
        self.term
            .close()
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
        #[cfg(unix)]
        assert_eq!(
            fs::read_to_string(
                self.home
                    .join("config/powershell/Microsoft.PowerShell_profile.ps1")
            )
            .unwrap(),
            USER_PROFILE
        );
        for folder in [
            "data/powershell",
            "roaming/Microsoft/PowerShell",
            "roaming/Microsoft/Windows/PowerShell",
        ] {
            assert!(
                !self
                    .home
                    .join(folder)
                    .join("PSReadLine/ConsoleHost_history.txt")
                    .exists()
            );
        }
    }
}

fn lines(frame: &Frame) -> impl Iterator<Item = String> + '_ {
    frame
        .lines
        .iter()
        .map(|line| line.iter().map(|s| s.text.as_str()).collect())
}

fn default_prompt(line: &str) -> bool {
    line.trim_start().starts_with("PS ") && line.trim_end().ends_with('>')
}

fn integrated(program: PathBuf, version: &str) {
    let shell = Shell::start(program, NO_PROFILE, true);
    shell.ready(false);
    shell.run(
        "Write-Output ('VERSION_' + $PSVersionTable.PSVersion.Major)",
        0,
        version,
    );
    #[cfg(unix)]
    shell.run(
        "Write-Output ('SKIPPED_' + ($null -eq $global:FixtureCount))",
        0,
        "SKIPPED_True",
    );
    shell.run(
        r"Write-Output ('SAVE_' + (PSReadLine\Get-PSReadLineOption).HistorySaveStyle)",
        0,
        "SAVE_SaveNothing",
    );
    shell.run("Set-Location -LiteralPath 'space; child'", 0, "");
    assert!(shell.in_directory(&shell.root.join("space; child")));
    shell.run(CMDLET_FAILURE, 1, "");
    shell.run(NATIVE_FAILURE, 19, "");
    shell.run(NATIVE_FAILURE, 19, "");
    shell.run(CMDLET_FAILURE, 1, "");
    // A cmdlet failure must not borrow or erase the native program's status.
    shell.run(
        "Write-Output ('LAST_' + $global:LASTEXITCODE)",
        0,
        "LAST_19",
    );
    shell.run("Write-Output ('RECOVERED_' + 'OK')", 0, "RECOVERED_OK");
    shell.finish();
}

fn disabled(program: PathBuf) {
    let shell = Shell::start(program, NO_PROFILE, false);
    shell.wait("plain PowerShell prompt", |f| {
        lines(f).any(|s| default_prompt(&s))
    });
    // Split the marker to distinguish real output from an echo of the input.
    shell
        .term
        .write(b"Write-Output ('PLAIN_' + 'READY')\r")
        .unwrap();
    let frame = shell.wait("plain response and next prompt", |f| {
        let mut rows = lines(f);
        rows.any(|s| s.trim() == "PLAIN_READY") && rows.any(|s| default_prompt(&s))
    });
    assert!(frame.marks.is_empty());
    assert!(shell.term.completion_prompt().is_none());
    assert!(shell.term.source().capture().recent_commands().is_empty());
    shell.finish();
}

#[cfg(windows)]
#[test]
#[ignore = "requires Windows PowerShell 5.1 on ConPTY"]
fn windows_powershell_51_integrated() {
    integrated(windows_powershell(), "VERSION_5");
}

#[cfg(windows)]
#[test]
#[ignore = "requires Windows PowerShell 5.1 on ConPTY"]
fn windows_powershell_51_disabled() {
    disabled(windows_powershell());
}

#[test]
#[ignore = "requires PowerShell 7 on ConPTY or a Unix PTY"]
fn powershell_7_integrated() {
    if let Some(program) = pwsh() {
        integrated(program, "VERSION_7");
    }
}

#[test]
#[ignore = "requires PowerShell 7 on ConPTY or a Unix PTY"]
fn powershell_7_disabled() {
    if let Some(program) = pwsh() {
        disabled(program);
    }
}

#[cfg(unix)]
#[test]
#[ignore = "requires Unix pwsh and uses a temporary user profile"]
fn nologo_respects_user_prompt_and_its_success_state() {
    let Some(program) = pwsh() else { return };
    let shell = Shell::start(program, &["-NoLogo"], true);
    shell.ready(true);
    shell.run(
        "Write-Output ('LOADED_' + $global:FixtureCount)",
        0,
        "LOADED_1",
    );
    shell.run(CMDLET_FAILURE, 1, "");
    let state = "Write-Output ('PROMPT_' + $global:FixtureOk)";
    shell.run(state, 0, "PROMPT_False");
    let frame = shell.run(state, 0, "PROMPT_True");
    assert!(lines(&frame).any(|s| s.trim() == "GLITTY_USER>"));
    shell.finish();
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires Linux pwsh and a login shell reading ~/.profile"]
fn login_runs_the_login_shell_and_respects_noprofile() {
    let Some(program) = pwsh() else { return };
    let shell = Shell::start(program, &["-nol", "-login", "-nop"], true);
    shell.ready(false);
    shell.run(
        "Write-Output ('LOGIN_' + $env:GLITTY_LOGIN_PROBE)",
        0,
        "LOGIN_loaded",
    );
    shell.run(
        "Write-Output ('SKIPPED_' + ($null -eq $global:FixtureCount))",
        0,
        "SKIPPED_True",
    );
    shell.finish();
}
