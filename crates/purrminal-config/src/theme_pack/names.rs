//! A read-only first-placement proposal, not an install or ownership record.
use super::{pack_id, theme_id, Preview};
use crate::Config;
use std::collections::BTreeMap;

/// Consider the qualified name, then ` (2)` through ` (128)`, inclusive.
pub const MAX_NAME_CHOICES: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameClaim<'a> {
    Bundled,
    Custom { index: usize },
    GlobalDark,
    GlobalLight,
    /// A direct selection, not inheritance. IDs need not be unique.
    Profile { index: usize, id: &'a str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamePlanError {
    UnknownContribution,
    InvalidIdentity,
    NoFreeName,
}

#[derive(Debug)]
pub struct NativeNamePreview<'a> {
    /// Self-declared identity, never proof of origin or ownership.
    pub pack_id: &'a str,
    pub theme_id: &'a str,
    pub native_name: String,
    /// Existing rows or direct selectors matching the offered display label.
    /// A match does not necessarily mean its current RGB values would change.
    pub display_claims: Vec<NameClaim<'a>>,
    /// Occupied choices before the proposed name, in order (1 is the bare stem).
    pub skipped: Vec<(usize, Vec<NameClaim<'a>>)>,
}

fn ordinal(stem: &str, name: &str) -> Option<usize> {
    if !name.get(..stem.len())?.eq_ignore_ascii_case(stem) {
        return None;
    }
    let tail = &name[stem.len()..];
    if tail.is_empty() {
        return Some(1);
    }
    let digits = tail.strip_prefix(" (")?.strip_suffix(')')?;
    if digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = digits.parse().ok()?;
    (2..=MAX_NAME_CHOICES).contains(&n).then_some(n)
}

impl Preview {
    /// Propose a name for one explicitly selected ID without reading or writing settings.
    /// Deterministic for this config snapshot, independent of the pack version, digest and
    /// display labels. This is not an update of an existing installation or a grant to apply.
    pub fn preview_native_name<'a>(
        &'a self,
        config: &'a Config,
        selected_id: &str,
    ) -> Result<NativeNamePreview<'a>, NamePlanError> {
        if !pack_id(&self.id) {
            return Err(NamePlanError::InvalidIdentity);
        }
        let mut matches = self.themes.iter().filter(|t| t.id == selected_id);
        let theme = matches.next().ok_or(NamePlanError::UnknownContribution)?;
        if !theme_id(&theme.id) || matches.next().is_some() {
            return Err(NamePlanError::InvalidIdentity);
        }
        let stem = format!("{}/{}", self.id, theme.id);
        let mut display_claims = Vec::new();
        let mut occupied = BTreeMap::<usize, Vec<NameClaim<'a>>>::new();
        let mut record = |name: &str, claim| {
            if name.eq_ignore_ascii_case(&theme.scheme.name) {
                display_claims.push(claim);
            }
            // Only the custom catalog also checks Unicode lowercase duplicates
            // in Config::validate. Selector and display matching stay ASCII-only.
            let choice = match claim {
                NameClaim::Custom { .. } if !name.is_ascii() => ordinal(&stem, &name.to_lowercase()),
                _ => ordinal(&stem, name),
            };
            if let Some(n) = choice {
                occupied.entry(n).or_default().push(claim);
            }
        };

        // Mirror Config::find_color_scheme: raw catalog labels; trimmed incoming selectors.
        // Reserve even invalid/duplicate custom rows and unresolved direct selectors.
        for scheme in purrminal_themes::builtin_schemes() {
            record(&scheme.name, NameClaim::Bundled);
        }
        let a = &config.appearance;
        for (index, row) in a.custom_color_schemes.iter().enumerate() {
            record(&row.name, NameClaim::Custom { index });
        }
        record(a.color_scheme.trim(), NameClaim::GlobalDark);
        record(a.light_color_scheme.trim(), NameClaim::GlobalLight);
        for (index, profile) in config.profiles.iter().enumerate() {
            if let Some(name) = &profile.color_scheme {
                record(name.trim(), NameClaim::Profile { index, id: &profile.id });
            }
        }
        let free = (1..=MAX_NAME_CHOICES)
            .find(|n| !occupied.contains_key(n))
            .ok_or(NamePlanError::NoFreeName)?;
        Ok(NativeNamePreview {
            pack_id: &self.id,
            theme_id: &theme.id,
            native_name: if free == 1 { stem } else { format!("{stem} ({free})") },
            display_claims,
            skipped: occupied.into_iter().take_while(|(n, _)| *n < free).collect(),
        })
    }
}
