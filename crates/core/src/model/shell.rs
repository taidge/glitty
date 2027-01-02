//! Integration for interactive launches only. PowerShell receives a fixed
//! startup argument. Bash, Zsh and Fish read private session-scoped files.
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    io::{self, Write},
    path::Path,
};
use tempfile::{NamedTempFile, TempPath};

/// Driver-neutral command state shared by the polling Alacritty PTY backend
/// and the blocking portable-pty backend during shell startup configuration.
#[derive(Clone, Debug)]
pub(crate) struct ShellCommand {
    argv: Vec<OsString>,
    base_env: BTreeMap<OsString, OsString>,
    overrides: BTreeMap<OsString, Option<OsString>>,
}

impl ShellCommand {
    pub(crate) fn new(program: impl AsRef<OsStr>) -> Self {
        Self {
            argv: vec![program.as_ref().to_os_string()],
            base_env: std::env::vars_os().collect(),
            overrides: BTreeMap::new(),
        }
    }

    pub(crate) fn from_spec(spec: &crate::LaunchSpec) -> Self {
        let mut cmd = Self::new(&spec.program);
        cmd.args(&spec.args);
        for (name, value) in &spec.env {
            match value {
                Some(val) => cmd.env(name, val),
                None => cmd.env_remove(name),
            }
        }
        cmd
    }

    pub(crate) fn arg(&mut self, arg: impl AsRef<OsStr>) {
        self.argv.push(arg.as_ref().to_os_string());
    }

    pub(crate) fn args(&mut self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) {
        self.argv
            .extend(args.into_iter().map(|a| a.as_ref().to_os_string()));
    }

    #[cfg(test)]
    pub(crate) fn cwd(&mut self, _: impl AsRef<OsStr>) {}

    #[cfg(test)]
    pub(crate) fn env_clear(&mut self) {
        self.base_env.clear();
        self.overrides.clear();
    }

    fn clear_case_variants(&mut self, key: &OsStr) {
        #[cfg(windows)]
        if let Some(target) = key.to_str() {
            self.overrides.retain(|existing, _| {
                existing
                    .to_str()
                    .is_none_or(|k| !k.eq_ignore_ascii_case(target) || existing == key)
            });
        }
        #[cfg(not(windows))]
        let _ = key;
    }

    pub(crate) fn env(&mut self, key: impl AsRef<OsStr>, val: impl AsRef<OsStr>) {
        let key = key.as_ref();
        self.clear_case_variants(key);
        self.overrides
            .insert(key.to_os_string(), Some(val.as_ref().to_os_string()));
    }

    pub(crate) fn env_remove(&mut self, key: impl AsRef<OsStr>) {
        let key = key.as_ref();
        self.clear_case_variants(key);
        self.overrides.insert(key.to_os_string(), None);
    }

    pub(crate) fn get_env(&self, key: &str) -> Option<&OsStr> {
        let os_key = OsStr::new(key);
        if let Some(value) = self.overrides.get(os_key) {
            return value.as_deref();
        }
        #[cfg(windows)]
        if let Some((_, value)) = self
            .overrides
            .iter()
            .find(|(k, _)| k.to_str().is_some_and(|s| s.eq_ignore_ascii_case(key)))
        {
            return value.as_deref();
        }
        if let Some(value) = self.base_env.get(os_key) {
            return Some(value.as_os_str());
        }
        #[cfg(windows)]
        if let Some((_, value)) = self
            .base_env
            .iter()
            .find(|(k, _)| k.to_str().is_some_and(|s| s.eq_ignore_ascii_case(key)))
        {
            return Some(value.as_os_str());
        }
        None
    }

    pub(crate) fn get_argv(&self) -> &Vec<OsString> {
        &self.argv
    }

    pub(crate) fn get_argv_mut(&mut self) -> &mut Vec<OsString> {
        &mut self.argv
    }

    pub(crate) fn overrides(&self) -> &BTreeMap<OsString, Option<OsString>> {
        &self.overrides
    }
}

pub(crate) type CommandBuilder = ShellCommand;

#[cfg(any(unix, test))]
#[path = "unix_shell.rs"]
mod unix_shell;
#[cfg(all(test, unix, feature = "pty-portable"))]
#[path = "unix_shell_pty_tests.rs"]
mod unix_shell_pty_tests;

/// Keep initialization files alive through the PTY session. The shell can
/// still be reading login files after the child process has started.
pub(crate) enum Startup {
    Script(TempPath),
    #[cfg(any(unix, test))]
    Zsh(tempfile::TempDir),
}

impl AsRef<Path> for Startup {
    fn as_ref(&self) -> &Path {
        match self {
            Self::Script(path) => path.as_ref(),
            #[cfg(any(unix, test))]
            Self::Zsh(dir) => dir.path(),
        }
    }
}

#[cfg(test)]
#[path = "bash_launch_tests.rs"]
mod bash_launch_tests;
#[cfg(all(test, feature = "pty-portable"))]
#[path = "bash_pty_tests.rs"]
mod bash_pty_tests;
#[path = "powershell.rs"]
mod powershell;
#[cfg(test)]
#[path = "powershell_pty_tests.rs"]
mod powershell_pty_tests;

const BASH_INIT: &str = include_str!("shell_integration.bash");

pub(crate) fn configure(
    command: &mut CommandBuilder,
    program: &Path,
    fixture: bool,
    shell_integration: bool,
) -> Option<Startup> {
    let integrate = shell_integration && enabled(command);
    if let Some(login) = bash_launch(command, program) {
        if fixture {
            command.env("HISTFILE", "/dev/null");
        }
        if !integrate {
            return None;
        }
        // Do not change argv if we cannot securely create the entire file.
        return install_bash(command, login, fixture, || {
            tempfile::Builder::new()
                .prefix("glitty-bash-")
                .suffix(".bash")
                .tempfile()
        })
        .ok()
        .map(Startup::Script);
    }
    if let Some(launch) = powershell::detect(command, program) {
        launch.configure(command, fixture, integrate);
        return None;
    }
    #[cfg(unix)]
    if integrate {
        return unix_shell::install(command, program, fixture);
    }
    None
}

/// Only replace flags whose interactive startup semantics the script
/// reproduces. In particular, never turn a script or -c into a prompt.
fn bash_launch(command: &CommandBuilder, program: &Path) -> Option<bool> {
    let [exe, args @ ..] = command.get_argv().as_slice() else {
        return None;
    };
    if !program.is_absolute() || program.as_os_str() != exe {
        return None;
    }
    let name = program.file_name()?;
    #[cfg(windows)]
    {
        // The legacy Windows bash.exe launcher and WindowsApps aliases
        // forward to WSL. They cannot read a host --init-file argument.
        if !name.eq_ignore_ascii_case("bash.exe")
            || program.parent()?.file_name().is_some_and(|dir| {
                ["System32", "Sysnative", "SysWOW64", "WindowsApps"]
                    .iter()
                    .any(|system| dir.eq_ignore_ascii_case(system))
            })
        {
            return None;
        }
    }
    #[cfg(not(windows))]
    if name != "bash" {
        return None;
    }
    interactive_flags(args)
}

fn interactive_flags(args: &[std::ffi::OsString]) -> Option<bool> {
    let (mut login, mut interactive) = (false, false);
    for arg in args {
        match arg.to_str()? {
            "-l" | "--login" if !login => login = true,
            "-i" | "--interactive" if !interactive => interactive = true,
            "-il" | "-li" if !login && !interactive => {
                login = true;
                interactive = true;
            }
            _ => return None,
        }
    }
    Some(login)
}

fn install_bash(
    command: &mut CommandBuilder,
    login: bool,
    fixture: bool,
    create: impl FnOnce() -> io::Result<NamedTempFile>,
) -> io::Result<TempPath> {
    let mut file = create()?;
    if !file.path().is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Relative shell init path",
        ));
    }
    writeln!(file, "__glitty_login={}", u8::from(login))?;
    writeln!(file, "__glitty_fixture={}", u8::from(fixture))?;
    // Windows checkouts can use CRLF. Bash requires literal LF here.
    file.write_all(BASH_INIT.replace("\r\n", "\n").as_bytes())?;
    file.flush()?;
    let script = file.into_temp_path();
    #[cfg(windows)]
    let path = script
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Non-Unicode shell init path"))?
        .replace('\\', "/");
    #[cfg(not(windows))]
    let path = script.as_os_str();
    command.get_argv_mut().truncate(1);
    command.arg("--init-file");
    command.arg(path);
    command.arg("-i");
    Ok(script)
}

fn enabled(command: &CommandBuilder) -> bool {
    !command
        .get_env("GLITTY_SHELL_INTEGRATION")
        .is_some_and(|v| {
            matches!(
                v.to_string_lossy().trim().to_ascii_lowercase().as_str(),
                "0" | "off" | "false" | "no"
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eligible(command: &CommandBuilder, program: &Path) -> bool {
        enabled(command) && powershell::detect(command, program).is_some()
    }

    #[test]
    fn integration_is_confined_to_the_default_interactive_launch() {
        let exe =
            std::env::current_dir()
                .unwrap()
                .join(if cfg!(windows) { "pwsh.exe" } else { "pwsh" });
        let mut cmd = CommandBuilder::new(&exe);
        cmd.args(["-NoLogo", "-NoProfile"]);
        cmd.env("GLITTY_SHELL_INTEGRATION", "1");
        assert!(eligible(&cmd, &exe));
        assert!(!eligible(&cmd, Path::new("pwsh.exe")));
        assert!(!eligible(&cmd, &exe.with_file_name("cmd.exe")));
        for flag in ["false", "0", "OFF", "no"] {
            cmd.env("GLITTY_SHELL_INTEGRATION", flag);
            assert!(!eligible(&cmd, &exe));
        }
        cmd.env("GLITTY_SHELL_INTEGRATION", "1");
        cmd.args(["-File", "other.ps1"]);
        assert!(!eligible(&cmd, &exe));
        assert_eq!(cmd.get_argv().len(), 5);
    }

    #[cfg(windows)]
    #[test]
    fn static_initialization_does_not_include_cwd_and_is_not_injected_twice() {
        use powershell::POWERSHELL;
        let exe = Path::new(r"C:\Program Files\PowerShell\7\pwsh.exe");
        let mut cmd = CommandBuilder::new(exe);
        cmd.args(["-NoLogo", "-NoProfile"]);
        cmd.env("GLITTY_SHELL_INTEGRATION", "1");
        cmd.cwd(r"C:\my unusual ' cwd");
        assert!(configure(&mut cmd, exe, false, true).is_none());
        assert!(configure(&mut cmd, exe, false, true).is_none());
        assert_eq!(cmd.get_argv().len(), 6);
        assert_eq!(cmd.get_argv()[3], "-NoExit");
        assert_eq!(cmd.get_argv()[4], "-Command");
        assert_eq!(cmd.get_argv()[5], POWERSHELL);
        assert!(!POWERSHELL.contains("my unusual"));
        assert!(!POWERSHELL.contains("HistorySaveStyle"));
        for integration in ["0", "1"] {
            let mut fixture = CommandBuilder::new(exe);
            fixture.args(["-NoLogo", "-NoProfile"]);
            fixture.env("GLITTY_SHELL_INTEGRATION", integration);
            assert!(configure(&mut fixture, exe, true, true).is_none());
            let script = fixture.get_argv()[5].to_string_lossy();
            assert!(script.contains("-HistorySaveStyle SaveNothing"));
            assert_eq!(script.contains(POWERSHELL), integration == "1");
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "starts the default Windows shell in a real ConPTY"]
    fn real_conpty_reports_command_markers_and_exit_status() {
        use crate::{Frame, Terminal};
        use std::{
            thread,
            time::{Duration, Instant},
        };
        let work = tempfile::tempdir().unwrap();
        let term = Terminal::spawn(work.path(), 30, 140, |_| {}).unwrap();
        let deadline = Instant::now() + Duration::from_secs(35);
        let wait = |expected: &str, prompts: usize| -> Frame {
            loop {
                let frame = term.frame();
                let text = frame
                    .lines
                    .iter()
                    .flatten()
                    .map(|span| span.text.as_str())
                    .collect::<String>();
                if text.contains(expected) && text.matches('>').count() >= prompts {
                    return frame;
                }
                assert!(
                    Instant::now() < deadline,
                    "ConPTY waiting for {expected:?}: {text:?}, marks={:?}",
                    frame.marks
                );
                thread::sleep(Duration::from_millis(25));
            }
        };
        let first = wait(">", 1);
        assert!(
            !first
                .lines
                .iter()
                .flatten()
                .any(|s| s.text.contains("Set-PSReadLineOption"))
        );
        // Split the literals so an input echo cannot satisfy the output test.
        term.write(b"Write-Output ('GLITTY-MARK-' + 'SUCCESS')\r")
            .unwrap();
        let success = wait("GLITTY-MARK-SUCCESS", 2);
        term.write(br"& ($env:SystemRoot + '\System32\cmd.exe') /d /c 'exit 7'")
            .unwrap();
        term.write(b"\r").unwrap();
        let failed = wait("GLITTY-MARK-SUCCESS", 3);
        term.write(b"Write-Output ('GLITTY-NATIVE-' + $global:LASTEXITCODE)\r")
            .unwrap();
        let last = wait("GLITTY-NATIVE-7", 4);
        if last.marks.iter().any(|m| m.executed.is_some()) {
            term.write(b"Write-Output ('GLITTY-STYLE-' + (PSReadLine\\Get-PSReadLineOption).HistorySaveStyle)\r").unwrap();
            wait("GLITTY-STYLE-SaveNothing", 5);
        }
        eprintln!(
            "ConPTY shell={} initial={:?}, after success={:?}, after exit 7={:?}, final={:?}",
            term.title(),
            first.marks,
            success.marks,
            failed.marks,
            last.marks
        );
        if last.marks.is_empty() {
            term.write(b"[Console]::Write([string][char]27 + ']633;A' + [char]7); Write-Output ('GLITTY-' + 'PROBE')\r").unwrap();
            let probe = wait("GLITTY-PROBE", 5);
            eprintln!(
                "ConPTY explicit OSC 633 probe: {:?}; interactive output and native exit 7 observed",
                probe.marks
            );
            let mut cmd = CommandBuilder::new(crate::shell());
            cmd.args(["-NoLogo", "-NoProfile"]);
            if eligible(&cmd, &crate::shell()) {
                assert!(
                    probe.marks.is_empty(),
                    "OSC passed through but the automatic prompt integration did not activate"
                );
                eprintln!("ConPTY did not forward OSC 633. Command markers unavailable.");
            } else {
                eprintln!("Automatic integration disabled for this shell.");
            }
        } else {
            assert!(
                success
                    .marks
                    .iter()
                    .any(|m| m.command.is_some() && m.end.is_some() && m.exit == Some(0))
            );
            assert!(
                failed
                    .marks
                    .iter()
                    .any(|m| m.command.is_some() && m.end.is_some() && m.exit == Some(7))
            );
            assert!(last.marks.windows(2).all(|pair| pair[0].row < pair[1].row));
            assert!(
                last.marks
                    .last()
                    .is_some_and(|m| m.end.is_none() && m.command.is_some())
            );
        }
        term.close()
            .recv_timeout(Duration::from_secs(8))
            .expect("ConPTY shell was not reaped");
    }
}
