//! "Duplicate tab" starts a fresh shell in the live directory. It deliberately
//! has no code path that copies a launch command, environment or connection.
use super::*;

const LOCAL: &str = "Choose a single local tab to duplicate.";
const SPLIT: &str = "Split tabs cannot be duplicated. No panes were copied.";
const DIRECTORY: &str = "The live working directory is unavailable. Use New tab instead.";
const PLATFORM: &str = "Duplicating a tab in its live directory is available on Linux only.";
const SHELL: &str = "The system shell could not start in that directory. No tab was added.";
pub(super) const DETAIL: &str = "Fresh system shell in the same directory";

#[cfg(any(target_os = "linux", test))]
fn source_pane(tree: Option<&PaneTree>, local: impl FnOnce(u64) -> bool) -> Result<u64, &'static str> {
    match tree {
        Some(PaneTree::Split { .. }) => Err(SPLIT),
        Some(PaneTree::Leaf(id)) if local(*id) => Ok(*id),
        _ => Err(LOCAL),
    }
}

#[cfg(target_os = "linux")]
fn spawn_fresh(config: &Config, cwd: &crate::session::StrictCwd, shell: String)
    -> Result<(Profile, crate::session::Session), &'static str>
{
    use crate::session::{GridSize, LaunchSpec, Session};
    // Do not look up executables relative to a directory chosen by the source
    // process, even if SHELL is empty/misconfigured. No profile command or
    // argv, profile overrides, terminal history or process state are inputs.
    if !std::path::Path::new(&shell).is_absolute() { return Err(SHELL); }
    let spec = LaunchSpec { program: shell, args: Vec::new(), env: Default::default(), cwd: None };
    let session = Session::spawn_strict(&spec, cwd, GridSize { cols: 80, rows: 24 },
        crate::terminal_view::session_options(config)).map_err(|_| SHELL)?;
    Ok((config.builtin_local_profile(), session))
}

impl Workspace {
    #[cfg(target_os = "linux")]
    fn duplicate_dir(&self, cx: &App) -> Result<crate::session::StrictCwd, &'static str> {
        let id = source_pane(self.tabs.active().map(|tab| &tab.panes), |id| {
            self.ix.pane_profiles.get(&id).is_some_and(|p| matches!(&p.kind, purrminal_config::ProfileKind::Local(_)))
        })?;
        self.terminals.get(&id).and_then(|v| v.read(cx).duplicate_cwd()).ok_or(DIRECTORY)
    }

    pub(super) fn duplicate_available(&self, _cx: &App) -> Result<(), &'static str> {
        #[cfg(target_os = "linux")]
        { self.duplicate_dir(_cx).map(drop) }
        #[cfg(not(target_os = "linux"))]
        { Err(PLATFORM) }
    }

    pub(super) fn duplicate_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        let result = self.duplicate_dir(cx).and_then(|cwd| {
            // Recheck on activation, not just when constructing the palette.
            let (profile, session) = spawn_fresh(&self.config, &cwd, crate::local_shell::default_shell())?;
            let id = workspace_windows::alloc_id();
            self.install_session(id, session, &profile, None, window, cx);
            self.open_single_pane_tab(id);
            self.workspace_launch_failed = false;
            self.focus_active(window, cx);
            Ok(())
        });
        #[cfg(not(target_os = "linux"))]
        let result: Result<(), &'static str> = { let _ = window; Err(PLATFORM) };
        if let Err(reason) = result {
            self.toast(self.tr("Duplicate tab").to_owned(), Some(self.tr(reason).to_owned()), ToastTone::Warning, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{source_pane, DIRECTORY, DETAIL, LOCAL, PLATFORM, SHELL, SPLIT};
    use crate::i18n::Locale;
    use crate::panes::{Direction, PaneTree};
    #[cfg(target_os = "linux")]
    use super::spawn_fresh;
    #[cfg(target_os = "linux")]
    use purrminal_config::{Config, Profile};
    #[cfg(target_os = "linux")]
    use std::time::Duration;

    #[test]
    fn duplicate_tab_never_selects_just_one_leaf_of_a_split_or_a_remote_session() {
        let mut tree = PaneTree::Leaf(15);
        assert_eq!(source_pane(None, |_| panic!()), Err(LOCAL));
        assert_eq!(source_pane(Some(&tree), |id| id == 15), Ok(15));
        assert_eq!(source_pane(Some(&tree), |_| false), Err(LOCAL));
        assert!(tree.split_on(15, Direction::Left, 16));
        assert_eq!(source_pane(Some(&tree), |_| panic!("no partial duplication")), Err(SPLIT));
        for msg in [LOCAL, SPLIT, DIRECTORY, PLATFORM, SHELL, DETAIL] {
            assert_ne!(Locale::English.text(msg), Locale::SimplifiedChinese.text(msg));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn duplicate_tab_uses_live_directory_only_and_leaves_original_process_alive() {
        use crate::session::{GridSize, InputAdmission, LaunchSpec, Session};
        use std::fs;
        fn wait_for_file(path: &std::path::Path) -> String {
            let start = std::time::Instant::now();
            loop {
                if let Ok(text) = fs::read_to_string(path) && text.ends_with('\n') { return text; }
                assert!(start.elapsed() < Duration::from_secs(5), "fixture output not observed");
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let work = tmp.path().join("demo & 中文 (deleted)");
        fs::create_dir(&work).unwrap();
        // The source starts outside the target CWD, changes directory inside
        // its PTY and leaves a receipt that would grow if --exec were replayed.
        let mut source = Session::spawn(&LaunchSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), r#"cd -- "$PURR_TEST_DUP_DIR" && printf 'once\n' >> starts && exec /bin/sh"#.into()],
            env: [("PURR_TEST_DUP_DIR".into(), work.to_str().unwrap().into())].into_iter().collect(),
            cwd: Some(tmp.path().to_str().unwrap().into()),
        }, GridSize { cols: 80, rows: 24 }, Default::default()).unwrap();
        assert_eq!(wait_for_file(&work.join("starts")), "once\n");
        let mut config = Config::default();
        let mut unrelated = Profile::default_local();
        if let purrminal_config::ProfileKind::Local(o) = &mut unrelated.kind {
            o.command = "/not/a/shell".into(); o.args = vec!["not copied".into()];
        }
        config.default_profile = Some(unrelated.id.clone());
        config.profiles = vec![unrelated];
        let cwd = source.duplicate_cwd().unwrap();
        assert!(matches!(spawn_fresh(&config, &cwd, "./not-a-shell".into()), Err(SHELL)));
        let (profile, mut duplicate) = spawn_fresh(&config, &cwd, "/bin/sh".into()).unwrap();
        assert!(profile.is_builtin_local());
        assert_ne!(profile.id, config.default_profile.unwrap());
        assert!(matches!(&profile.kind, purrminal_config::ProfileKind::Local(o)
            if o.command.is_empty() && o.args.is_empty() && o.env.is_empty() && o.cwd.is_none()));
        assert_eq!(duplicate.write(b"test -z \"${PURR_TEST_DUP_DIR+x}\" && { pwd -P; } > duplicate\r"), InputAdmission::Accepted);
        assert_eq!(wait_for_file(&work.join("duplicate")).trim_end(), work.to_str().unwrap());
        drop(duplicate);
        assert_eq!(source.write(b"test -n \"$PURR_TEST_DUP_DIR\" && printf 'alive\\n' > source\r"), InputAdmission::Accepted);
        assert_eq!(wait_for_file(&work.join("source")), "alive\n");
        assert_eq!(fs::read_to_string(work.join("starts")).unwrap(), "once\n");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn duplicate_tab_refuses_directory_replaced_after_selection() {
        use crate::session::{GridSize, LaunchSpec, Session};
        let tmp = tempfile::tempdir().unwrap();
        let work = tmp.path().join("original");
        std::fs::create_dir(&work).unwrap();
        let source = Session::spawn(&LaunchSpec {
            program: "/bin/cat".into(), args: vec![], cwd: Some(work.to_str().unwrap().into()), env: Default::default(),
        }, GridSize { cols: 80, rows: 24 }, Default::default()).unwrap();
        let cwd = source.duplicate_cwd().unwrap();
        std::fs::rename(&work, tmp.path().join("moved")).unwrap();
        std::fs::create_dir(&work).unwrap();
        assert!(matches!(spawn_fresh(&Config::default(), &cwd, "/bin/sh".into()), Err(SHELL)));
    }
}
