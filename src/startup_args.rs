//! Resolve explicit startup requests before the app creates a workspace.
use std::ffi::OsString;
use purrminal_config::{Config, LocalOptions, Profile, ProfileKind};

pub const USAGE: &str =
    "usage: purrminal [--profile NAME_OR_ID | -e COMMAND [ARGS...] | --help | --version | -V]\n       purrminal --cwd DIR  (Linux: fresh local shell)\n       purrminal --import-tabby-layout FILE ROW NAME --default-shell [--save PLAN_SHA256]";

pub enum Startup {
    Default,
    Profile(Profile),
    #[cfg(target_os = "linux")]
    Directory(crate::startup_cwd::Launch),
    Help,
}

pub fn resolve(
    config: &Config,
    args: impl IntoIterator<Item = OsString>,
) -> Result<Startup, String> {
    let mut args = args.into_iter();
    let Some(first) = args.next() else {
        return Ok(Startup::Default);
    };
    // A filesystem path is an OS string, not a shell expression or a profile
    // string. Do not trim, expand, or require UTF-8 for the directory.
    if first == "--cwd" {
        let dir = args.next().filter(|p| !p.is_empty() && !p.as_encoded_bytes().starts_with(b"-"))
            .ok_or("--cwd requires a directory (use ./ for a name starting with '-').")?;
        if args.next().is_some() {
            return Err("--cwd accepts exactly one directory, without --profile or --exec.".into());
        }
        #[cfg(target_os = "linux")]
        return crate::startup_cwd::Launch::prepare(std::path::Path::new(&dir), crate::local_shell::default_shell())
            .map(Startup::Directory);
        #[cfg(not(target_os = "linux"))]
        {
            let _ = dir;
            return Err("--cwd is currently supported only on Linux.".into());
        }
    }
    let utf8 = |arg: OsString| arg.into_string()
        .map_err(|_| "Startup arguments must be valid UTF-8.".to_owned());
    let first = utf8(first)?;
    let mut args = args.map(utf8);
    match first.as_str() {
        "--profile" | "-p" => {
            let want = args
                .next()
                .transpose()?
                .filter(|name| !name.trim().is_empty() && !name.starts_with('-'))
                .ok_or("--profile requires a profile name or ID.")?;
            if args.next().is_some() {
                return Err("--profile accepts exactly one name or ID.".into());
            }
            if let Some(profile) = config.resolve_profile(&want)
                .map_err(|e| format!("{e}; fix the settings file."))?
            {
                return Ok(Startup::Profile(profile.clone()));
            }
            let mut named = config.profiles.iter().filter(|profile| profile.name == want);
            let Some(profile) = named.next() else {
                return Err(format!("Unknown profile {want:?}."));
            };
            if named.next().is_some() {
                return Err(format!("More than one profile is named {want:?}; use its ID."));
            }
            config.resolve_profile(&profile.id)
                .map_err(|e| format!("{e}; fix the settings file."))?;
            Ok(Startup::Profile(profile.clone()))
        }
        "-e" | "--exec" => {
            let command = args
                .next()
                .transpose()?
                .filter(|command| !command.trim().is_empty())
                .ok_or("--exec requires a command.")?;
            let args = args.collect::<Result<Vec<_>, _>>()?;
            Ok(Startup::Profile(Profile::new(
                &config.fresh_profile_id("local:exec"),
                &command,
                ProfileKind::Local(LocalOptions {
                    command: command.clone(),
                    args,
                    ..Default::default()
                }),
            )))
        }
        "-h" | "--help" => Ok(Startup::Help),
        _ => Err(format!("Unexpected startup argument {first:?}.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use purrminal_config::SshOptions;

    fn resolve_test(config: &Config, args: &[&str]) -> Result<Startup, String> {
        resolve(config, args.iter().copied().map(OsString::from))
    }

    #[test]
    fn invalid_profile_requests_are_not_the_default() {
        let config = Config::default();
        assert!(matches!(resolve_test(&config, &[]), Ok(Startup::Default)));
        for args in [
            &["--profile"][..],
            &["--profile", ""][..],
            &["--profile", "typo"][..],
            &["-p", "--help"][..],
            &["--profile", "Name", "--exec", "echo"][..],
        ] {
            assert!(resolve_test(&config, args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn exact_ids_win_and_ambiguous_names_are_rejected() {
        let mut config = Config::default();
        config.profiles.clear();
        for id in ["ssh:a", "ssh:b"] {
            config.profiles.push(Profile::new(
                id,
                "Fixture name",
                ProfileKind::Ssh(SshOptions::default()),
            ));
        }
        config.profiles.push(Profile::new(
            "local:sample",
            "ssh:a",
            ProfileKind::Local(LocalOptions::default()),
        ));
        assert!(matches!(
            resolve_test(&config, &["-p", "ssh:a"]),
            Ok(Startup::Profile(profile)) if profile.id == "ssh:a"
        ));
        assert!(resolve_test(&config, &["-p", "Fixture name"]).is_err());
        config.profiles[1].name = "Single fixture name".into();
        assert!(matches!(
            resolve_test(&config, &["-p", "Single fixture name"]),
            Ok(Startup::Profile(profile)) if profile.id == "ssh:b"
        ));
        assert!(matches!(
            resolve_test(&config, &["--profile", "ssh:b"]),
            Ok(Startup::Profile(profile)) if profile.id == "ssh:b"
        ));
        assert!(matches!(
            resolve_test(&config, &["--profile", "local:sample"]),
            Ok(Startup::Profile(profile)) if profile.name == "ssh:a"
        ));
        config.profiles[1].id = "ssh:a".into();
        assert!(resolve_test(&config, &["--profile", "ssh:a"]).is_err());
        assert!(resolve_test(&config, &["--profile", "Single fixture name"]).is_err());
    }

    #[test]
    fn exec_keeps_its_arguments_and_help_does_not_start_a_workspace() {
        let config = Config::default();
        assert!(matches!(
            resolve_test(&config, &["--help"]),
            Ok(Startup::Help)
        ));
        assert!(resolve_test(&config, &["-e"]).is_err());
        let Ok(Startup::Profile(profile)) =
            resolve_test(&config, &["-e", "a command", "--profile", "argument with spaces"])
        else {
            panic!("expected a local command");
        };
        let ProfileKind::Local(local) = profile.kind else {
            panic!("expected a local profile");
        };
        assert_eq!(local.command, "a command");
        assert_eq!(local.args, ["--profile", "argument with spaces"]);
    }
}
