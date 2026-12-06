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
