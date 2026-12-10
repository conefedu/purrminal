//! Read-only inspection of one explicitly named local theme pack.
use std::process::ExitCode;

const USAGE: &str = "Usage: purrminal-theme-preview FILE\nPreview one local theme pack (Linux). Nothing is installed or selected.";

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

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    let single = args.next().is_none();
    match first {
        Some(p) if single && (p == "--help" || p == "-h") => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some(p) if single && !p.is_empty() && !p.as_encoded_bytes().starts_with(b"-") => {
            match run(std::path::Path::new(&p)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            }
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::FAILURE
        }
    }
}
