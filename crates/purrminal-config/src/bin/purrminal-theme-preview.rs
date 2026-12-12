//! Read-only inspection of one explicitly named local theme pack.
use std::process::ExitCode;

const USAGE: &str = "Usage: purrminal-theme-preview FILE\n       purrminal-theme-preview --name-impact THEME_ID --config NATIVE_SETTINGS FILE\nPreview one local theme pack (Linux). Name impact reads only the explicit versioned native settings file (1 MiB max). Nothing is installed or selected.";

#[cfg(target_os = "linux")]
fn run(path: &std::path::Path) -> Result<(), &'static str> {
    use std::fmt::Write as _;
    use std::io::Write as _;
    let pack = purrminal_config::theme_pack::read_file(path)?;

    // Do not disclose parent directories, or emit control/bidi characters from a filename.
    let basename = path.file_name().and_then(|p| p.to_str())
        .filter(|s| s.len() <= 128 && s.chars().all(|c| c.is_alphanumeric() || " -_.()".contains(c)))
        .unwrap_or("(selected file)");
    let mut out = format!("Local theme pack preview (not installed)\nFile: {basename}\nPack: {}\nID: {}\nVersion: {}\nFile SHA-256: {}\nThemes: {}\n",
        pack.name, pack.id, pack.version, pack.sha256, pack.themes.len());
    for theme in pack.themes {
        let s = theme.scheme;
        let note = if theme.shares_bundled_name {
            " (also a bundled name; this is the local contribution)"
        } else {
            ""
        };
        let _ = writeln!(out, "\nLocal theme {}/{}: {}{}", pack.id, theme.id, s.name, note);
        let _ = writeln!(out, "Foreground {}  Background {}  Cursor {}", s.foreground, s.background, s.cursor);
        out.push_str("ANSI 0-15:");
        for color in s.colors {
            let _ = write!(out, " {color}");
        }
        out.push('\n');
    }
    out.push_str("\nPreview only. No settings changed.\n");
    std::io::stdout().lock().write_all(out.as_bytes()).map_err(|_| "Could not print preview.")
}

#[cfg(not(target_os = "linux"))]
fn run(_: &std::path::Path) -> Result<(), &'static str> {
    Err("Local theme file preview is currently available on Linux only.")
}

#[cfg(target_os = "linux")]
fn impact(id: &std::ffi::OsStr, cfg: &std::path::Path, file: &std::path::Path) -> Result<(), &'static str> {
    use std::io::Write as _;
    use purrminal_config::theme_pack::{read_file, read_name_preview_config, NamePlanError};
    let id = id.to_str().ok_or("Unknown theme ID in the selected pack.")?;
    let pack = read_file(file)?;
    let config = read_name_preview_config(cfg)?;
    let result = pack.preview_native_name(&config, id).map_err(|e| match e {
        NamePlanError::UnknownContribution => "Unknown theme ID in the selected pack.",
        NamePlanError::InvalidIdentity => "Invalid theme identity in the selected pack.",
        NamePlanError::NoFreeName => "All 128 proposed native names are reserved.",
    })?;
    // Only validated, qualified ASCII IDs and counts. Never print settings paths,
    // profile IDs/names or the untrusted input argument, even in an error.
    let out = format!("Theme name impact (dry run)\nProposed native name: {}\nExisting display-name matches: {}\nReserved name choices skipped: {}\nNothing installed or selected. No settings changed.\n",
        result.native_name, result.display_claims.len(), result.skipped.len());
    std::io::stdout().lock().write_all(out.as_bytes()).map_err(|_| "Could not print preview.")
}

#[cfg(not(target_os = "linux"))]
fn impact(_: &std::ffi::OsStr, _: &std::path::Path, _: &std::path::Path) -> Result<(), &'static str> {
    Err("Local theme file preview is currently available on Linux only.")
}

fn main() -> ExitCode {
    use std::path::Path;
    let args: Vec<_> = std::env::args_os().skip(1).take(6).collect();
    let operand = |s: &std::ffi::OsStr| !s.is_empty() && !s.as_encoded_bytes().starts_with(b"-");
    let result = match args.as_slice() {
        [p] if p == "--help" || p == "-h" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        [p] if operand(p) => run(Path::new(p)),
        [mode, id, flag, cfg, file] if mode == "--name-impact" && flag == "--config" &&
            operand(id) && operand(cfg) && operand(file) => impact(id, Path::new(cfg), Path::new(file)),
        _ => Err(USAGE),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => { eprintln!("{e}"); ExitCode::FAILURE }
    }
}
