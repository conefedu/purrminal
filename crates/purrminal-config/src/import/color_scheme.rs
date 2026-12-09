//! Tabby applies the RGB values of its selected scheme object, not the name:
//! https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-terminal/src/frontends/xtermFrontend.ts#L671-L686
//! Purrminal selects by name, so distinct same-named palettes need distinct
//! native names. Never shadow a built-in or steal another source reference.
use super::TabbySourceError;
use crate::{Appearance, CustomColorScheme};
use purrminal_themes::{find_scheme, ColorScheme, Rgb};
use serde_yaml::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Copy)]
enum Target {
    Catalog(usize),
    Dark,
    Light,
    Profile(usize),
}

impl Target {
    fn error(self, reason: &'static str) -> TabbySourceError {
        match self {
            Self::Catalog(i) => TabbySourceError::ColorSchemeRow {
                field: "terminal.customColorSchemes",
                row: i + 1,
                reason,
            },
            Self::Profile(i) => TabbySourceError::ColorSchemeRow {
                field: "profiles.terminalColorScheme",
                row: i + 1,
                reason,
            },
            Self::Dark | Self::Light => TabbySourceError::ColorScheme {
                field: if matches!(self, Self::Dark) {
                    "terminal.colorScheme"
                } else {
                    "terminal.lightColorScheme"
                },
                reason,
            },
        }
    }

    fn select(
        self,
        name: String,
        appearance: &mut Appearance,
        profiles: &mut BTreeMap<usize, String>,
    ) {
        match self {
            Self::Catalog(_) => {}
            Self::Dark => appearance.color_scheme = name,
            Self::Light => appearance.light_color_scheme = name,
            Self::Profile(i) => {
                profiles.insert(i, name);
            }
        }
    }
}

// Hash/equality are on the actual colors. The source spelling (#abc, #AABBCC,
// rgb:a/b/c) and display label are not part of the pixel values.
#[derive(Copy, Clone, PartialEq, Eq, Hash)]
struct Palette {
    foreground: Rgb,
    background: Rgb,
    cursor: Rgb,
    colors: [Rgb; 16],
}

impl Palette {
    fn read(v: &Value) -> Option<Self> {
        let rgb = |v: &Value| {
            let text = v.as_str()?.trim();
            if !text.is_ascii() {
                return None;
            }
            Rgb::parse(text)
        };
        let entries: &[Value; 16] = v.get("colors")?.as_sequence()?.as_slice().try_into().ok()?;
        let mut colors = [Rgb::new(0, 0, 0); 16];
        for (slot, value) in colors.iter_mut().zip(entries) {
            *slot = rgb(value)?;
        }
        Some(Self {
            foreground: rgb(v.get("foreground")?)?,
            background: rgb(v.get("background")?)?,
            cursor: rgb(v.get("cursor")?)?,
            colors,
        })
    }

    fn equals(self, s: &ColorScheme) -> bool {
        self.foreground == s.foreground
            && self.background == s.background
            && self.cursor == s.cursor
            && self.colors == s.colors
    }

    fn named(self, name: String) -> ColorScheme {
        ColorScheme {
            name,
            foreground: self.foreground,
            background: self.background,
            cursor: self.cursor,
            colors: self.colors,
        }
    }
}

#[derive(Default)]
struct Catalog {
    // Native lookup is ASCII case-insensitive; its validator additionally
    // checks Unicode lowercase names for duplicates. Avoid both conflicts.
    reserved: HashSet<String>,
    allocated: HashSet<String>,
    next_suffix: HashMap<String, usize>,
    variants: HashMap<String, HashMap<Palette, String>>,
}

impl Catalog {
    fn allocate(&mut self, name: &str) -> String {
        let base = name.to_lowercase();
        if find_scheme(name).is_none() && self.allocated.insert(base.clone()) {
            return name.to_owned();
        }
        let counter = self.next_suffix.entry(base).or_insert(1);
        loop {
            let n = *counter;
            *counter += 1;
            let candidate = if n == 1 {
                format!("{name} (imported)")
            } else {
                format!("{name} (imported {n})")
            };
            let key = candidate.to_lowercase();
            if !self.reserved.contains(&key)
                && find_scheme(&candidate).is_none()
                && self.allocated.insert(key)
            {
                return candidate;
            }
        }
    }

    fn define(&mut self, source_name: &str, palette: Palette, appearance: &mut Appearance) -> String {
        let key = source_name.to_ascii_lowercase();
        if let Some(name) = self.variants.get(&key).and_then(|variants| variants.get(&palette)) {
            return name.clone();
        }
        let name = if let Some(builtin) = find_scheme(source_name).filter(|s| palette.equals(s)) {
            builtin.name.clone()
        } else {
            let name = self.allocate(source_name);
            appearance.custom_color_schemes.push(
                CustomColorScheme::from_scheme(&palette.named(name.clone()))
            );
            name
        };
        self.variants.entry(key).or_default().insert(palette, name.clone());
        name
    }

    fn reference(&self, name: &str) -> Result<String, &'static str> {
        if let Some(builtin) = find_scheme(name) {
            return Ok(builtin.name.clone());
        }
        match self.variants.get(&name.to_ascii_lowercase()) {
            Some(variants) if variants.len() == 1 => Ok(variants.values().next().unwrap().clone()),
            Some(_) => Err("ambiguous name-only reference; supply the complete palette"),
            None => Err("unknown name-only reference; supply the complete palette"),
        }
    }
}

pub(super) fn import(
    root: &Value,
    appearance: &mut Appearance,
) -> Result<BTreeMap<usize, String>, TabbySourceError> {
    let mut entries = Vec::new();
    if let Some(t) = root.get("terminal") {
        if let Some(list) = t.get("customColorSchemes").filter(|v| !v.is_null()) {
            let rows = list.as_sequence().ok_or(TabbySourceError::ColorScheme {
                field: "terminal.customColorSchemes",
                reason: "expected a list of palettes",
            })?;
            entries.extend(rows.iter().enumerate().map(|(i, value)| (Target::Catalog(i), value)));
        }
        for (key, target) in [("colorScheme", Target::Dark), ("lightColorScheme", Target::Light)] {
            if let Some(v) = t.get(key).filter(|v| !v.is_null()) {
                entries.push((target, v));
            }
        }
    }
    if let Some(rows) = root.get("profiles").and_then(Value::as_sequence) {
        for (i, row) in rows.iter().enumerate() {
            if matches!(row.get("type").and_then(Value::as_str), Some("local" | "ssh" | "serial" | "telnet")) {
                if let Some(v) = row.get("terminalColorScheme").filter(|v| !v.is_null()) {
                    entries.push((Target::Profile(i), v));
                }
            }
        }
    }
    let mut catalog = Catalog::default();
    // A real later declaration named "X (imported)" must keep its name.
    catalog.reserved.extend(
        entries.iter()
            .filter_map(|(_, v)| v.get("name")?.as_str())
            .map(|s| s.trim().to_lowercase()),
    );
    let mut profiles = BTreeMap::new();
    let mut references = Vec::new();
    for (target, v) in entries {
        let map = v.as_mapping().ok_or_else(|| target.error("expected a palette object"))?;
        let name = match v.get("name") {
            Some(n) => n.as_str().map(str::trim).filter(|s| !s.is_empty())
                .ok_or_else(|| target.error("expected a nonempty name"))?,
            None => "Imported",
        };
        if map.len() == 1 && v.get("name").is_some() {
            references.push((target, name));
        } else {
            let palette = Palette::read(v).ok_or_else(|| target.error(
                "expected foreground, background, cursor and exactly 16 ANSI RGB colors",
            ))?;
            let name = catalog.define(name, palette, appearance);
            target.select(name, appearance, &mut profiles);
        }
    }
    // Resolve names only after parsing every definition, including profiles.
    for (target, name) in references {
        let selected = catalog.reference(name).map_err(|reason| target.error(reason))?;
        target.select(selected, appearance, &mut profiles);
    }
    Ok(profiles)
}
