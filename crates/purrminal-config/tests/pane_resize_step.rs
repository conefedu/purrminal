use purrminal_config::{Config, DEFAULT_PANE_RESIZE_STEP, import::import_tabby_yaml};

#[test]
fn imports_numeric_step_and_keeps_warnings_free_of_invalid_source_values() {
    for (scalar, expected) in [("0.1", 0.1), ("0.25", 0.25), ("'0.9'", 0.9)] {
        let report = import_tabby_yaml(&format!("terminal: {{paneResizeStep: {scalar}}}")).unwrap();
        assert_eq!(report.config.terminal.effective_pane_resize_step(), expected);
        assert!(report.warnings.iter().all(|w| !w.contains("paneResizeStep")));
        let native = toml::to_string(&report.config).unwrap();
        assert_eq!(toml::from_str::<Config>(&native).unwrap().terminal.pane_resize_step, expected);
    }
    for scalar in ["-1", "0.02", "9", ".nan", ".inf", "'sensitive-marker'", "[0.4]"] {
        let report = import_tabby_yaml(&format!("terminal: {{paneResizeStep: {scalar}}}")).unwrap();
        assert_eq!(report.config.terminal.pane_resize_step, DEFAULT_PANE_RESIZE_STEP);
        assert!(report.warnings.iter().any(|w| w.contains("paneResizeStep")));
        assert!(report.warnings.iter().all(|w| !w.contains("sensitive-marker")));
    }
}

#[test]
fn absent_or_bad_native_step_uses_default_and_adjustments_stop_at_boundaries() {
    let mut options = toml::from_str::<Config>("[terminal]\n").unwrap().terminal;
    assert_eq!(options.effective_pane_resize_step(), 0.1);
    for invalid in [f32::NAN, f32::INFINITY, 0., -0.2, 3.] {
        options.pane_resize_step = invalid;
        assert_eq!(options.effective_pane_resize_step(), 0.1);
        options.adjust_pane_resize_step(true);
        assert_eq!(options.pane_resize_step, 0.15);
    }
    for _ in 0..50 { options.adjust_pane_resize_step(true); }
    assert_eq!(options.pane_resize_step, 0.9);
    for _ in 0..50 { options.adjust_pane_resize_step(false); }
    assert_eq!(options.pane_resize_step, 0.1);
}
