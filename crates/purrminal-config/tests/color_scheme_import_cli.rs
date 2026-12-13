//! Synthetic, offline YAML -> real import CLI -> on-disk TOML -> effective palette.
use purrminal_config::{Config, CustomColorScheme};
use purrminal_themes::{find_scheme, Rgb};
use std::{fs, process::Command};

fn run(yaml: &str) -> (Config, String, String) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("src.yaml"), yaml).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .args(["src.yaml", "out.toml"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let warnings = String::from_utf8(result.stderr).unwrap();
    assert!(result.status.success(), "{warnings}");
    let toml = fs::read_to_string(dir.path().join("out.toml")).unwrap();
    (Config::from_toml_str(&toml).unwrap(), toml, warnings)
}

fn flow(c: &CustomColorScheme) -> String {
    format!("{{name: {:?}, foreground: {:?}, background: {:?}, cursor: {:?}, colors: {:?}}}",
        c.name, c.foreground, c.background, c.cursor, c.colors)
}

#[test]
fn edited_builtin_keeps_every_rgb_without_shadowing_bare_or_exact_builtin_references() {
    let builtin = find_scheme("Dracula").unwrap();
    let original = CustomColorScheme::from_scheme(builtin);
    let mut edited = original.clone();
    edited.name = "dRaCuLa".into();
    edited.colors[7] = "#09b".into();
    let mut next = edited.clone();
    next.name = "Dracula (imported)".into();
    next.background = "#345".into();
    let yaml = format!(
        "terminal:\n  colorScheme: {}\n  lightColorScheme: {{name: DRACULA}}\nprofiles:\n  - {{type: local, id: exact, terminalColorScheme: {}}}\n  - {{type: local, id: other, terminalColorScheme: {}}}\n",
        flow(&edited), flow(&original), flow(&next)
    );
    let (cfg, toml, _) = run(&yaml);
    assert_eq!(run(&yaml).1, toml);
    let actual = cfg.color_scheme_for(None, true);
    assert_eq!(actual.name, "dRaCuLa (imported 2)");
    let mut expected = builtin.clone();
    expected.name = actual.name.clone();
    expected.colors[7] = Rgb::new(0, 0x99, 0xbb);
    assert_eq!(actual, expected);
    assert_eq!(cfg.color_scheme_for(None, false), *builtin);
    assert_eq!(cfg.color_scheme_for(cfg.profile("exact"), true), *builtin);
    assert_eq!(cfg.find_color_scheme("DRACULA").unwrap(), *builtin);
    let other = cfg.color_scheme_for(cfg.profile("other"), true);
    assert_eq!(other.name, "Dracula (imported)");
    assert_eq!(other.background, Rgb::new(0x33, 0x44, 0x55));
    assert_eq!(cfg.appearance.custom_color_schemes.len(), 2);
}

#[test]
fn case_collisions_keep_distinct_palettes_deduplicate_equal_rgbs_and_resolve_forward_references() {
    let mut a = CustomColorScheme::from_scheme(find_scheme("Dracula").unwrap());
    a.name = "Paper".into();
    a.foreground = "#abc".into();
    let mut b = a.clone();
    b.name = "pAPER".into();
    b.cursor = "#123".into();
    let mut again = a.clone();
    again.name = "PAPER".into();
    again.foreground = "#AaBbCc".into();
    let mut unique = a.clone();
    unique.name = "独有".into();
    let yaml = format!("terminal:\n  customColorSchemes: [{}]\n  colorScheme: {}\n  lightColorScheme: {}\nprofiles:\n  - {{type: local, id: a, terminalColorScheme: {}}}\n  - {{type: local, id: forward, terminalColorScheme: {{name: 独有}}}}\n  - {{type: local, id: definition, terminalColorScheme: {}}}\n",
        flow(&a), flow(&b), flow(&again), flow(&a), flow(&unique));
    let (cfg, _, _) = run(&yaml);
    assert_eq!(cfg.appearance.custom_color_schemes.len(), 3);
    assert_eq!(cfg.appearance.color_scheme, "pAPER (imported)");
    assert_eq!(cfg.appearance.light_color_scheme, "Paper");
    assert_eq!(cfg.color_scheme_for(None, true).cursor, Rgb::new(0x11, 0x22, 0x33));
    assert_eq!(cfg.color_scheme_for(None, false).foreground, Rgb::new(0xaa, 0xbb, 0xcc));
    assert_eq!(cfg.profile("a").unwrap().color_scheme.as_deref(), Some("Paper"));
    assert_eq!(cfg.profile("forward").unwrap().color_scheme.as_deref(), Some("独有"));
}

fn reject(yaml: &str, field: &str, reason: &str) {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src.yaml");
    let existing = dir.path().join("keep.toml");
    fs::write(&src, yaml).unwrap();
    fs::write(&existing, "existing settings\n").unwrap();
    for destination in ["-", "new.toml", "keep.toml"] {
        let result = Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
            .args(["--force", "src.yaml", destination])
            .current_dir(dir.path()).output().unwrap();
        assert!(!result.status.success(), "{field} unexpectedly converted");
        assert!(result.stdout.is_empty());
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(error.contains(field) && error.contains(reason), "{error}");
        assert!(!error.contains("PRIVATE_MARKER"));
        assert!(!dir.path().join("new.toml").exists());
        assert_eq!(fs::read_to_string(&src).unwrap(), yaml);
        assert_eq!(fs::read_to_string(&existing).unwrap(), "existing settings\n");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}

#[test]
fn malformed_explicit_colors_never_become_name_only_selections_or_leak_values() {
    let mut palette = CustomColorScheme::from_scheme(find_scheme("Dracula").unwrap());
    let reason = "exactly 16 ANSI RGB colors";
    reject("terminal: {colorScheme: {name: Dracula, foreground: PRIVATE_MARKER}}", "terminal.colorScheme", reason);
    reject("terminal: {lightColorScheme: {name: Dracula, colors: null}}", "terminal.lightColorScheme", reason);
    palette.cursor = "#é1".into();
    reject(&format!("terminal: {{customColorSchemes: [{}]}}", flow(&palette)), "terminal.customColorSchemes row 1", reason);
    palette.cursor = "#012".into();
    let mixed = flow(&palette).replace("colors: [", "colors: [false, ");
    reject(&format!("profiles:\n  - {{type: local}}\n  - {{type: local, terminalColorScheme: {mixed}}}\n"), "profiles.terminalColorScheme row 2", reason);
}

#[test]
fn bare_reference_to_unknown_or_ambiguous_source_is_rejected_before_any_output() {
    let mut a = CustomColorScheme::from_scheme(find_scheme("Dracula").unwrap());
    a.name = "Custom".into();
    let mut b = a.clone();
    b.name = "CUSTOM".into();
    b.colors[0] = "#abc".into();
    let library = format!("terminal: {{customColorSchemes: [{}, {}]}}", flow(&a), flow(&b));
    for (reference, why) in [("cUsToM", "ambiguous"), ("CUSTOM (imported)", "unknown")] {
        reject(&format!("{library}\nprofiles:\n  - {{type: local, terminalColorScheme: {{name: '{reference}'}}}}\n"), "profiles.terminalColorScheme row 1", why);
    }
}

#[test]
fn tabby_base16_default_dark_keeps_its_builtin_identity_when_extensions_are_inactive() {
    let builtin = find_scheme("Base16 Default Dark").unwrap();
    let mut source = CustomColorScheme::from_scheme(builtin);
    source.colors.extend(
        ["#dc9656", "#a16946", "#282828", "#383838", "#b8b8b8", "#e8e8e8"].map(String::from),
    );
    for mode in ["", "paletteGenerate: false,", "paletteGenerate: null,"] {
        let yaml = format!("terminal: {{{mode} colorScheme: {}}}", flow(&source));
        let (cfg, _, warnings) = run(&yaml);
        assert_eq!(cfg.color_scheme_for(None, true), *builtin);
        assert!(cfg.appearance.custom_color_schemes.is_empty());
        assert_eq!(warnings.matches("extended ANSI colors").count(), 1);
    }
}

#[test]
fn only_the_inactive_tail_is_omitted_across_palette_targets() {
    let mut original = CustomColorScheme::from_scheme(find_scheme("Dracula").unwrap());
    original.name = "Paper".into();
    original.colors[15] = "#123456".into();
    let mut extended = original.clone();
    extended.colors.resize(256, "#abcdef".into());
    let mut short = original.clone();
    short.colors.push("#789".into());
    let yaml = format!(
        "terminal:\n  customColorSchemes: [{}]\n  lightColorScheme: {}\nprofiles:\n  - {{type: local, id: a, terminalColorScheme: {}}}\n",
        flow(&extended), flow(&short), flow(&extended)
    );
    let (cfg, _, warnings) = run(&yaml);
    assert_eq!(cfg.appearance.custom_color_schemes, [original]);
    assert_eq!(cfg.color_scheme_for(None, false).name, "Paper");
    assert_eq!(cfg.color_scheme_for(cfg.profile("a"), true).name, "Paper");
    assert_eq!(warnings.matches("extended ANSI colors").count(), 1);
}

#[test]
fn never_discard_active_uncertain_invalid_or_oversized_extensions() {
    let mut p = CustomColorScheme::from_scheme(find_scheme("Dracula").unwrap());
    p.colors.push("#aabbcc".into());
    let check = |mode: &str, p: &CustomColorScheme| {
        reject(
            &format!("terminal: {{{mode} colorScheme: {}}}", flow(p)),
            "terminal.colorScheme",
            "exactly 16 ANSI RGB colors",
        );
    };
    for mode in ["paletteGenerate: true,", "paletteGenerate: 'false',", "<<: {paletteGenerate: true},"] {
        check(mode, &p);
    }
    for bad in ["PRIVATE_MARKER", "#é1", "#+a1234", "#12"] {
        p.colors[16] = bad.into();
        check("", &p);
    }
    p.colors.resize(257, "#000".into());
    p.colors[16] = "#abc".into();
    check("paletteGenerate: false,", &p);
}

#[test]
fn ambiguous_yaml_keys_never_hide_generation_of_extended_colors() {
    let mut p = CustomColorScheme::from_scheme(find_scheme("Dracula").unwrap());
    p.colors.push("#abcdef".into());
    let reason = "exactly 16 ANSI RGB colors";
    reject(
        &format!("terminal:\n  ? [paletteGenerate]\n  : true\n  colorScheme: {}\n", flow(&p)),
        "terminal.colorScheme",
        reason,
    );
    reject(
        &format!(
            "? [terminal]\n: {{paletteGenerate: true}}\nprofiles:\n  - {{type: local, id: a, terminalColorScheme: {}}}\n",
            flow(&p)
        ),
        "profiles.terminalColorScheme row 1",
        reason,
    );
}
