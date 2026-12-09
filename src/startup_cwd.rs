//! Fresh local shell requested by `--cwd DIR`. The Linux strict PTY launcher
//! pins a directory handle and refuses replacement; portable-pty's ordinary
//! profile launcher can silently substitute the home directory.
use std::path::Path;
use purrminal_config::{Config, Profile};
use crate::session::{GridSize, LaunchSpec, Session, StrictCwd};

pub(crate) struct Launch {
    cwd: StrictCwd,
    spec: LaunchSpec,
}

impl Launch {
    pub(crate) fn prepare(path: &Path, shell: String) -> Result<Self, String> {
        // Resolve relative input against the caller, not a saved profile or
        // HOME. Keep OS path bytes, including whitespace, exactly as given.
        let path = if path.is_absolute() {
            path.to_owned()
        } else {
            std::env::current_dir().map_err(|_| "--cwd: caller's directory is unavailable.")?.join(path)
        };
        let cwd = StrictCwd::open(&path)
            .map_err(|_| "--cwd requires an existing, accessible directory.")?;
        if !Path::new(&shell).is_absolute() {
            return Err("--cwd requires an absolute system shell path.".into());
        }
        let spec = LaunchSpec { program: shell, args: vec![], env: Default::default(), cwd: None };
        cwd.check_command(&spec).map_err(|_| "--cwd: directory or system shell is unavailable.")?;
        Ok(Self { cwd, spec })
    }

    pub(crate) fn spawn(&self, config: &Config) -> anyhow::Result<(Profile, Session)> {
        let size = GridSize { cols: 80, rows: 24 };
        let session = Session::spawn_strict(&self.spec, &self.cwd, size, crate::terminal_view::session_options(config))?;
        Ok((config.builtin_local_profile(), session))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::InputAdmission;
    use std::{ffi::OsString, fs, os::unix::ffi::{OsStrExt, OsStringExt}, time::{Duration, Instant}};

    #[test]
    fn cwd_starts_a_real_fresh_shell_in_the_literal_os_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(OsString::from_vec(
            ["研发 & $HOME; $(pwd) ~ ".as_bytes(), &[0xff, b' ']].concat(),
        ));
        fs::create_dir(&dir).unwrap();
        let caller = std::env::current_dir().unwrap();
        let mut config = Config::default();
        let mut profile = Profile::default_local();
        if let purrminal_config::ProfileKind::Local(options) = &mut profile.kind {
            options.command = "/not-the-requested-shell".into();
            options.args = vec!["never replay".into()];
            options.env.insert("PURR_TEST_CWD_PROFILE_ONLY".into(), "should-not-be-inherited".into());
        }
        config.default_profile = Some(profile.id.clone());
        config.profiles = vec![profile];
        let launch = Launch::prepare(&dir, "/bin/sh".into()).unwrap();
        let (profile, mut session) = launch.spawn(&config).unwrap();
        assert!(profile.is_builtin_local());
        assert_eq!(std::env::current_dir().unwrap(), caller);
        assert_eq!(session.write(b"test \"$PURR_TEST_CWD_PROFILE_ONLY\" != should-not-be-inherited && pwd -P > receipt.tmp && mv receipt.tmp receipt\r"), InputAdmission::Accepted);
        let start = Instant::now();
        let receipt = loop {
            if let Ok(bytes) = fs::read(dir.join("receipt")) { break bytes; }
            assert!(start.elapsed() < Duration::from_secs(5), "no child cwd receipt");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(receipt.strip_suffix(b"\n").unwrap(), dir.canonicalize().unwrap().as_os_str().as_bytes());
    }

    #[test]
    fn cwd_refuses_replaced_directory_and_relative_shell_without_using_home() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("open here");
        fs::create_dir(&dir).unwrap();
        assert!(Launch::prepare(&dir, "./sh".into()).is_err());
        let launch = Launch::prepare(&dir, "/bin/sh".into()).unwrap();
        fs::rename(&dir, tmp.path().join("old")).unwrap();
        fs::create_dir(&dir).unwrap();
        assert!(launch.spawn(&Config::default()).is_err());
    }
}
