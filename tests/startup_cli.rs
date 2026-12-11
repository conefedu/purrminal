use std::process::Command;
use purrminal_config::{Config, Profile, ProfileKind, SshOptions};

#[test]
fn invalid_explicit_profile_exits_before_creating_the_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut config = Config::default();
    let id = "ssh:fixture-default";
    config.profiles.push(Profile::new(
        id,
        "Fixture default",
        ProfileKind::Ssh(SshOptions {
            host: "fixture.invalid".into(),
            ..Default::default()
        }),
    ));
    config.default_profile = Some(id.into());
    assert_eq!(config.default_profile().id, id);
    config.save(&path).unwrap();

    for (args, message) in [
        (&["--profile", "typo"][..], "Unknown profile"),
        (&["--profile"][..], "--profile requires"),
        (&["-p", "--help"][..], "--profile requires"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_purrminal"))
            .args(args)
            .env("PURRMINAL_CONFIG", &path)
            .env_remove("PURRMINAL_VAULT_PASSPHRASE")
            .env_remove("PURRMINAL_VAULT")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {stderr}");
        assert!(stderr.contains(message), "{stderr}");
        assert!(stderr.contains("usage: purrminal"), "{stderr}");
    }
}

#[test]
fn cwd_errors_exit_before_opening_a_window_or_using_a_saved_session() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let session = dir.join("session.json");
    std::fs::write(&session, b"untouched checkpoint").unwrap();
    std::fs::create_dir(dir.join("研发 & $HOME")).unwrap();
    let cases = [
        (vec!["--cwd"], "--cwd requires"),
        (vec!["--cwd", ""], "--cwd requires"),
        (vec!["--cwd", "--profile"], "--cwd requires"),
        (vec!["--cwd", ".", "--exec", "unused"], "--cwd accepts exactly"),
        (vec!["--cwd", ".", "--profile", "unused"], "--cwd accepts exactly"),
        (vec!["--profile", "unused", "--cwd", "."], "--profile accepts exactly"),
        // Exit before GPUI even for a valid literal relative directory: the
        // synthetic relative SHELL must never be looked up inside it.
        #[cfg(target_os = "linux")]
        (vec!["--cwd", "研发 & $HOME"], "--cwd requires an absolute system shell"),
        #[cfg(target_os = "linux")]
        (vec!["--cwd", "absent"], "--cwd requires an existing"),
        #[cfg(target_os = "linux")]
        (vec!["--cwd", "session.json"], "--cwd requires an existing"),
        #[cfg(not(target_os = "linux"))]
        (vec!["--cwd", "."], "--cwd is currently supported only on Linux"),
    ];
    for (args, expected) in cases {
        let output = Command::new(env!("CARGO_BIN_EXE_purrminal"))
            .args(&args).current_dir(dir)
            .env("PURRMINAL_CONFIG", dir.join("config.toml"))
            .env("PURRMINAL_SESSION", &session)
            .env("SHELL", "./should-not-start")
            .env_remove("PURRMINAL_VAULT_PASSPHRASE")
            .env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY")
            .output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {stderr}");
        assert!(stderr.contains(expected), "{args:?}: {stderr}");
        assert_eq!(std::fs::read(&session).unwrap(), b"untouched checkpoint");
    }
}

#[test]
fn standalone_version_skips_config_and_display() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "[unterminated").unwrap();
    assert!(Config::load(&path).is_err());
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_purrminal"))
            .args(args)
            .current_dir(dir.path())
            .env("PURRMINAL_CONFIG", &path)
            .env("PURRMINAL_SESSION", dir.path().join("session.json"))
            .env("RUST_LOG", "warn")
            .env_remove("PURRMINAL_VAULT_PASSPHRASE")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .output()
            .unwrap()
    };
    let expected = format!("purrminal {}\n", env!("CARGO_PKG_VERSION"));
    for flag in ["--version", "-V"] {
        let output = run(&[flag]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{flag}: {stderr}");
        assert_eq!(output.stdout.as_slice(), expected.as_bytes(), "{flag}");
        assert!(stderr.is_empty(), "{flag}: {stderr}");
    }

    // A version flag elsewhere does not replace the existing first-argument rules.
    let mixed = run(&["--version", "--help"]);
    assert_eq!(mixed.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&mixed.stderr).contains("Unexpected startup argument"));
    let help = run(&["--help", "-V"]);
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("usage: purrminal"));
}
