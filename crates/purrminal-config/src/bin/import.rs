//! `purrminal-config-import [TABBY_CONFIG_YAML] [OUT_TOML]`
//!
//! Converts a Tabby config.yaml into a purrminal config.toml. Defaults to
//! Tabby's config location and purrminal's config path. Refuses to
//! overwrite an existing output unless `--force` is given. The input YAML is
//! never an output destination; `-` prints to stdout.
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn check_output_path(input: &Path, output: &Path) -> io::Result<()> {
    let source = fs::canonicalize(input)?;
    // save() also creates the output directory. Prepare it before comparing:
    // "new/../source.yaml" may only resolve once "new" exists.
    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    match fs::canonicalize(output) {
        Ok(path) if path == source => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the input YAML cannot also be the output; choose another path or '-'",
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

const ORIGIN_MODE: &str = "--inspect-profile-origins";
const USAGE: &str = "usage: purrminal-config-import [--force] [TABBY_CONFIG_YAML] [OUT_TOML|-]
       purrminal-config-import --inspect-profile-origins < TABBY_CONFIG_YAML";

/// Separate, bounded stdin-only inspection. Never take the usual default
/// input/output paths, echo raw config diagnostics, or save the config.
fn inspect_origins() -> Result<(), &'static str> {
    const MAX_BYTES: u64 = 1024 * 1024;
    const MAX_ROWS: usize = 4096;
    let mut data = Vec::new();
    io::stdin().lock().take(MAX_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|_| "cannot read YAML from stdin")?;
    if data.len() as u64 > MAX_BYTES {
        return Err("source exceeds the 1 MiB inspection limit");
    }
    let text = std::str::from_utf8(&data).map_err(|_| "source is not UTF-8")?;
    use purrminal_config::{import::TabbySourceError, ConfigError};
    let report = purrminal_config::import::import_tabby_yaml(text).map_err(|e| match e {
        ConfigError::DuplicateImportedProfileId { .. } => "duplicate profile IDs; no rows reported",
        ConfigError::TabbySource(TabbySourceError::Encrypted) => "encrypted source; no rows reported",
        _ => "cannot inspect this Tabby source; no rows reported",
    })?;
    let origins = report.profile_origins();
    if origins.len() > MAX_ROWS {
        return Err("source exceeds the 4096-row inspection limit");
    }
    let mut out = io::stdout().lock();
    let write_failed = |_| "cannot write inspection to stdout";
    writeln!(out, "source-table source-row source-type source-id-form output-row")
        .map_err(write_failed)?;
    if let Some(slot) = report.fallback_output_row() {
        writeln!(out, "(generated-fallback) - - - {slot}").map_err(write_failed)?;
    }
    for row in origins {
        write!(out, "{} {} {} {} ", row.table.path(), row.source_row,
            row.source_type.label(), row.source_id.label()).map_err(write_failed)?;
        if let Some(slot) = row.output_row {
            writeln!(out, "{slot}").map_err(write_failed)?;
        } else {
            writeln!(out, "(skipped)").map_err(write_failed)?;
        }
    }
    out.flush().map_err(write_failed)
}

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == ORIGIN_MODE) {
        if args.len() != 1 {
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        }
        return match inspect_origins() {
            Ok(()) => ExitCode::SUCCESS,
            Err(msg) => {
                eprintln!("{msg}");
                ExitCode::FAILURE
            }
        };
    }
    let force = args.iter().any(|a| a == "--force" || a == "-f");
    args.retain(|a| a != "--force" && a != "-f");
    if args.iter().any(|a| a == "-h" || a == "--help") {
        eprintln!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if args.len() > 2 {
        eprintln!("error: too many positional arguments; quote paths containing spaces\n{USAGE}");
        return ExitCode::FAILURE;
    }
    let input = args
        .first()
        .map(PathBuf::from)
        .or_else(purrminal_config::tabby_config_path);
    let Some(input) = input else {
        eprintln!("cannot determine Tabby config path; pass it explicitly");
        return ExitCode::FAILURE;
    };
    let report = match purrminal_config::import::import_tabby_file(&input) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    for w in &report.warnings {
        eprintln!("warning: {w}");
    }
    for i in report.config.validate() {
        eprintln!("{i}");
    }
    let out = args.get(1).cloned();
    if out.as_deref() == Some("-") {
        match report.config.to_toml_string() {
            Ok(t) => print!("{t}"),
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
        }
        return ExitCode::SUCCESS;
    }
    let Some(out) = out
        .map(PathBuf::from)
        .or_else(purrminal_config::default_config_path)
    else {
        eprintln!("cannot determine output path");
        return ExitCode::FAILURE;
    };
    if let Err(e) = check_output_path(&input, &out) {
        eprintln!("error: cannot use output {}: {e}", out.display());
        return ExitCode::FAILURE;
    }
    let saved = if force {
        report.config.save(&out)
    } else {
        report.config.save_if_unchanged(&out, None).map(drop)
    };
    if let Err(e) = saved {
        if !force && matches!(e, purrminal_config::ConfigError::Changed) {
            eprintln!("{} exists; pass --force to overwrite", out.display());
        } else {
            eprintln!("error: {e}");
        }
        return ExitCode::FAILURE;
    }
    eprintln!(
        "imported {} profiles, {} groups, {} hotkey overrides into {}",
        report.source_profile_rows().count(),
        report.config.groups.len(),
        report.config.hotkeys.len(),
        out.display()
    );
    ExitCode::SUCCESS
}
