//! `purrminal-config-import [TABBY_CONFIG_YAML] [OUT_TOML]`
//!
//! Converts a Tabby config.yaml into a purrminal config.toml. Defaults to
//! Tabby's config location and purrminal's config path. Refuses to
//! overwrite an existing output unless `--force` is given; `-` prints to stdout.
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let force = args.iter().any(|a| a == "--force" || a == "-f");
    args.retain(|a| a != "--force" && a != "-f");
    if args.iter().any(|a| a == "-h" || a == "--help") {
        eprintln!("usage: purrminal-config-import [--force] [TABBY_CONFIG_YAML] [OUT_TOML|-]");
        return ExitCode::SUCCESS;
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
        report.config.profiles.len(),
        report.config.groups.len(),
        report.config.hotkeys.len(),
        out.display()
    );
    ExitCode::SUCCESS
}
