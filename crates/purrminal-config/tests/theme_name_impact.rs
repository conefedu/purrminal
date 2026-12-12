use purrminal_config::{
    theme_pack::{preview, NameClaim, NamePlanError, MAX_NAME_CHOICES},
    Config, CustomColorScheme, Profile, ProfileKind, SshOptions,
};
use purrminal_themes::{find_scheme, ColorScheme};

const PACK: &str = include_str!("fixtures/theme-pack.toml");
const STEM: &str = "studio.ocean/twilight";

fn row(name: &str) -> CustomColorScheme {
    let mut row = CustomColorScheme::from_scheme(find_scheme("Dracula").unwrap());
    row.name = name.into();
    row
}
fn palettes(c: &Config) -> Vec<ColorScheme> {
    std::iter::once(None).chain(c.profiles.iter().map(Some))
        .flat_map(|p| [true, false].map(|dark| c.color_scheme_for(p, dark))).collect()
}

#[test]
fn qualified_name_avoids_existing_and_dangling_selectors_without_changing_any_palette() {
    let pack = preview(PACK.replace("Twilight 海岸", "Twilight").as_bytes()).unwrap();
    let mut config = Config::default();
    config.appearance.color_scheme = " tWiLiGht ".into();
    config.appearance.light_color_scheme = "Afterglow".into();
    config.appearance.custom_color_schemes.push(row(STEM));
    config.profiles[0].color_scheme = Some("  STUDIO.OCEAN/TWILIGHT (2) ".into());
    let mut second = Profile::new(&config.profiles[0].id, "Independent row", ProfileKind::Ssh(SshOptions::default()));
    second.color_scheme = Some("studio.ocean/twilight (2)".into());
    config.profiles.push(second);
    let before = config.clone();
    let bytes = toml::to_string(&config).unwrap();
    let colors = palettes(&config);
    assert_eq!(colors.len(), 6);
    assert_eq!(colors[0].background.to_string(), "#141414");
    assert_eq!(pack.themes[0].scheme.background.to_string(), "#0b1b2a");
    assert!(config.find_color_scheme("studio.ocean/twilight (2)").is_none());

    let impact = pack.preview_native_name(&config, "twilight").unwrap();
    assert_eq!((impact.pack_id, impact.theme_id), ("studio.ocean", "twilight"));
    assert_eq!(impact.native_name, "studio.ocean/twilight (3)");
    assert_eq!(impact.display_claims, [NameClaim::Bundled, NameClaim::GlobalDark]);
    assert_eq!(impact.skipped[0], (1, vec![NameClaim::Custom { index: 0 }]));
    assert_eq!(impact.skipped[1], (2, vec![
        NameClaim::Profile { index: 0, id: "local:default" },
        NameClaim::Profile { index: 1, id: "local:default" },
    ]));
    assert_eq!(config, before);
    assert_eq!(toml::to_string(&config).unwrap(), bytes);
    assert_eq!(palettes(&config), colors);

    // Independent counterfactual: append only to a clone; check every real effective
    // palette rather than merely asserting selections have the same text.
    let mut simulated: Config = toml::from_str(&bytes).unwrap();
    let mut offered = CustomColorScheme::from_scheme(&pack.themes[0].scheme);
    offered.name = impact.native_name;
    simulated.appearance.custom_color_schemes.push(offered);
    assert_eq!(palettes(&simulated), colors);
    assert_eq!(simulated.find_color_scheme("studio.ocean/twilight (3)").unwrap().background,
               pack.themes[0].scheme.background);
}

#[test]
fn direct_dark_and_light_only_mark_direct_slots_and_raw_duplicates_still_reserve_names() {
    let pack = preview(PACK.as_bytes()).unwrap();
    let mut c = Config::default();
    let mut invalid = row(STEM);
    invalid.colors.clear();
    c.appearance.custom_color_schemes = vec![invalid, row("STUDIO.OCEAN/TWILIGHT"),
        row(" studio.ocean/twilight (3) ")];
    c.appearance.color_scheme = format!("  {STEM} (2)  ");
    c.appearance.light_color_scheme = format!("{STEM} (2)");
    assert!(c.find_color_scheme(STEM).is_none());
    let impact = pack.preview_native_name(&c, "twilight").unwrap();
    assert_eq!(impact.native_name, format!("{STEM} (3)"));
    assert_eq!(impact.skipped, [
        (1, vec![NameClaim::Custom { index: 0 }, NameClaim::Custom { index: 1 }]),
        (2, vec![NameClaim::GlobalDark, NameClaim::GlobalLight]),
    ]);
    assert!(c.find_color_scheme(&impact.native_name).is_none());
}

#[test]
fn selection_is_a_unique_declared_id_not_label_index_or_digest() {
    let base = preview(PACK.as_bytes()).unwrap();
    let cfg = Config::default();
    let a = base.preview_native_name(&cfg, "twilight").unwrap();
    for updated in [PACK.replace("Twilight 海岸", "Renamed"), PACK.replace("1.0.0", "2.0.0"),
                    PACK.replace("#eef5fa", "#010203")] {
        let revision = preview(updated.as_bytes()).unwrap();
        assert_ne!(revision.sha256, base.sha256);
        assert_eq!(revision.preview_native_name(&cfg, "twilight").unwrap().native_name, a.native_name);
    }
    let next = preview(PACK.replace("studio.ocean", "another.ocean").as_bytes()).unwrap();
    assert_eq!(next.preview_native_name(&cfg, "twilight").unwrap().native_name, "another.ocean/twilight");
    let entry = &PACK[PACK.find("[[themes]]").unwrap()..];
    let mut two = preview(format!("{PACK}\n{}", entry.replace("id = \"twilight\"", "id = \"dawn\"")).as_bytes()).unwrap();
    assert_eq!(two.preview_native_name(&cfg, "dawn").unwrap().native_name, "studio.ocean/dawn");
    for id in ["", "missing", "Twilight 海岸", "TWILIGHT"] {
        assert_eq!(two.preview_native_name(&cfg, id).unwrap_err(), NamePlanError::UnknownContribution);
    }
    // Preview fields are public, so mutated non-parser input must not become a path/name.
    two.themes[1].id = "twilight".into();
    assert_eq!(two.preview_native_name(&cfg, "twilight").unwrap_err(), NamePlanError::InvalidIdentity);
    two.id = "../unsafe".into();
    assert_eq!(two.preview_native_name(&cfg, "twilight").unwrap_err(), NamePlanError::InvalidIdentity);
}

#[test]
fn first_free_canonical_suffix_wins_and_exhaustion_refuses_without_mutation() {
    let pack = preview(PACK.as_bytes()).unwrap();
    let mut c=Config::default();
    c.appearance.custom_color_schemes.push(row(STEM));
    for suffix in [" (3)", " (02)", " (+2)", " (2) ", " (２)", " (2)tail", " (184467440737095516166)", "x (2)"] {
        c.appearance.custom_color_schemes.push(row(&format!("{STEM}{suffix}")));
    }
    c.appearance.custom_color_schemes.push(row("studio.ocean/twili海"));
    let first=pack.preview_native_name(&c, "twilight").unwrap();
    assert_eq!(first.native_name, format!("{STEM} (2)"));
    assert_eq!(first.skipped.len(),1);
    for i in 2..=MAX_NAME_CHOICES {c.appearance.custom_color_schemes.push(row(&format!("{STEM} ({i})")));}
    let before=c.clone();
    assert_eq!(pack.preview_native_name(&c, "twilight").unwrap_err(), NamePlanError::NoFreeName);
    assert_eq!(c,before);
}

#[test]
fn proposed_name_does_not_create_a_unicode_duplicate_in_the_custom_catalog() {
    let pack = preview(PACK.replace("studio.ocean", "studio.ink").as_bytes()).unwrap();
    let mut config = Config::default();
    config.appearance.custom_color_schemes = vec![
        row("studio.inK/twilight"),
        row("STUDIO.INK/TWILIGHT (2)"),
    ];
    // The Kelvin sign lowercases to k for validation, not for selector lookup.
    config.profiles[0].color_scheme = Some("studio.inK/twilight (3)".into());
    let palettes_before = palettes(&config);
    let issues_before = config.validate();
    let impact = pack.preview_native_name(&config, "twilight").unwrap();
    assert_eq!(impact.native_name, "studio.ink/twilight (3)");
    assert_eq!(impact.skipped, [
        (1, vec![NameClaim::Custom { index: 0 }]),
        (2, vec![NameClaim::Custom { index: 1 }]),
    ]);
    let mut offered = CustomColorScheme::from_scheme(&pack.themes[0].scheme);
    offered.name = impact.native_name;
    config.appearance.custom_color_schemes.push(offered);
    assert_eq!(config.validate(), issues_before);
    assert_eq!(palettes(&config), palettes_before);
}
