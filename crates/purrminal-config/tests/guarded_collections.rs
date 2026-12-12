use purrminal_config::Config;
use std::fs;

const SNAPSHOT: &str = r#"
version = 1
[terminal]
future = true

[[groups]]
id = "dev"
name = "Test"
future_group = { state = [1, 2] }

[[profiles]]
id = "dup"
name = "First"
type = "local"
future_profile = false
[profiles.options]
"future.dotted" = "first"

[[profiles]]
id = "dup"
name = "Second"
type = "ssh"
[[profiles.options.forwarded_ports]]
type = "local"
host = "example.invalid"
port = 4200
future_forward = 2026-01-01

[[appearance.custom_color_schemes]]
name = "Test"
foreground = "white"
background = "black"
cursor = "white"
colors = []
future_palette = ["red", "blue"]
"#;

#[test]
fn unrelated_saves_retain_opaque_collections_without_matching_rows_by_id() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    fs::write(&path, SNAPSHOT).unwrap();
    let original: toml::Table = SNAPSHOT.parse().unwrap();
    let (mut config, mut snapshot) = Config::load_with_snapshot(&path).unwrap();
    for font_size in [18., 19.] {
        config.appearance.font_size = font_size;
        let saved = config.save_if_unchanged(&path, snapshot.as_deref()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
        assert_eq!(Config::load(&path).unwrap(), config);
        let table: toml::Table = saved.parse().unwrap();
        for key in ["profiles", "groups"] {
            assert_eq!(table[key], original[key]);
        }
        assert_eq!(
            table["appearance"]["custom_color_schemes"],
            original["appearance"]["custom_color_schemes"]
        );
        assert_eq!(table["terminal"]["future"].as_bool(), Some(true));
        snapshot = Some(saved);
    }
}

#[test]
fn changed_opaque_collections_are_refused_before_staging() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    fs::write(&path, SNAPSHOT).unwrap();
    let (base, snapshot) = Config::load_with_snapshot(&path).unwrap();
    let edits: &[fn(&mut Config)] = &[
        |c| c.profiles.swap(0, 1),
        |c| c.profiles[0].favorite = true,
        |c| c.profiles.clear(),
        |c| c.groups[0].name.clear(),
        |c| c.appearance.custom_color_schemes[0].background.clear(),
    ];
    for edit in edits {
        let mut config = base.clone();
        edit(&mut config);
        assert!(config.save_if_unchanged(&path, snapshot.as_deref()).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), SNAPSHOT);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[test]
fn recognized_suppressed_defaults_and_legacy_values_do_not_block_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let text = r#"
version = 1
profiles = [
    { type = "telnet", id = "1", name = "A", favorite = false, tags = [], options = { output_mode = "normal" } },
    { type = "local", id = "2", name = "B", options = { env = { "future.key" = "value" } } },
    { type = "serial", id = "3", name = "C", options = { stopbits = 1.0, input_newlines = "implicit_cr" } },
]
"#;
    fs::write(&path, text).unwrap();
    let (mut config, snapshot) = Config::load_with_snapshot(&path).unwrap();
    config.profiles[0].favorite = true;
    config.profiles[1].name.clear();
    config.profiles[2].tags.push("Test".into());
    let saved = config.save_if_unchanged(&path, snapshot.as_deref()).unwrap();
    assert_eq!(saved, config.to_toml_string().unwrap());
    assert_eq!(Config::load(&path).unwrap(), config);
}

#[test]
fn unrecognized_keys_in_isolation_only_protect_their_own_list() {
    for row in [
        r#"{type='local', options={}, extension=true}"#,
        r#"{type='local', options={output_mode='normal'}}"#,
        r#"{type='telnet', options={tags=[]}}"#,
        r#"{type='ssh', options={forwarded_ports=[{type='local', host='example.invalid', port=42, extra=1}]}}"#,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let profile = row.replacen('{', "{id='1', name='Test', ", 1);
        let text = format!("version = 1\nprofiles = [{profile}]\ngroups = [{{id='A'}}]\n");
        fs::write(&path, &text).unwrap();
        let (mut config, snapshot) = Config::load_with_snapshot(&path).unwrap();
        config.groups[0].name = "Edited".into();
        let saved = config.save_if_unchanged(&path, snapshot.as_deref()).unwrap();
        let table: toml::Table = saved.parse().unwrap();
        assert_eq!(table["profiles"], text.parse::<toml::Table>().unwrap()["profiles"]);
        assert_eq!(Config::load(&path).unwrap(), config);
        config.profiles[0].favorite = true;
        assert!(config.save_if_unchanged(&path, Some(&saved)).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
    }
}
