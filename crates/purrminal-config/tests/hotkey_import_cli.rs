//! Synthetic offline checks on the actual YAML → CLI → TOML → keymap path.
use purrminal_config::{Config, Hotkey};
use purrminal_keymap::{KeySequence, Platform};
use std::{fs, process::Command};

fn convert(yaml: &str) -> (Config, String) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("source.yaml"), yaml).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(dir.path())
        .args(["source.yaml", "out.toml"])
        .output()
        .unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{err}");
    let toml = fs::read_to_string(dir.path().join("out.toml")).unwrap();
    assert!(!toml.contains("PRIVATE_VALUE") && !err.contains("PRIVATE_VALUE"));
    (Config::from_toml_str(&toml).unwrap(), err)
}

#[test]
fn scalar_and_nested_bindings_survive_round_trip_without_splitting_literal_ids() {
    let (cfg, _) = convert(r#"
hotkeys:
  copy: Ctrl-Shift-C
  close-tab: Alt-F17
  new-tab: [[Ctrl-F18, N], Alt-F19]
  profile:
    __nonStructural: true
    'lab.host': Ctrl--
    team: {build: '⌘-F20'}
"#);
    let platform = Platform::current();
    assert_eq!(cfg.hotkeys.contains_key("copy"), platform == Platform::MacOS);
    assert!(!cfg.hotkeys.contains_key("profile.__nonStructural"));
    assert_eq!(cfg.hotkeys["close-tab"], [Hotkey::Single("Alt-F17".into())]);
    let km = cfg.keymap(platform);
    for (id, strokes) in [
        ("copy", vec!["Ctrl-Shift-C"]),
        ("close-tab", vec!["Alt-F17"]),
        ("new-tab", vec!["Ctrl-F18 N", "Alt-F19"]),
        ("profile.lab.host", vec!["Ctrl--"]),
        ("profile.team.build", vec!["⌘-F20"]),
    ] {
        let expected: Vec<_> = strokes.into_iter().map(|s| KeySequence::parse(s).unwrap()).collect();
        assert_eq!(km.get(id), expected, "{id}");
    }
}

#[test]
fn malformed_chords_never_become_shorter_active_shortcuts() {
    let (cfg, err) = convert(r#"
hotkeys:
  close-tab: [[Ctrl-F17, 7], [Alt-F18, {bad: PRIVATE_VALUE}, Q], Alt-F20]
  paste: [[F14, [F13]], false]
  new-window: 'Ctrl-F14 PRIVATE_VALUE'
  profile: {example: [[Ctrl-F11, null]]}
"#);
    let km = cfg.keymap(Platform::current());
    assert_eq!(km.get("close-tab"), [KeySequence::parse("Alt-F20").unwrap()]);
    assert!(km.get("paste").is_empty(), "must not restore the platform paste key");
    assert!(cfg.hotkeys["new-window"].is_empty(), "a scalar is a single stroke, not a chord");
    assert!(cfg.hotkeys["profile.example"].is_empty());
    for id in ["close-tab", "paste", "new-window", "profile.example"] {
        assert!(err.contains(&format!("hotkey {id}:")), "{err}");
    }
}

#[test]
fn explicit_disables_survive_even_for_bindings_added_later_by_the_app() {
    let (cfg, _) = convert(r#"
hotkeys:
  open-sftp: []
  profile: {disabled: []}
  new-window: null
"#);
    for id in ["open-sftp", "profile.disabled", "new-window"] {
        assert!(cfg.hotkeys.get(id).is_some_and(Vec::is_empty), "{id}");
    }
    assert!(!cfg.hotkeys.contains_key("copy"), "absent keys retain native defaults");
}
