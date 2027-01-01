use super::*;
use std::{ffi::OsStr, fs, path::PathBuf};

fn executable() -> PathBuf {
    std::env::current_dir()
        .unwrap()
        .join(if cfg!(windows) { "BASH.exe" } else { "bash" })
}

fn launch(args: &[&str]) -> CommandBuilder {
    let mut cmd = CommandBuilder::new(executable());
    cmd.env("GLITTY_SHELL_INTEGRATION", "1");
    cmd.args(args);
    cmd
}

#[test]
fn interactive_invocations_keep_login_intent_and_reject_overrides() {
    for (args, login) in [
        (&[][..], false),
        (&["-i"], false),
        (&["--interactive"], false),
        (&["-l"], true),
        (&["-li"], true),
        (&["-il"], true),
        (&["--login", "-i"], true),
        (&["-i", "-l"], true),
    ] {
        let cmd = launch(args);
        assert_eq!(bash_launch(&cmd, &executable()), Some(login), "{args:?}");
    }
    for args in [
        &["-c", "echo hi"][..],
        &["--login", "-c", "true"],
        &["user-script.sh"],
        &["-i", "/tmp/script"],
        &["--rcfile", "personal"],
        &["--init-file", "personal"],
        &["-i", "--norc"],
        &["--noprofile"],
        &["-l", "--login"],
        &["--posix"],
        &["-r"],
        &["--"],
    ] {
        let mut cmd = launch(args);
        let argv = cmd.get_argv().clone();
        assert!(
            configure(&mut cmd, &executable(), false, true).is_none(),
            "{args:?}"
        );
        assert_eq!(cmd.get_argv(), &argv);
    }
    let exe = executable();
    let cmd = launch(&[]);
    assert!(
        bash_launch(
            &cmd,
            &exe.with_file_name("other").join(exe.file_name().unwrap())
        )
        .is_none()
    );
    for name in [
        "bash",
        "bash.exe",
        "/bin/sh",
        "/usr/bin/rbash",
        "/bin/zsh",
        "/bin/BASH",
        r"C:\Windows\System32\bash.exe",
        r"C:\Windows\Sysnative\bash.exe",
        r"C:\Local\Microsoft\WindowsApps\bash.exe",
    ] {
        assert!(
            bash_launch(&CommandBuilder::new(name), Path::new(name)).is_none(),
            "{name}"
        );
    }
}

#[test]
fn disabled_settings_keep_argv_and_never_override_the_environment_switch() {
    for (workspace, flag) in [
        (false, "1"),
        (false, "0"),
        (true, "  Off "),
        (true, "FALSE"),
        (true, "no"),
        (true, "0"),
    ] {
        let mut cmd = launch(&["--login", "-i"]);
        cmd.env("GLITTY_SHELL_INTEGRATION", flag);
        cmd.env("HISTFILE", "user-history");
        let original = cmd.get_argv().clone();
        assert!(configure(&mut cmd, &executable(), false, workspace).is_none());
        assert_eq!(cmd.get_argv(), &original);
        assert_eq!(cmd.get_env("HISTFILE"), Some(OsStr::new("user-history")));
        assert_eq!(
            cmd.get_env("GLITTY_SHELL_INTEGRATION"),
            Some(OsStr::new(flag))
        );
        assert!(configure(&mut cmd, &executable(), true, workspace).is_none());
        assert_eq!(cmd.get_env("HISTFILE"), Some(OsStr::new("/dev/null")));
        assert_eq!(cmd.get_argv(), &original);
    }
}

#[test]
fn private_initialization_files_are_distinct_literal_and_session_scoped() {
    let exe = executable();
    let mut cmd = launch(&["--login", "-i"]);
    cmd.cwd("do not interpolate $(false) ' \"");
    cmd.env("GLITTY_TEST", "private launch value");
    let login = configure(&mut cmd, &exe, true, true).unwrap();
    let argv = cmd.get_argv().clone();
    assert_eq!(argv.len(), 4);
    assert_eq!(argv[0], exe.as_os_str());
    assert_eq!(argv[1], "--init-file");
    assert_eq!(Path::new(&argv[2]), login.as_ref() as &Path);
    assert_eq!(argv[3], "-i");
    assert!(configure(&mut cmd, &exe, true, true).is_none());
    assert_eq!(cmd.get_argv(), &argv);
    let text = fs::read_to_string(&login).unwrap();
    assert!(text.starts_with("__glitty_login=1\n__glitty_fixture=1\n"));
    assert!(
        !text.contains('\r')
            && !text.contains("do not interpolate")
            && !text.contains("private launch value")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&login).unwrap().permissions().mode() & 0o077,
            0
        );
    }
    let interactive = configure(&mut launch(&[]), &exe, false, true).unwrap();
    assert!(
        fs::read_to_string(&interactive)
            .unwrap()
            .starts_with("__glitty_login=0\n__glitty_fixture=0\n")
    );
    let p = login.as_ref().to_path_buf();
    let q = interactive.as_ref().to_path_buf();
    assert_ne!(p, q);
    drop(login);
    assert!(!p.exists() && q.exists());
    drop(interactive);
    assert!(!q.exists());
}

#[test]
fn script_setup_is_atomic_and_paths_are_passed_as_one_argument() {
    let mut cmd = launch(&["-l"]);
    let original = cmd.get_argv().clone();
    let failed = install_bash(&mut cmd, true, false, || {
        Err(io::ErrorKind::PermissionDenied.into())
    });
    assert_eq!(failed.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(cmd.get_argv(), &original);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("终端 ' $test & spaces");
    fs::create_dir(&path).unwrap();
    let script = install_bash(&mut cmd, true, false, || NamedTempFile::new_in(&path)).unwrap();
    assert_eq!(cmd.get_argv().len(), 4);
    assert_eq!(Path::new(&cmd.get_argv()[2]), script.as_ref() as &Path);
    drop(script);
    assert_eq!(fs::read_dir(path).unwrap().count(), 0);
}

#[cfg(windows)]
#[test]
fn powershell_fixture_history_isolated_even_when_workspace_disables_integration() {
    let exe = Path::new(r"C:\Program Files\PowerShell\7\pwsh.exe");
    let mut cmd = CommandBuilder::new(exe);
    cmd.args(["-NoLogo", "-NoProfile"]);
    cmd.env("GLITTY_SHELL_INTEGRATION", "1");
    assert!(configure(&mut cmd, exe, false, false).is_none());
    assert_eq!(cmd.get_argv().len(), 3);
    assert!(configure(&mut cmd, exe, true, false).is_none());
    let script = cmd.get_argv().last().unwrap().to_string_lossy();
    assert!(script.contains("-HistorySaveStyle SaveNothing") && !script.contains("633;"));
}
