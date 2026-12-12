use purrminal_config::theme_pack::{preview, MAX_BYTES};
const PACK: &str = include_str!("fixtures/theme-pack.toml");

fn two() -> String {
    let entry = &PACK[PACK.find("[[themes]]").unwrap()..];
    format!("{PACK}\n{}", entry.replace("id = \"twilight\"", "id = \"dawn\""))
}

#[test]
fn stable_local_identity_is_not_a_name_or_a_bundled_origin() {
    let original = preview(PACK.as_bytes()).unwrap();
    let both = preview(two().replace("Twilight 海岸", "tabby default").as_bytes()).unwrap();
    assert_eq!(original.id, both.id);
    assert_eq!(original.themes[0].id, both.themes[0].id);
    assert_eq!(both.themes.len(), 2);
    assert_ne!(both.themes[0].id, both.themes[1].id);
    assert!(both.themes.iter().all(|t| t.shares_bundled_name));
    assert_eq!(both.themes[0].scheme.background.to_string(), "#0b1b2a");
    assert_ne!(both.themes[0].scheme.background, purrminal_themes::tabby_default().background);
    let other = preview(PACK.replace("studio.ocean", "another.ocean").as_bytes()).unwrap();
    assert_eq!(original.themes[0].scheme, other.themes[0].scheme);
    assert_ne!(original.id, other.id);
}

#[test]
fn fingerprint_identifies_exact_input_and_never_replaces_pack_id() {
    let p = preview(PACK.as_bytes()).unwrap();
    // Git checkouts may use either line ending; both raw byte strings have a known digest.
    let lf = PACK.replace("\r\n", "\n");
    let crlf = lf.replace('\n', "\r\n");
    assert_eq!(preview(lf.as_bytes()).unwrap().sha256, "64c7b8b51ebccb8097216c72ca69e2af870d2c78bf9d9e400e74a7d624e68be3");
    assert_eq!(preview(crlf.as_bytes()).unwrap().sha256, "3c4fb490eec12d0c040dc02a01315c055b169bc698bfea6ef2ae4fbafe2079e6");
    let revision = preview(PACK.replace("#eef5fa", "#eef5fb").as_bytes()).unwrap();
    assert_eq!((p.id.as_str(), &p.version), (revision.id.as_str(), &revision.version));
    assert_ne!(p.sha256, revision.sha256);
    assert_ne!(p.themes[0].scheme.colors[15], revision.themes[0].scheme.colors[15]);
    let next = preview(PACK.replace("1.0.0", "1.1.0").as_bytes()).unwrap();
    assert_eq!(p.id, next.id);
    assert_ne!(p.version, next.version);
    let comments = preview(format!("\n# local note\n{PACK}").as_bytes()).unwrap();
    assert_ne!(p.sha256, comments.sha256);
    assert_eq!(p.themes[0].scheme, comments.themes[0].scheme);
}

#[test]
fn unknown_or_partial_contributions_reject_the_whole_pack_without_echo() {
    let entry = &PACK[PACK.find("[[themes]]").unwrap()..];
    let mut seventeen = PACK[..PACK.find("[[themes]]").unwrap()].to_owned();
    for i in 0..16 { seventeen.push_str(&entry.replace("twilight", &format!("a{i}"))); }
    assert_eq!(preview(seventeen.as_bytes()).unwrap().themes.len(), 16);
    seventeen.push_str(&entry.replace("twilight", "a16"));
    let bad = [
        PACK.replace("pack-v1", "pack-v2"),
        format!("private_fixture = true\n{PACK}"),
        format!("{PACK}\nprivate_fixture = 'not shown'\n"),
        format!("{PACK}\n{entry}"),
        two().replacen("id = \"dawn\"", "id = \"Private-ID\"", 1),
        two().replacen("\"#76aee2\"", "\"rgb:a/b/c\"", 1),
        PACK.replace("\"#76aee2\", ", ""),
        PACK.replace("\"#76aee2\",", "\"#76aee2\", \"#ffffff\","),
        PACK.replace("#0b1b2a", "#abc"),
        PACK.replace("#0b1b2a", "#私xyz"),
        PACK.replace("Ocean 夜色", "Ocean\\u001b"),
        PACK.replace("Ocean 夜色", "Ocean\\u202Ehidden"),
        PACK.replace("studio.ocean", "studio..ocean"),
        PACK.replace("studio.ocean", "Studio.ocean"),
        PACK.replace("studio.ocean", "single"),
        PACK.replace("1.0.0", "1.01.0"),
        PACK.replace("1.0.0", "1.0.0-pre"),
        PACK.replace("1.0.0", "4294967296.0.0"),
        format!("id = 'private_fixture'\n{PACK}"),
        format!("{}themes = []\n", &PACK[..PACK.find("[[themes]]").unwrap()]),
        seventeen,
    ];
    for case in bad {
        let e = preview(case.as_bytes()).unwrap_err();
        assert!(!e.contains("private_fixture"));
    }
    assert!(preview(&[0xff, 0xfe]).is_err());
}

#[test]
fn accepts_exact_size_limit_and_rejects_one_byte_more() {
    let mut bytes = PACK.as_bytes().to_vec();
    bytes.resize(MAX_BYTES, b' ');
    assert!(preview(&bytes).is_ok());
    bytes.push(b' ');
    assert!(preview(&bytes).is_err());
}

#[cfg(target_os = "linux")]
mod cli {
    use super::*;
    use std::{ffi::OsStr, fs, io, os::unix::fs::symlink, path::Path, process::{Command, Output, Stdio}};
    use std::time::{Duration, Instant};

    fn command(home: &Path) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_purrminal-theme-preview"));
        c.current_dir(home).env("HOME", home).env("XDG_CONFIG_HOME", home)
            .env("PURRMINAL_CONFIG", home.join("config.toml")).stdin(Stdio::null());
        c
    }
    fn run(home: &Path, arg: impl AsRef<OsStr>) -> Output {
        command(home).arg(arg).output().unwrap()
    }
    fn entries(path: &Path) -> Vec<(std::ffi::OsString, Vec<u8>)> {
        let mut r: Vec<_> = fs::read_dir(path).unwrap().map(|x| {
            let x = x.unwrap(); (x.file_name(), fs::read(x.path()).unwrap())
        }).collect();
        r.sort(); r
    }

    #[test]
    fn real_preview_outputs_swatches_and_leaves_configuration_and_source_untouched() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("config.toml"), b"not a valid configuration").unwrap();
        let name = "sample.toml";
        let original = PACK.replace("Twilight 海岸", "Tabby Default");
        fs::write(dir.path().join(name), &original).unwrap();
        let before = entries(dir.path());
        let output = run(dir.path(), name);
        assert!(output.status.success(), "{:?}", output.stderr);
        assert!(output.stderr.is_empty());
        let text = String::from_utf8(output.stdout).unwrap();
        let parsed = preview(original.as_bytes()).unwrap();
        for expected in ["Local theme pack preview (not installed)", "File: sample.toml", "Pack: Ocean 夜色",
            "ID: studio.ocean", "Version: 1.0.0", "Themes: 1", &parsed.sha256,
            "Local theme studio.ocean/twilight: Tabby Default (also a bundled name; this is the local contribution)",
            "Foreground #c3d5df  Background #0b1b2a  Cursor #eecb8f",
            "ANSI 0-15: #0b1b2a #be6369 #75a995 #d9b674 #538ac0 #9275b3 #54a4a5 #c3d5df #40576b #ed858b #98c9ae #f0cf92 #76aee2 #ba99d3 #7ac5c2 #eef5fa",
            "Preview only. No settings changed."] { assert!(text.contains(expected), "{expected}"); }
        assert!(!text.contains(dir.path().to_str().unwrap()));
        assert_eq!(before, entries(dir.path()));
    }

    #[test]
    fn contrast_uses_each_local_background_and_preserves_all_slots_without_settings() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let dark = PACK.replace("#0b1b2a", "#000000").replace("#c3d5df", "#ffffff")
            .replace("#eecb8f", "#000001").replace("#be6369", "#FF0000");
        let light = dark[dark.find("[[themes]]").unwrap()..].replace("twilight", "dawn")
            .replace("background = \"#000000\"", "background = \"#ffffff\"")
            .replace("cursor = \"#000001\"", "cursor = \"#000000\"");
        fs::write(d.join("private-pack"), format!("{dark}\n{light}")).unwrap();
        fs::write(d.join("config.toml"), "invalid private settings").unwrap();
        let before = entries(d);
        let result = command(d).args(["--contrast", "private-pack"]).output().unwrap();
        assert!(result.status.success() && result.stderr.is_empty(), "{}", String::from_utf8_lossy(&result.stderr));
        assert_eq!(entries(d), before);
        let out = String::from_utf8(result.stdout).unwrap();
        assert!(out.contains("Declared RGB only"));
        assert!(out.contains("No settings read or changed."));
        assert!(!out.contains("private") && !out.contains(d.to_str().unwrap()));
        assert!(!out.contains("Twilight 海岸"));
        let (dark, light) = out.split_once("studio.ocean/dawn  Background #ffffff\n").unwrap();
        assert!(dark.contains("studio.ocean/twilight  Background #000000\n"));
        for (section, matches) in [(dark, 1), (light, 2)] {
            let slots: Vec<_> = section.lines().filter(|s| s.starts_with("ANSI ")).collect();
            assert_eq!(slots.len(), 16);
            for (i, row) in slots.iter().enumerate() {
                assert!(row.starts_with(&format!("ANSI {i} ")), "{row}");
            }
            assert_eq!(section.matches("(same RGB as background)").count(), matches);
        }
        assert!(dark.contains("Foreground #ffffff  21.00:1\n"));
        assert!(dark.contains("Cursor     #000001   1.00:1\n"));
        assert!(dark.contains("ANSI 0     #000000   1.00:1 (same RGB as background)\n"));
        assert!(dark.contains("ANSI 1     #ff0000   5.25:1\n"));
        assert!(light.contains("Foreground #ffffff   1.00:1 (same RGB as background)\n"));
        assert!(light.contains("Cursor     #000000  21.00:1\n"));
        assert!(light.contains("ANSI 1     #ff0000   4.00:1\n"));
        assert!(light.contains("ANSI 7     #ffffff   1.00:1 (same RGB as background)\n"));
    }

    #[test]
    fn contrast_validates_the_whole_pack_and_accepts_only_one_explicit_file() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        fs::write(d.join("private-bad"), format!("{}\nprivate_field = true", two())).unwrap();
        let pair = two();
        let (before, after) = pair.rsplit_once("cursor = \"#eecb8f\"").unwrap();
        fs::write(d.join("private-incomplete"), format!("{before}{after}")).unwrap();
        fs::write(d.join("private-good"), PACK).unwrap();
        symlink("private-good", d.join("private-link")).unwrap();
        for args in [
            &["--contrast"][..], &["--contrast", "private-bad"], &["--contrast", "private-link"],
            &["--contrast", "private-incomplete"],
            &["--contrast", "--config"], &["--contrast", "private-good", "private-bad"],
        ] {
            let result = command(d).args(args).output().unwrap();
            assert!(!result.status.success() && result.stdout.is_empty(), "{args:?}");
            let err = String::from_utf8(result.stderr).unwrap();
            assert!(!err.contains("private") && !err.contains(d.to_str().unwrap()));
        }
        assert!(!d.join("config.toml").exists());
        assert!(String::from_utf8(run(d, "--help").stdout).unwrap().contains("--contrast FILE"));
    }

    #[test]
    fn rejects_invalid_files_options_and_links_with_no_partial_preview_or_writes() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        fs::create_dir(d.join("original")).unwrap();
        fs::write(d.join("original/file"), PACK).unwrap();
        symlink("original", d.join("alias-dir")).unwrap();
        symlink("original/file", d.join("alias-file")).unwrap();
        fs::write(d.join("invalid"), format!("{}\nprivate_fixture = true\n", two())).unwrap();
        fs::write(d.join("oversize"), vec![b' '; MAX_BYTES+1]).unwrap();
        for path in ["alias-dir/file", "alias-file", "invalid", "oversize", "missing", "original", "--install"] {
            let output = run(d, path);
            assert!(!output.status.success(), "{path}");
            assert!(output.stdout.is_empty(), "{path}");
            let error = String::from_utf8(output.stderr).unwrap();
            assert!(!error.contains("private_fixture") && !error.contains(d.to_str().unwrap()));
        }
        for args in [&[][..], &["original/file", "--install"][..]] {
            let out = command(d).args(args).output().unwrap();
            assert!(!out.status.success() && out.stdout.is_empty());
        }
        assert!(!d.join("config.toml").exists());
    }

    #[test]
    fn unusual_filename_cannot_emit_terminal_controls_or_parent_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("theme\nfile.toml");
        fs::write(&path, PACK).unwrap();
        let out = run(dir.path(), &path);
        assert!(out.status.success());
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.contains("File: (selected file)"));
        assert!(!text.contains(path.to_str().unwrap()));
        assert!(!text.contains("theme\nfile"));
    }

    #[test]
    fn rejects_fifo_without_waiting_for_a_writer() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        rustix::fs::mkfifoat(rustix::fs::CWD, dir.path().join("pipe"), rustix::fs::Mode::RUSR)?;
        let mut child = command(dir.path()).arg("pipe").stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        let start = Instant::now();
        while child.try_wait()?.is_none() {
            if start.elapsed() > Duration::from_secs(5) {
                let _ = child.kill(); let _ = child.wait();
                panic!("preview blocked on FIFO");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let out = child.wait_with_output()?;
        assert!(!out.status.success() && out.stdout.is_empty());
        Ok(())
    }
}
