//! Opens the settings view standalone.
//! `cargo run -p purrminal-settings-ui --example settings-demo -- [CONFIG.toml|TABBY.yaml] [SECTION]`
//! SECTION: appearance | colors | profiles | hotkeys | problems
use gpui::*;
use std::path::PathBuf;
use purrminal_settings_ui::{Section, SettingsView};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = args.first().map(PathBuf::from);
    let config = match &path {
        Some(p) if p.extension().is_some_and(|e| e == "yaml" || e == "yml") => {
            purrminal_config::import::import_tabby_file(p).expect("import").config
        }
        Some(p) => purrminal_config::Config::load(p).expect("load"),
        None => purrminal_config::Config::default(),
    };
    let section = match args.get(1).map(String::as_str) {
        Some("colors") => Section::ColorScheme,
        Some("profiles") => Section::Profiles,
        Some("hotkeys") => Section::Hotkeys,
        Some("problems") => Section::Problems,
        _ => Section::Appearance,
    };
    let save_path = std::env::temp_dir().join("purrminal-settings-demo.toml");
    Application::new().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1100.), px(680.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                app_id: Some("purrminal-settings-demo".into()),
                ..Default::default()
            },
            |_, cx| {
                cx.new(|cx| {
                    let mut v = SettingsView::new(config.clone(), Some(save_path.clone()), cx);
                    v.set_section(section, cx);
                    v
                })
            },
        )
        .expect("open window");
        cx.on_window_closed(|cx| cx.quit()).detach();
        cx.activate(true);
    });
}
