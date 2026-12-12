#![cfg(target_os = "linux")]
use purrminal_config::{Config, CURRENT_VERSION};
use std::{ffi::OsString, fs, path::Path, process::{Command, Output, Stdio}};
use std::os::unix::fs::symlink;
const PACK: &str = include_str!("fixtures/theme-pack.toml");
const CFG: &str = "private-settings-name";
const PK: &str = "private-pack-name";
const STEM: &str = "studio.ocean/twilight";
fn cli(d:&Path, args:&[&str]) -> Output { cli_at(d, d, args) }
fn cli_at(d:&Path, xdg:&Path, args:&[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_purrminal-theme-preview"))
        .current_dir(d).env("HOME",d).env("XDG_CONFIG_HOME",xdg)
        .args(args)
        .stdin(Stdio::null()).output().unwrap()
}
fn run(d:&Path,id:&str,cfg:&str) -> Output { cli(d,&["--name-impact",id,"--config",cfg,PK]) }
fn snapshot(d:&Path)->Vec<(OsString,Vec<u8>)>{
    let mut rows:Vec<_>=fs::read_dir(d).unwrap().map(|e|{let e=e.unwrap(); (e.file_name(),fs::read(e.path()).unwrap())}).collect();
    rows.sort();rows
}
#[test]
fn preview_reaches_real_entry_without_recoloring_or_writes(){
    let dir=tempfile::tempdir().unwrap(); let d=dir.path();
    fs::write(d.join("unrelated-sentinel"),"private sentinel").unwrap();
    fs::write(d.join(PK), PACK.replace("Twilight 海岸","Twilight")).unwrap();
    let mut c=Config::default();
    c.appearance.color_scheme="Twilight".into();
    c.appearance.light_color_scheme=STEM.into();
    c.profiles[0].id="private-profile-secret".into();
    c.profiles[0].color_scheme=Some(format!("{STEM} (2)"));
    fs::write(d.join(CFG),c.to_toml_string().unwrap()).unwrap();
    let before=snapshot(d);
    let o=run(d,"twilight",CFG);
    assert!(o.status.success() && o.stderr.is_empty(),"{:?}",o.stderr);
    assert_eq!(String::from_utf8(o.stdout).unwrap(),
        "Theme name impact (dry run)\nProposed native name: studio.ocean/twilight (3)\nExisting display-name matches: 2\nReserved name choices skipped: 2\nNothing installed or selected. No settings changed.\n");
    assert_eq!(snapshot(d),before);
    let o=cli(d,&[PK]); assert!(o.status.success() && String::from_utf8(o.stdout).unwrap().starts_with("Local theme pack preview"));
    assert_eq!(snapshot(d),before);
}
#[test]
fn missing_invalid_and_future_settings_do_not_fall_back_or_expose_content(){
    let dir=tempfile::tempdir().unwrap(); let d=dir.path();
    fs::write(d.join(PK),PACK).unwrap();
    for raw in [None,Some(b"[private-malformed".to_vec()),Some(b"unrelated='private'".to_vec()),
                Some(vec![255]),Some(format!("version = {}\n",CURRENT_VERSION+1).into_bytes()),
                Some(vec![b' ';1024*1024+1])] {
        if let Some(b)=raw {fs::write(d.join(CFG),b).unwrap();}
        let before=snapshot(d); let o=run(d,"twilight",CFG);
        assert!(!o.status.success() && o.stdout.is_empty());
        let err=String::from_utf8(o.stderr).unwrap();
        assert!(err.contains("settings") && !err.contains("private") && !err.contains(d.to_str().unwrap()),"{err}");
        assert_eq!(snapshot(d),before);
    }
}
#[test]
fn selects_only_requested_id_and_refuses_extra_or_linked_inputs(){
    let dir=tempfile::tempdir().unwrap();let d=dir.path();
    fs::write(d.join(PK),PACK).unwrap();
    fs::write(d.join(CFG),Config::default().to_toml_string().unwrap()).unwrap();
    let before=snapshot(d);let o=run(d,"twilight",CFG);
    assert!(o.status.success() && String::from_utf8(o.stdout).unwrap().contains("Proposed native name: studio.ocean/twilight\n"));
    let bad=run(d,"private-unknown",CFG);
    assert!(!bad.status.success() && bad.stdout.is_empty());
    assert_eq!(String::from_utf8(bad.stderr).unwrap(),"Unknown theme ID in the selected pack.\n");
    for args in [vec!["--name-impact","twilight",PK],vec!["--name-impact","twilight","--config",CFG,PK,"extra"]] {
        let o=cli(d,&args);assert!(!o.status.success() && o.stdout.is_empty());
    }
    assert_eq!(snapshot(d),before);symlink(CFG,d.join("linked")).unwrap();
    let o=run(d,"twilight","linked");assert!(!o.status.success() && o.stdout.is_empty());
    assert_eq!(fs::read_link(d.join("linked")).unwrap(),Path::new(CFG));
}

#[test]
fn exact_settings_limit_and_name_budget_are_enforced_by_the_real_command() {
    use purrminal_config::theme_pack::MAX_NAME_CHOICES;
    let dir = tempfile::tempdir().unwrap(); let d=dir.path();
    fs::write(d.join(PK),PACK).unwrap();
    let mut at_limit = format!("version = {CURRENT_VERSION}\n#").into_bytes();
    at_limit.resize(1024*1024,b'x'); fs::write(d.join(CFG),&at_limit).unwrap();
    let result=run(d,"twilight",CFG);
    assert!(result.status.success() && result.stderr.is_empty());
    assert_eq!(fs::read(d.join(CFG)).unwrap(),at_limit);
    let mut c=Config::default();
    let mut p=c.profiles[0].clone();c.profiles.clear();
    for n in 1..=MAX_NAME_CHOICES {
        p.id=format!("private-row-{n}");
        p.color_scheme=Some(if n==1{STEM.into()}else{format!("{STEM} ({n})")});
        c.profiles.push(p.clone());
    }
    fs::write(d.join(CFG),c.to_toml_string().unwrap()).unwrap();
    let before=snapshot(d);let result=run(d,"twilight",CFG);
    assert!(!result.status.success() && result.stdout.is_empty());
    assert_eq!(String::from_utf8(result.stderr).unwrap(),"All 128 proposed native names are reserved.\n");
    assert_eq!(snapshot(d),before);
}

#[test]
fn only_the_named_snapshot_counts_even_when_linux_default_settings_exist() {
    let inputs = tempfile::tempdir().unwrap();
    let xdg = tempfile::tempdir().unwrap();
    let d = inputs.path();
    let native = xdg.path().join("purrminal");
    fs::create_dir(&native).unwrap();
    let mut implicit = Config::default();
    implicit.appearance.color_scheme = STEM.into();
    implicit.appearance.light_color_scheme = format!("{STEM} (2)");
    fs::write(native.join("config.toml"), implicit.to_toml_string().unwrap()).unwrap();
    fs::write(d.join(CFG), Config::default().to_toml_string().unwrap()).unwrap();
    fs::write(d.join(PK), PACK).unwrap();

    let input_snapshot = snapshot(d);
    let default_snapshot = snapshot(&native);
    let call = |args: &[&str]| cli_at(d, xdg.path(), args);
    let explicit = call(&["--name-impact", "twilight", "--config", CFG, PK]);
    assert!(explicit.status.success() && explicit.stderr.is_empty());
    assert!(String::from_utf8(explicit.stdout).unwrap().contains(
        "Proposed native name: studio.ocean/twilight\n"));
    // Positive control: this file really would alter the allocation if read as config.
    let default_path = native.join("config.toml");
    let control = call(&["--name-impact", "twilight", "--config", default_path.to_str().unwrap(), PK]);
    assert!(control.status.success() && control.stderr.is_empty());
    assert!(String::from_utf8(control.stdout).unwrap().contains(
        "Proposed native name: studio.ocean/twilight (3)\n"));
    let missing = call(&["--name-impact", "twilight", "--config", "missing", PK]);
    assert!(!missing.status.success() && missing.stdout.is_empty());
    let legacy = call(&[PK]);
    assert!(legacy.status.success() && legacy.stderr.is_empty());
    assert!(String::from_utf8(legacy.stdout).unwrap().starts_with("Local theme pack preview"));
    assert_eq!(input_snapshot, snapshot(d));
    assert_eq!(default_snapshot, snapshot(&native));
    assert_eq!(fs::read_dir(xdg.path()).unwrap().count(), 1);
}

#[test]
fn custom_catalog_lowercase_collision_is_skipped_without_reading_other_settings() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::write(d.join(PK), PACK.replace("studio.ocean", "studio.ink")).unwrap();
    let mut c = Config::default();
    let mut row = purrminal_config::CustomColorScheme::from_scheme(
        purrminal_themes::find_scheme("Dracula").unwrap(),
    );
    row.name = "studio.inK/twilight".into();
    c.appearance.custom_color_schemes.push(row);
    fs::write(d.join(CFG), c.to_toml_string().unwrap()).unwrap();
    let before = snapshot(d);
    let o = run(d, "twilight", CFG);
    assert!(o.status.success() && o.stderr.is_empty());
    let out = String::from_utf8(o.stdout).unwrap();
    assert!(out.contains("Proposed native name: studio.ink/twilight (2)\n"), "{out}");
    assert!(out.contains("Reserved name choices skipped: 1\n"));
    assert!(!out.contains("inK"));
    assert_eq!(snapshot(d), before);
}
