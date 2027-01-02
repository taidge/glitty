//! Native Unix interactive shell startup. No startup script is interpolated
//! with project data or with the user's original ZDOTDIR.
use super::{CommandBuilder, Path, Startup, interactive_flags};

const ZSH_FILES: [(&str, &str); 4] = [
    (".zshenv", include_str!("shell_integration_env.zsh")),
    (".zprofile", include_str!("shell_integration_profile.zsh")),
    (".zshrc", include_str!("shell_integration_rc.zsh")),
    (".zlogin", include_str!("shell_integration_login.zsh")),
];
const FISH: &str = include_str!("shell_integration.fish");
const ORIGINAL: &str = "GLITTY_ORIGINAL_ZDOTDIR";
const HAD_ZDOTDIR: &str = "GLITTY_ZSH_HAD_ZDOTDIR";
const FIXTURE: &str = "GLITTY_ZSH_FIXTURE";

use std::{
    fs,
    io::{self, Write},
};
use tempfile::{Builder, NamedTempFile, TempDir};

#[cfg(test)]
#[path = "unix_shell_tests.rs"]
mod tests;

pub(super) fn install(
    command: &mut CommandBuilder,
    program: &Path,
    fixture: bool,
) -> Option<Startup> {
    let [exe, args @ ..] = command.get_argv().as_slice() else {
        return None;
    };
    if !program.is_absolute() || program.as_os_str() != exe {
        return None;
    }
    let login = interactive_flags(args)?;
    match program.file_name()?.to_str()? {
        // The private flag exists only between preparation and .zshenv.
        // Preparing the same command twice must not lose the real ZDOTDIR.
        "zsh" if command.get_env(FIXTURE).is_none() => {
            let mut builder = Builder::new();
            builder.prefix("glitty-zsh-");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                builder.permissions(fs::Permissions::from_mode(0o700));
            }
            let dir = builder.tempdir().ok()?;
            install_zsh(command, login, fixture, dir).ok()
        }
        "fish" => {
            let script = Builder::new()
                .prefix("glitty-")
                .suffix(".fish")
                .tempfile()
                .ok()?;
            install_fish(command, login, fixture, script).ok()
        }
        _ => None,
    }
}

fn install_zsh(
    command: &mut CommandBuilder,
    login: bool,
    fixture: bool,
    dir: TempDir,
) -> io::Result<Startup> {
    if !dir.path().is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // Only expose the new directory once every startup file has been
    // created. On failure the untouched launch can still load user config.
    for (name, contents) in ZSH_FILES {
        let mut file = fs::File::create_new(dir.path().join(name))?;
        file.write_all(contents.replace("\r\n", "\n").as_bytes())?;
        file.flush()?;
    }
    match command.get_env("ZDOTDIR").map(ToOwned::to_owned) {
        Some(original) => {
            command.env(ORIGINAL, original);
            command.env(HAD_ZDOTDIR, "1");
        }
        None => {
            command.env_remove(ORIGINAL);
            command.env(HAD_ZDOTDIR, "0");
        }
    }
    command.env(FIXTURE, if fixture { "1" } else { "0" });
    command.env("ZDOTDIR", dir.path());
    command.get_argv_mut().truncate(1);
    command.arg(if login { "-il" } else { "-i" });
    Ok(Startup::Zsh(dir))
}

fn install_fish(
    command: &mut CommandBuilder,
    login: bool,
    fixture: bool,
    mut file: NamedTempFile,
) -> io::Result<Startup> {
    if !file.path().is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    file.write_all(FISH.replace("\r\n", "\n").as_bytes())?;
    file.flush()?;
    let script = file.into_temp_path();
    let path = script.to_str().ok_or(io::ErrorKind::InvalidData)?;
    // In Fish single quotes, backslash escapes only itself and a quote.
    // Keep the entire source statement in one argv entry.
    let source = format!(
        "source '{}'",
        path.replace('\\', "\\\\").replace('\'', "\\'")
    );
    command.get_argv_mut().truncate(1);
    command.arg(if login { "-il" } else { "-i" });
    if fixture {
        command.arg("--private");
    }
    command.args(["--init-command", &source]);
    Ok(Startup::Script(script))
}
