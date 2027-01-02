use super::*;
use std::{ffi::OsStr, path::PathBuf};

fn launch(shell: &str, args: &[&str]) -> (PathBuf, CommandBuilder) {
    let path = std::env::current_dir()
        .unwrap()
        .join("fixture home")
        .join(shell);
    let mut cmd = CommandBuilder::new(&path);
    cmd.env_clear();
    cmd.args(args);
    (path, cmd)
}

#[test]
fn only_plain_interactive_launches_can_be_rewritten() {
    for shell in ["zsh", "fish"] {
        for args in [
            &["-c", "echo sample"][..],
            &["--command", "true"],
            &["-ic", "true"],
            &["-l", "script"],
            &["--no-config"],
            &["-f"],
            &["--login", "--"],
            &["-i", "-i"],
            &["-l", "-il"],
            &["--init-command", "echo custom"],
        ] {
            let (exe, mut cmd) = launch(shell, args);
            let before = cmd.get_argv().clone();
            assert!(install(&mut cmd, &exe, false).is_none(), "{shell} {args:?}");
            assert_eq!(&before, cmd.get_argv());
            assert!(cmd.get_env("ZDOTDIR").is_none());
        }
        let (exe, mut cmd) = launch(shell, &[]);
        assert!(install(&mut cmd, &exe.with_file_name("other"), false).is_none());
        assert!(install(&mut CommandBuilder::new(shell), Path::new(shell), false).is_none());
        let before = cmd.get_argv().clone();
        assert!(super::super::configure(&mut cmd, &exe, false, false).is_none());
        cmd.env("GLITTY_SHELL_INTEGRATION", "OFF");
        assert!(super::super::configure(&mut cmd, &exe, false, true).is_none());
        assert_eq!(&before, cmd.get_argv());
    }
    for name in ["zsh.exe", "fish.exe", "sh", "dash", "Zsh", "myfish"] {
        let (exe, mut cmd) = launch(name, &[]);
        assert!(install(&mut cmd, &exe, false).is_none());
    }
}

#[test]
fn zsh_preserves_unset_empty_and_custom_startup_directories() {
    for (args, flag, original) in [
        (&[][..], "-i", None),
        (&["-i"], "-i", Some("")),
        (&["--login", "-i"], "-il", Some("/a path/'$(do not expand)")),
        (&["-li"], "-il", Some("/term/用户")),
    ] {
        let (exe, mut cmd) = launch("zsh", args);
        cmd.env(ORIGINAL, "inherited placeholder");
        cmd.env(HAD_ZDOTDIR, if original.is_some() { "0" } else { "1" });
        if let Some(value) = original {
            cmd.env("ZDOTDIR", value);
        }
        let handle = install(&mut cmd, &exe, false).unwrap();
        let path = handle.as_ref().to_path_buf();
        assert_eq!(cmd.get_argv().len(), 2);
        assert_eq!(cmd.get_argv()[1], flag);
        assert_eq!(cmd.get_env(ORIGINAL), original.map(OsStr::new));
        assert_eq!(
            cmd.get_env(HAD_ZDOTDIR),
            Some(OsStr::new(if original.is_some() { "1" } else { "0" }))
        );
        assert_eq!(cmd.get_env("ZDOTDIR"), Some(path.as_os_str()));
        assert_eq!(cmd.get_env(FIXTURE), Some(OsStr::new("0")));
        assert_eq!(fs::read_dir(&path).unwrap().count(), 4);
        for (file, content) in ZSH_FILES {
            assert_eq!(
                fs::read_to_string(path.join(file)).unwrap(),
                content.replace("\r\n", "\n")
            );
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        assert!(install(&mut cmd, &exe, true).is_none());
        assert_eq!(cmd.get_env(ORIGINAL), original.map(OsStr::new));
        drop(handle);
        assert!(!path.exists());
    }
}

#[test]
fn incomplete_zsh_setup_keeps_the_original_invocation_and_removes_partial_files() {
    let (_, mut cmd) = launch("zsh", &["--login"]);
    let before = cmd.get_argv().clone();
    cmd.env("ZDOTDIR", "user dir");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_owned();
    fs::write(path.join(".zshrc"), "pre-existing").unwrap();
    assert!(install_zsh(&mut cmd, true, false, dir).is_err());
    assert!(!path.exists());
    assert_eq!(cmd.get_argv(), &before);
    assert_eq!(cmd.get_env("ZDOTDIR"), Some(OsStr::new("user dir")));
    assert!(cmd.get_env(ORIGINAL).is_none() && cmd.get_env(FIXTURE).is_none());
}

#[test]
fn fish_quotes_the_script_as_one_literal_and_limits_private_mode_to_fixtures() {
    let parent = tempfile::tempdir().unwrap();
    let nested = parent.path().join("fish ' $HOME; (date) 用户");
    fs::create_dir(&nested).unwrap();
    let (exe, mut cmd) = launch("fish", &["--login", "-i"]);
    let file = NamedTempFile::new_in(&nested).unwrap();
    let handle = install_fish(&mut cmd, true, true, file).unwrap();
    let argv = cmd.get_argv();
    assert_eq!(argv.len(), 5);
    assert_eq!(argv[1], "-il");
    assert_eq!(argv[2], "--private");
    assert_eq!(argv[3], "--init-command");
    let source = argv[4].to_str().unwrap();
    assert!(source.contains(r"fish \' $HOME; (date) 用户"));
    let quoted = source
        .strip_prefix("source '")
        .unwrap()
        .strip_suffix('\'')
        .unwrap();
    assert_eq!(
        Path::new(&quoted.replace("\\'", "'").replace("\\\\", "\\")),
        handle.as_ref()
    );
    assert_eq!(
        fs::read_to_string(handle.as_ref()).unwrap(),
        FISH.replace("\r\n", "\n")
    );
    assert!(install(&mut cmd, &exe, true).is_none());
    drop(handle);
    assert_eq!(fs::read_dir(nested).unwrap().count(), 0);
    let (_, mut cmd) = launch("fish", &[]);
    let _handle = install(&mut cmd, &exe, false).unwrap();
    assert_eq!(cmd.get_argv().len(), 4);
    assert_eq!(cmd.get_argv()[1], "-i");
    assert_eq!(cmd.get_argv()[2], "--init-command");
}
