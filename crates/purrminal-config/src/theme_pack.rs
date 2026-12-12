//! Inspect a single declarative Purrminal theme pack. The byte parser has no I/O:
//! a pack cannot select a scheme, grant permissions or supply code to load.
use purrminal_themes::{ColorScheme, Rgb};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashSet;

mod names;
pub use names::{NameClaim, NamePlanError, NativeNamePreview, MAX_NAME_CHOICES};

pub const MAX_BYTES: usize = 32 * 1024;
const FORMAT: &str = "purrminal-theme-pack-v1";

#[derive(Debug)]
pub struct Preview {
    /// Self-declared ID, distinct from the display name. Not a publisher identity.
    pub id: String,
    pub name: String,
    pub version: String,
    /// Digest of the exact bytes read, not a signature or installation token.
    pub sha256: String,
    pub themes: Vec<Theme>,
}

#[derive(Debug)]
pub struct Theme {
    /// Qualified contribution identity is (pack ID, theme ID), never a name.
    pub id: String,
    pub scheme: ColorScheme,
    pub shares_bundled_name: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PackFile {
    format: String,
    id: String,
    name: String,
    version: String,
    themes: Vec<ThemeFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ThemeFile {
    id: String,
    name: String,
    foreground: String,
    background: String,
    cursor: String,
    colors: Vec<String>,
}

fn slug(s: &str) -> bool {
    !s.is_empty()
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && !s.ends_with('-')
        && !s.contains("--")
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn pack_id(s: &str) -> bool {
    s.len() <= 64 && s.contains('.') && s.split('.').all(slug)
}

fn theme_id(s: &str) -> bool {
    s.len() <= 48 && slug(s)
}

fn label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && s.trim() == s
        && s.chars().any(char::is_alphanumeric)
        && s.chars().all(|c| c.is_alphanumeric() || " -_.()".contains(c))
}

fn release(s: &str) -> bool {
    let mut parts = s.split('.');
    let numeric = |p: &str| {
        !p.is_empty()
            && (p == "0" || !p.starts_with('0'))
            && p.bytes().all(|b| b.is_ascii_digit())
            && p.parse::<u32>().is_ok()
    };
    (0..3).all(|_| parts.next().is_some_and(numeric)) && parts.next().is_none()
}

fn rgb(s: &str) -> Result<Rgb, &'static str> {
    // Validate ASCII bytes before the shared parser slices its fixed-width hex input.
    if s.len() == 7 && s.starts_with('#') && s.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit) {
        if let Some(color) = Rgb::parse(s) {
            return Ok(color);
        }
    }
    Err("Each color must be #RRGGBB.")
}

/// A malformed contribution rejects the whole file. Errors never echo paths,
/// raw TOML or even an unknown key from the selected file.
pub fn preview(bytes: &[u8]) -> Result<Preview, &'static str> {
    if bytes.len() > MAX_BYTES {
        return Err("Theme pack exceeds 32 KiB.");
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "Theme pack must be UTF-8.")?;
    let pack: PackFile = toml::from_str(text).map_err(|_|
        "Invalid theme pack. Use the documented TOML fields and exactly 16 ANSI colors per theme.")?;
    if pack.format != FORMAT {
        return Err("Unsupported theme pack format.");
    }
    if !pack_id(&pack.id) {
        return Err("Use a lowercase dotted pack ID, for example studio.ocean.");
    }
    if !release(&pack.version) {
        return Err("Pack version must be a numeric major.minor.patch release.");
    }
    if !label(&pack.name) {
        return Err("Invalid pack display name.");
    }
    if !(1..=16).contains(&pack.themes.len()) {
        return Err("Expected 1 to 16 themes.");
    }
    let mut ids = HashSet::new();
    let mut themes = Vec::with_capacity(pack.themes.len());
    for item in pack.themes {
        if !theme_id(&item.id) || !ids.insert(item.id.clone()) {
            return Err("Use distinct lowercase theme IDs within the pack.");
        }
        if !label(&item.name) {
            return Err("Invalid theme display name.");
        }
        // Do not deserialize a tuple: some TOML deserializers ignore trailing elements.
        if item.colors.len() != 16 {
            return Err("Each theme requires exactly 16 ANSI colors.");
        }
        let mut colors = [Rgb::new(0, 0, 0); 16];
        for (dst, value) in colors.iter_mut().zip(&item.colors) {
            *dst = rgb(value)?;
        }
        themes.push(Theme {
            id: item.id,
            shares_bundled_name: purrminal_themes::find_scheme(&item.name).is_some(),
            scheme: ColorScheme {
                name: item.name,
                foreground: rgb(&item.foreground)?,
                background: rgb(&item.background)?,
                cursor: rgb(&item.cursor)?,
                colors,
            },
        });
    }
    Ok(Preview {
        id: pack.id,
        name: pack.name,
        version: pack.version,
        sha256: format!("{:x}", Sha256::digest(bytes)),
        themes,
    })
}

/// Read exactly the one selected regular file for preview, without retaining its path.
/// Linux 5.6+ with procfs; there is intentionally no less restrictive fallback.
#[cfg(target_os = "linux")]
pub fn read_file(path: &std::path::Path) -> Result<Preview, &'static str> {
    let bytes = read_bytes(path, MAX_BYTES)
        .map_err(|_| "Select one regular local file (no symlink in the path), at most 32 KiB.")?;
    preview(&bytes)
}

/// Load only the explicitly passed, versioned native settings snapshot for name-impact
/// preview. Do not discover a config path, substitute defaults on failure, or persist.
#[cfg(target_os = "linux")]
pub fn read_name_preview_config(path: &std::path::Path) -> Result<crate::Config, &'static str> {
    const MAX_CONFIG_BYTES: usize = 1024 * 1024;
    const BAD: &str = "Select a regular native settings file with a supported version (no links; at most 1 MiB).";
    let bytes = read_bytes(path, MAX_CONFIG_BYTES).map_err(|_| BAD)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| BAD)?;
    let table: toml::Table = text.parse().map_err(|_| BAD)?;
    // Unknown/empty files without a version might otherwise parse as legacy defaults.
    if !table.contains_key("version") { return Err(BAD); }
    let version = crate::supported_version(&table).map_err(|_| BAD)?;
    crate::Config::from_versioned_table(table, version).map_err(|_| BAD)
}

#[cfg(target_os = "linux")]
fn read_bytes(path: &std::path::Path, limit: usize) -> Result<Vec<u8>, ()> {
    use rustix::fs::{openat2, Mode, OFlags, ResolveFlags, CWD};
    use std::fs::File;
    use std::io::Read as _;
    use std::os::{fd::AsRawFd, unix::fs::MetadataExt};

    // First pin the object without opening a device or FIFO for I/O. Resolve
    // all user path components without following links, not just the basename.
    let pinned = File::from(openat2(
        CWD, path, OFlags::PATH | OFlags::CLOEXEC, Mode::empty(), ResolveFlags::NO_SYMLINKS,
    ).map_err(|_| ())?);
    let meta = pinned.metadata().map_err(|_| ())?;
    if !meta.is_file() || meta.len() > limit as u64 {
        return Err(());
    }
    // Reopen the same pinned inode via procfs, not the potentially replaced filename.
    let file = File::open(format!("/proc/self/fd/{}", pinned.as_raw_fd())).map_err(|_| ())?;
    let opened = file.metadata().map_err(|_| ())?;
    if !opened.is_file() || (opened.dev(), opened.ino()) != (meta.dev(), meta.ino()) {
        return Err(());
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes).map_err(|_| ())?;
    if bytes.len() > limit { return Err(()); }
    Ok(bytes)
}

#[cfg(not(target_os = "linux"))]
pub fn read_file(_: &std::path::Path) -> Result<Preview, &'static str> {
    Err("Local theme file preview is currently available on Linux only.")
}
