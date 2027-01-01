//! Preserve interactive host options. Do not turn scripts or command
//! invocations into interactive shells, or opt users out of their profile.
use portable_pty::CommandBuilder;
use std::path::Path;

pub(super) const POWERSHELL: &str = include_str!("shell_integration.ps1");

#[derive(Default)]
pub(super) struct Launch {
    login: bool,
    no_logo: bool,
    no_profile: bool,
}

pub(super) fn detect(command: &CommandBuilder, program: &Path) -> Option<Launch> {
    parse(command, program, cfg!(windows))
}

fn parse(command: &CommandBuilder, program: &Path, windows: bool) -> Option<Launch> {
    let [exe, args @ ..] = command.get_argv().as_slice() else {
        return None;
    };
    if !program.is_absolute() || program.as_os_str() != exe {
        return None;
    }
    let name = program.file_name()?.to_str()?;
    let modern = if windows {
        match name.to_ascii_lowercase().as_str() {
            "powershell.exe" => false,
            "pwsh.exe" | "pwsh-preview.exe" => true,
            _ => return None,
        }
    } else {
        match name {
            "pwsh" | "pwsh-preview" => true,
            _ => return None,
        }
    };
    let mut launch = Launch::default();
    for arg in args {
        match arg.to_str()?.to_ascii_lowercase().as_str() {
            "-l" | "-login" if modern && !launch.login => launch.login = true,
            "-nol" | "-nologo" if !launch.no_logo => launch.no_logo = true,
            "-nop" | "-noprofile" if !launch.no_profile => launch.no_profile = true,
            _ => return None,
        }
    }
    Some(launch)
}

impl Launch {
    pub(super) fn configure(self, command: &mut CommandBuilder, fixture: bool, integrate: bool) {
        if !integrate && !fixture {
            return;
        }
        command.get_argv_mut().truncate(1);
        // Unix pwsh only recognizes login mode as the first option.
        if self.login {
            command.arg("-l");
        }
        if self.no_logo {
            command.arg("-NoLogo");
        }
        if self.no_profile {
            command.arg("-NoProfile");
        }
        command.args(["-NoExit", "-Command"]);
        if fixture {
            let script = if integrate { POWERSHELL } else { "" };
            command.arg(format!(
                "if ($function:PSConsoleHostReadLine) {{ PSReadLine\\Set-PSReadLineOption -HistorySaveStyle SaveNothing }}\n{script}"
            ));
        } else {
            command.arg(POWERSHELL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_options_preserve_profile_and_place_login_first() {
        let root = std::env::current_dir().unwrap();
        for (name, windows, args, expected) in [
            ("pwsh", false, &[][..], &[][..]),
            (
                "pwsh-preview",
                false,
                &["-NoL", "-login"],
                &["-l", "-NoLogo"],
            ),
            ("PwSh.ExE", true, &["-l", "-NoLogo"], &["-l", "-NoLogo"]),
            ("pwsh-preview.exe", true, &["-LOGIN"], &["-l"]),
            (
                "powershell.exe",
                true,
                &["-nop", "-nol"],
                &["-NoLogo", "-NoProfile"],
            ),
            ("pwsh", false, &["-NoProfile", "-l"], &["-l", "-NoProfile"]),
        ] {
            let program = root.join(name);
            let mut cmd = CommandBuilder::new(&program);
            cmd.args(args);
            let before = cmd.get_argv().clone();
            parse(&cmd, &program, windows)
                .unwrap()
                .configure(&mut cmd, false, false);
            assert_eq!(cmd.get_argv(), &before);
            parse(&cmd, &program, windows)
                .unwrap()
                .configure(&mut cmd, false, true);
            let argv = &cmd.get_argv()[1..];
            assert_eq!(&argv[..expected.len()], expected);
            assert_eq!(&argv[expected.len()..], ["-NoExit", "-Command", POWERSHELL]);
            assert!(parse(&cmd, &program, windows).is_none());
        }
    }

    #[test]
    fn skip_other_programs_unsupported_flags_and_ambiguous_launches() {
        let root = std::env::current_dir().unwrap();
        for (name, windows, args) in [
            ("powershell.exe", true, &["-l"][..]),
            ("powershell_ise.exe", true, &[]),
            ("pwsh.exe", false, &[]),
            ("PWSH", false, &[]),
            ("pwsh", false, &["-NoLogo", "-File", "example.ps1"]),
            ("pwsh", false, &["-c", "exit"]),
            ("pwsh", false, &["-NonInteractive"]),
            ("pwsh.exe", true, &["-NoExit"]),
            ("pwsh.exe", true, &["-EncodedCommand", "test"]),
            ("pwsh", false, &["-NoProfile", "-Nop"]),
            ("pwsh", false, &["-l", "-Login"]),
            ("pwsh", false, &["-nol", "-NoLogo"]),
        ] {
            let program = root.join(name);
            let mut cmd = CommandBuilder::new(&program);
            cmd.args(args);
            assert!(parse(&cmd, &program, windows).is_none(), "{name} {args:?}");
        }
        let program = root.join("pwsh");
        assert!(parse(&CommandBuilder::new("pwsh"), &program, false).is_none());
    }
}
