use super::live_shortcut_label;
use crate::actions::{self, Action, effective_keymap};
use purrminal_config::{Config, Hotkey};
use purrminal_keymap::{KeySequence, Keystroke, MatchResult, Matcher, Platform};

#[test]
fn labels_round_trip_to_the_first_dispatchable_default_on_each_platform() {
    for platform in [Platform::Linux, Platform::Windows, Platform::MacOS] {
        let keymap = effective_keymap(&Config::default(), platform);
        let matcher = Matcher::new(keymap.clone());
        let mut input = Matcher::new(keymap.clone());
        for (id, choices) in &keymap.bindings {
            let expected = choices.iter().find(|sequence| {
                input.reset();
                input.feed(sequence) == MatchResult::Action(id.clone())
            });
            let label = live_shortcut_label(&matcher, id);
            assert_eq!(label.as_deref().map(|s| KeySequence::parse(s).unwrap()).as_ref(),
                       expected, "{platform:?} {id}: {label:?}");
        }
        let mac = platform == Platform::MacOS;
        assert_eq!(live_shortcut_label(&matcher, "copy").as_deref(),
                   Some(if mac { "Meta+C" } else { "Ctrl+Shift+C" }));
        assert_eq!(live_shortcut_label(&matcher, "zoom-out").as_deref(),
                   Some(if mac { "Meta+-" } else { "Ctrl+-" }));
    }
}

#[test]
fn labels_follow_rebindings_conflicts_and_manual_disables_without_consuming_input() {
    let mut config = Config::default();
    let single = |s: &str| Hotkey::Single(s.into());
    let chord = |a: &str, b: &str| Hotkey::Sequence(vec![a.into(), b.into()]);
    config.hotkeys.insert("copy".into(), vec![single("F17")]);
    config.hotkeys.insert("paste".into(), vec![chord("F18", "F19")]);
    config.hotkeys.insert("search".into(), vec![single("F17"), single("F18"), chord("Ctrl--", "Alt-+")]);
    config.hotkeys.insert("zoom-out".into(), vec![]);
    let mut matcher = Matcher::new(effective_keymap(&config, Platform::Linux));

    // F17 invokes copy; F18 is a pending prefix for paste. Search's
    // third binding really works, including both literal separator keys.
    assert_eq!(matcher.push(Keystroke::parse("Ctrl--").unwrap()), MatchResult::Pending);
    assert_eq!(live_shortcut_label(&matcher, "search").as_deref(), Some("Ctrl+- Alt++"));
    assert_eq!(live_shortcut_label(&matcher, "zoom-out"), None);
    assert_eq!(matcher.push(Keystroke::parse("Alt-+").unwrap()), MatchResult::Action("search".into()));

    config.hotkeys.insert("search".into(), vec![single("F18")]);
    matcher.set_keymap(effective_keymap(&config, Platform::Linux));
    assert_eq!(live_shortcut_label(&matcher, "search"), None);
    config.hotkeys.insert("paste".into(), vec![]);
    matcher.set_keymap(effective_keymap(&config, Platform::Linux));
    assert_eq!(live_shortcut_label(&matcher, "search").as_deref(), Some("F18"));
    assert_eq!(live_shortcut_label(&matcher, "paste"), None);
}

#[test]
#[ignore = "CPU benchmark of shortcut hint preparation only; run optimized with --ignored --nocapture"]
fn compare_workspace_shortcut_label_preparation() {
    use std::{hint::black_box, time::Instant};
    let platform = Platform::current();
    let config = Config::default();
    let matcher = Matcher::new(effective_keymap(&config, platform));
    let palette: Vec<_> = actions::ALL.iter()
        .filter(|&&a| a != Action::CommandPalette && (a != Action::Settings || cfg!(feature = "settings-ui")))
        .map(Action::id).collect();
    let tabs = (0..9).map(|n| Action::SelectTab(n).id()).collect();
    let menu = [Action::Copy, Action::Paste, Action::SelectAll, Action::Search, Action::SplitRight,
                Action::SplitBottom, Action::PaneFocusAll, Action::PaneMaximize].iter().map(Action::id).collect();
    for (name, ids) in [("palette", palette), ("compact pinned tabs", tabs), ("context menu", menu)] {
        let sample = |live, batches| {
            let start = Instant::now();
            for _ in 0..batches {
                for id in black_box(&ids) {
                    let label = if live { live_shortcut_label(black_box(&matcher), id) } else {
                        // Previous production path: reconstruct the effective keymap per hint.
                        let map = effective_keymap(black_box(&config), platform);
                        map.get(id).first().map(|s| s.to_string().replace('-', "+"))
                    };
                    black_box(label);
                }
            }
            start.elapsed().as_secs_f64() * 1e6 / f64::from(batches)
        };
        sample(false, 1);
        sample(true, 1);
        let (mut old, mut new) = (Vec::new(), Vec::new());
        for i in 0..9 {
            // Extra repetitions for the live path keep sub-microsecond timings measurable.
            if i % 2 == 0 { old.push(sample(false, 4)); new.push(sample(true, 512)); }
            else { new.push(sample(true, 512)); old.push(sample(false, 4)); }
        }
        old.sort_by(f64::total_cmp);
        new.sort_by(f64::total_cmp);
        eprintln!("{name} ({} hint rows): rebuild {:.3} µs, live {:.3} µs per set", ids.len(), old[4], new[4]);
    }
}
