//! purrminal: a Rust + GPUI rewrite of the Tabby terminal.

mod actions;
mod config_file;
mod cursor_motion;
mod fuzzy;
mod design;
mod i18n;
#[cfg(feature = "settings-ui")]
mod import_preview;
mod input;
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
#[cfg(target_os = "linux")]
mod pty_admission;
mod session;
mod startup_args;
#[cfg(feature = "settings-ui")]
mod settings_view;
#[cfg(feature = "settings-ui")]
mod settings_index;
#[cfg(feature = "settings-ui")]
mod settings_local_profile;
mod tabs;
mod terminal_copy;
mod terminal_find;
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
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let config_path = std::env::var_os("PURRMINAL_CONFIG")
        .map(std::path::PathBuf::from)
        .or_else(purrminal_config::default_config_path);
    let (config, config_file) = config_file::ConfigFile::load(config_path);
    let initial = match startup_args::resolve(&config, std::env::args_os().skip(1)) {
        Ok(startup_args::Startup::Default) => None,
        Ok(startup_args::Startup::Profile(profile)) => Some(profile),
        Ok(startup_args::Startup::Help) => {
            println!("{}", startup_args::USAGE);
            return;
        }
        Err(error) => {
            eprintln!("{error}\n{}", startup_args::USAGE);
            std::process::exit(2);
        }
    };
    design::apply_appearance(&config.appearance, true);
    let vault = std::sync::Arc::new(std::sync::Mutex::new(open_vault()));
    let (w, h) = std::env::var("PURRMINAL_SIZE")
        .ok()
        .and_then(|s| s.split_once('x').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?))))
        .unwrap_or((1100.0f32, 680.0f32));

    Application::new().run(move |cx: &mut App| {
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(w), px(h)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                app_id: Some("purrminal".into()),
                titlebar: Some(TitlebarOptions { title: Some("Purrminal".into()), ..Default::default() }),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| workspace::Workspace::new(config.clone(), config_file.clone(), vault.clone(), initial.clone(), window, cx)),
        )
        .expect("open window");
        cx.activate(true);
    });
    #[cfg(target_os = "linux")]
    session::finish_local_children();
}
