#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(test)]
mod bench;
mod desktop;
mod layout;
mod preferences;
mod settings;
mod ui;
mod workspace;

use glitty_core::Command;
use std::{env, error::Error, path::Path};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

fn command() -> Result<(Command, bool)> {
    let mut args = env::args().skip(1);
    let first = args.next();
    let restore = first.as_deref() == Some("--restore-layout");
    if restore && args.len() > 0 {
        return Err("--restore-layout starts fresh default shells and accepts no command".into());
    }
    let mut program = first.filter(|_| !restore).unwrap_or_else(|| {
        #[cfg(windows)]
        {
            let root = env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
            Path::new(&root)
                .join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
                .to_string_lossy()
                .into_owned()
        }
        #[cfg(not(windows))]
        {
            env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())
        }
    });
    let mut args: Vec<_> = args.collect();
    if cfg!(windows) {
        if args.is_empty()
            && matches!(
                Path::new(&program)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .as_str(),
                "powershell" | "pwsh"
            )
        {
            args.push("-NoLogo".into());
        }
        if program.contains(' ') {
            program = format!("\"{program}\"");
        }
    }
    Ok((
        Command {
            program,
            args,
            cwd: env::current_dir()?,
        },
        restore,
    ))
}

fn main() -> std::process::ExitCode {
    if let Err(e) = command().and_then(|(cmd, restore)| desktop::run(cmd, restore)) {
        eprintln!("Glitty: {e}");
        #[cfg(windows)]
        if let Some(dir) = env::var_os("LOCALAPPDATA") {
            let dir = Path::new(&dir).join("Glitty");
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join("startup-error.log"), e.to_string());
        }
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}
