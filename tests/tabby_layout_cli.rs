//! Real command entry point; no display, session, or user configuration needed.
#![cfg(target_os = "linux")]

use std::{fs, process::Command};

#[test]
fn reviewed_local_layout_is_saved_only_after_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let source = path.join("source.yaml");
    let config = path.join("config.toml");
    let catalog = path.join("config.toml.named-layouts");
    let yaml = r#"profiles:
  - type: local
  - type: split-layout
    options:
      recoveryToken:
        type: app:split-tab
        orientation: h
        ratios: [1, 3]
        children:
          - type: app:local-tab
            profile: {type: local, options: {cwd: /, command: not-copied-from-tabby}}
          - type: app:local-tab
            profile: {type: local, options: {cwd: /tmp}}
"#;
    fs::write(&source, yaml).unwrap();
    let run = |name: &str, token: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_purrminal"));
        command.arg("--import-tabby-layout").arg(&source).args(["2", name, "--default-shell"]);
        if let Some(token) = token {
            command.args(["--save", token]);
        }
        command.env("PURRMINAL_CONFIG", &config).env("HOME", path).env("SHELL", "/bin/sh")
            .env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY")
            .env_remove("PURRMINAL_VAULT").env_remove("PURRMINAL_VAULT_PASSPHRASE")
            .output().unwrap()
    };

    let preview = run("Work", None);
    assert!(preview.status.success(), "{}", String::from_utf8_lossy(&preview.stderr));
    let text = std::str::from_utf8(&preview.stdout).unwrap();
    assert!(text.contains("Side by side (25.0%)"));
    assert!(!text.contains("not-copied-from-tabby"));
    let token = text.lines().find_map(|s| s.strip_prefix("Plan SHA-256: ")).unwrap();
    assert_eq!(token.len(), 64);
    assert!(!catalog.exists());

    let changed = run("Changed", Some(token));
    assert!(!changed.status.success());
    assert!(String::from_utf8_lossy(&changed.stderr).contains("plan changed"));
    assert!(!catalog.exists());

    let save = run("Work", Some(token));
    assert!(save.status.success(), "{}", String::from_utf8_lossy(&save.stderr));
    let entries: Vec<_> = fs::read_dir(&catalog).unwrap().map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "toml")).collect();
    assert_eq!(entries.len(), 1);
    let before = fs::read_to_string(&entries[0]).unwrap();
    assert!(!before.contains("not-copied-from-tabby"));
    let record: toml::Value = toml::from_str(&before).unwrap();
    assert_eq!(record["name"].as_str(), Some("Work"));
    let nodes = record["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 3);
    assert_eq!(nodes[0]["ratio"].as_float(), Some(0.25));
    assert_eq!(nodes[1]["cwd"].as_str(), Some("/"));
    assert_eq!(nodes[2]["cwd"].as_str(), Some("/tmp"));

    let again = run("Work", Some(token));
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("already exists"));
    assert_eq!(fs::read_to_string(&entries[0]).unwrap(), before);
    assert_eq!(fs::read_to_string(&source).unwrap(), yaml);
    assert!(!config.exists());
}
