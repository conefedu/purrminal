//! purrminal: a Rust + GPUI rewrite of the Tabby terminal.

mod actions;
mod config_file;
mod cursor_motion;
mod fuzzy;
mod global_hotkey;
mod design;
mod i18n;
#[cfg(feature = "settings-ui")]
mod import_preview;
mod input;
mod keybind_edit;
mod line_edit;
mod links;
mod motion;
#[cfg(target_os = "linux")]
mod linux_pty_driver;
mod local_shell;
mod palette;
mod panes;
mod profile_picker;
mod profile_preview_model;
mod recent;
mod session_restore;
mod named_layout;
mod state_file;
mod smooth_scroll;
#[cfg(target_os = "linux")]
mod pty_admission;
mod remote;
mod session;
mod startup_args;
#[cfg(target_os = "linux")]
mod startup_cwd;
mod tabby_layout_cli;
#[cfg(feature = "settings-ui")]
mod settings_view;
#[cfg(feature = "settings-ui")]
mod settings_local_profile;
mod tabs;
mod tearoff;
mod ui_probe;
mod terminal_copy;
mod terminal_find;
mod terminal_stamp;
mod terminal_ime;
mod terminal_view;
mod theme;
mod workbench_model;
mod workspace;

use gpui::*;

/// Unlock the password vault (`purrminal-vault`) if a passphrase is provided via
/// `PURRMINAL_VAULT_PASSPHRASE`. Vault file: `PURRMINAL_VAULT` or the crate default.
/// TODO: unlock dialog in the UI.
fn open_vault() -> Option<purrminal_vault::UnlockedVault> {
    let pass = std::env::var(session::APP_VAULT_PASSPHRASE_ENV).ok()?;
    let path = std::env::var_os("PURRMINAL_VAULT").map(std::path::PathBuf::from).or_else(purrminal_vault::default_vault_path)?;
    match purrminal_vault::UnlockedVault::open(&path, &pass) {
        Ok(v) => Some(v),
        Err(e) => {
            log::error!("vault {}: {e}", path.display());
            None
        }
    }
}

fn main() {
    let mut args = std::env::args_os().skip(1).peekable();
    if args.len() == 1 && args.peek().is_some_and(|arg| arg == "--version" || arg == "-V") {
        println!("purrminal {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let config_path = std::env::var_os("PURRMINAL_CONFIG")
        .map(std::path::PathBuf::from)
        .or_else(purrminal_config::default_config_path);
    if args.peek().is_some_and(|arg| arg == "--import-tabby-layout") {
        args.next();
        if let Err(error) = tabby_layout_cli::run(config_path.as_deref(), args) {
            eprintln!("{error}\n{}", tabby_layout_cli::USAGE);
            std::process::exit(2);
        }
        return;
    }
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let (config, config_file) = config_file::ConfigFile::load(config_path);
    use workspace::workspace_windows::Seed;
    let initial = match startup_args::resolve(&config, args) {
        Ok(startup_args::Startup::Default) => Seed::Fresh(None),
        Ok(startup_args::Startup::Profile(profile)) => Seed::Fresh(Some(profile)),
        #[cfg(target_os = "linux")]
        Ok(startup_args::Startup::Directory(launch)) => Seed::Directory(launch),
        Ok(startup_args::Startup::Help) => {
            println!("{}", startup_args::USAGE);
            return;
        }
        Err(error) => {
            eprintln!("{error}\n{}", startup_args::USAGE);
            std::process::exit(2);
        }
    };
    design::init_from_env();
    motion::init_system_preference();
    let vault = std::sync::Arc::new(std::sync::Mutex::new(open_vault()));
    // Explicit launches do not adopt the saved layout and must not replace it.
    let checkpoint_isolated = !matches!(initial, Seed::Fresh(None));
    let checkpoint = if checkpoint_isolated { None } else { workspace::workspace_windows::inspect_checkpoint(&config) };
    let checkpoint_rejected = matches!(&checkpoint, Some(session_restore::CheckpointRead::Rejected));
    let restore = workspace::workspace_windows::restorable(&config, checkpoint);

    Application::new().run(move |cx: &mut App| {
        use workspace::workspace_windows::{self as windows, Flavor, OpenArgs, Seed};
        windows::set_checkpoint_policy(cx, checkpoint_isolated, checkpoint_rejected);
        // The Linux backends stop their event loop when the last native
        // window is dropped. Calling quit from the close callback instead
        // can reenter X11 while the window-manager event holds its state.
        #[cfg(not(target_os = "linux"))]
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let args = OpenArgs { config: config.clone(), config_file: config_file.clone(), vault: vault.clone() };
        let mut opened = None;
        let receipt = restore.map(|(file, mut receipt)| {
            for w in file.windows {
                let mut counts = windows::RestoreCounts::default();
                // Where the window was last time (clamped onto the current displays).
                let bounds = w.geometry.and_then(|g| g.sane()).map(|g| {
                    let b = gpui::Bounds::new(gpui::point(gpui::px(g.x), gpui::px(g.y)), gpui::size(gpui::px(g.w), gpui::px(g.h)));
                    if g.maximized { gpui::WindowBounds::Maximized(b) } else { gpui::WindowBounds::Windowed(b) }
                });
                if let Some(handle) = windows::open_window(cx, args.clone(), Seed::Restore(w, &mut counts), Flavor::Normal, bounds) {
                    receipt.record(counts);
                    opened = Some(handle);
                }
            }
            receipt
        });
        let front = opened.unwrap_or_else(|| {
            windows::open_window(cx, args, initial, Flavor::Normal, None).expect("open window")
        });
        if let Some(receipt) = receipt {
            windows::show_restore_receipt(cx, front, receipt);
        }
        if checkpoint_rejected {
            windows::show_checkpoint_rejected(cx, front);
        }
        windows::start_quake_hotkey(cx, &config);
        windows::start_periodic_save(cx);
        cx.activate(true);
    });
    #[cfg(target_os = "linux")]
    session::finish_local_children();
}
