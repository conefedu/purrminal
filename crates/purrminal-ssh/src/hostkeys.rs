use crate::{expand_tilde, home_relative, SshError};
use russh::keys::{HashAlg, PublicKey};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostKeyStatus {
    /// Not in known_hosts.
    Unknown,
    /// known_hosts has a different key of the same type for this host.
    Changed { line: usize },
}

#[derive(Clone, Debug)]
pub struct HostKeyInfo {
    pub host: String,
    pub port: u16,
    /// e.g. `ssh-ed25519`
    pub algorithm: String,
    /// `SHA256:...`, as printed by OpenSSH.
    pub fingerprint: String,
    pub status: HostKeyStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostKeyDecision {
    Reject,
    AcceptOnce,
    /// Accept and append to known_hosts (ignored for changed keys: the
    /// stale line must be removed by the user first, as with OpenSSH).
    AcceptAndSave,
}

pub type HostKeyPrompt = Arc<dyn Fn(&HostKeyInfo) -> HostKeyDecision + Send + Sync>;

#[derive(Clone)]
pub enum UnknownHostAction {
    /// Like `StrictHostKeyChecking yes`.
    Reject,
    /// Trust on first use: learn unknown keys (`accept-new`).
    AcceptNew,
    /// Ask the UI. Called on a blocking thread, so it may wait for the user.
    /// Also consulted for changed keys.
    Prompt(HostKeyPrompt),
}

#[derive(Clone)]
pub enum HostKeyPolicy {
    KnownHosts {
        path: PathBuf,
        unknown: UnknownHostAction,
    },
    /// Strict verification was requested but no trust path is available.
    Unconfigured,
    /// No verification. Only for tests or explicit user opt-out.
    AcceptAny,
}

impl Default for HostKeyPolicy {
    fn default() -> Self {
        default_known_hosts(dirs::home_dir().as_deref())
            .map(strict)
            .unwrap_or(Self::Unconfigured)
    }
}

fn default_known_hosts(home: Option<&Path>) -> Option<PathBuf> {
    home.filter(|path| path.is_absolute())
        .map(|path| path.join(".ssh").join("known_hosts"))
}

fn strict(path: PathBuf) -> HostKeyPolicy {
    HostKeyPolicy::KnownHosts {
        path,
        unknown: UnknownHostAction::Reject,
    }
}

pub(crate) fn profile_policy(
    options: &purrminal_config::SshGlobal,
    home: Option<&Path>,
) -> Result<HostKeyPolicy, SshError> {
    if !options.verify_host_keys {
        return Ok(HostKeyPolicy::AcceptAny);
    }
    let home = home.filter(|path| path.is_absolute());
    let path = match options.known_hosts_file.as_deref() {
        Some(path)
            if path.trim().is_empty() || (home_relative(path).is_some() && home.is_none()) =>
        {
            None
        }
        Some(path) => Some(expand_tilde(path, home)),
        None => default_known_hosts(home),
    };
    path.map(strict).ok_or(SshError::MissingKnownHostsPath)
}

pub(crate) fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

/// Outcome recorded by the handler so `connect` can return a precise error.
#[derive(Clone, Debug)]
pub(crate) enum Verdict {
    Accepted,
    Unknown(String),
    Changed { line: usize, fingerprint: String },
    Rejected,
    Error(String),
}

pub(crate) async fn verify(
    policy: &HostKeyPolicy,
    host: &str,
    port: u16,
    key: &PublicKey,
) -> Verdict {
    let (path, unknown) = match policy {
        HostKeyPolicy::AcceptAny => return Verdict::Accepted,
        HostKeyPolicy::Unconfigured => {
            return Verdict::Error(SshError::MissingKnownHostsPath.to_string())
        }
        HostKeyPolicy::KnownHosts { path, unknown } => (path, unknown),
    };
    let fp = fingerprint(key);
    let status = match russh::keys::check_known_hosts_path(host, port, key, path) {
        Ok(true) => return Verdict::Accepted,
        Ok(false) => HostKeyStatus::Unknown,
        Err(russh::keys::Error::KeyChanged { line }) => HostKeyStatus::Changed { line },
        Err(e) => return Verdict::Error(e.to_string()),
    };
    let learn = || match russh::keys::known_hosts::learn_known_hosts_path(host, port, key, path) {
        Ok(()) => Verdict::Accepted,
        Err(e) => Verdict::Error(e.to_string()),
    };
    match (unknown, status) {
        (UnknownHostAction::Prompt(cb), status) => {
            let info = HostKeyInfo {
                host: host.into(),
                port,
                algorithm: key.algorithm().to_string(),
                fingerprint: fp.clone(),
                status,
            };
            let cb = cb.clone();
            let decision = tokio::task::spawn_blocking(move || cb(&info))
                .await
                .unwrap_or(HostKeyDecision::Reject);
            match (decision, status) {
                (HostKeyDecision::Reject, _) => Verdict::Rejected,
                (HostKeyDecision::AcceptAndSave, HostKeyStatus::Unknown) => learn(),
                _ => Verdict::Accepted,
            }
        }
        (_, HostKeyStatus::Changed { line }) => Verdict::Changed {
            line,
            fingerprint: fp,
        },
        (UnknownHostAction::AcceptNew, HostKeyStatus::Unknown) => learn(),
        (UnknownHostAction::Reject, HostKeyStatus::Unknown) => Verdict::Unknown(fp),
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use purrminal_config::SshGlobal;

    fn strict_path(policy: HostKeyPolicy) -> PathBuf {
        match policy {
            HostKeyPolicy::KnownHosts { path, unknown: UnknownHostAction::Reject } => path,
            _ => panic!("expected strict verification"),
        }
    }

    #[test]
    fn explicit_path_takes_precedence_without_requiring_home() {
        let options = SshGlobal {
            known_hosts_file: Some("explicit_hosts".into()),
            ..Default::default()
        };
        for home in [Some(Path::new("profile")), None] {
            assert_eq!(
                strict_path(profile_policy(&options, home).unwrap()),
                Path::new("explicit_hosts")
            );
        }
    }

    #[test]
    fn strict_profiles_use_platform_home_for_default_and_tilde() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let options = SshGlobal::default();
        assert_eq!(
            strict_path(profile_policy(&options, Some(home)).unwrap()),
            home.join(".ssh").join("known_hosts")
        );
        let options = SshGlobal {
            known_hosts_file: Some("~/alternate_hosts".into()),
            ..options
        };
        assert_eq!(
            strict_path(profile_policy(&options, Some(home)).unwrap()),
            home.join("alternate_hosts")
        );
    }

    #[cfg(windows)]
    #[test]
    fn strict_profiles_expand_windows_tilde() {
        let home = Path::new(r"C:\Users\tester");
        let options = SshGlobal {
            known_hosts_file: Some(r"~\.ssh\other_hosts".into()),
            ..Default::default()
        };
        assert_eq!(
            strict_path(profile_policy(&options, Some(home)).unwrap()),
            home.join(".ssh").join("other_hosts")
        );
    }

    #[test]
    fn unresolved_or_blank_trust_paths_fail_closed() {
        for path in [None, Some("~/hosts"), Some(""), Some("   ")] {
            let options = SshGlobal {
                known_hosts_file: path.map(str::to_owned),
                ..Default::default()
            };
            assert!(matches!(
                profile_policy(&options, None),
                Err(SshError::MissingKnownHostsPath)
            ));
        }
        for home in [Path::new(""), Path::new("relative_home")] {
            assert!(matches!(
                profile_policy(&SshGlobal::default(), Some(home)),
                Err(SshError::MissingKnownHostsPath)
            ));
        }
    }

    #[test]
    fn only_explicit_opt_out_disables_verification() {
        let options = SshGlobal {
            verify_host_keys: false,
            ..Default::default()
        };
        assert!(matches!(
            profile_policy(&options, None),
            Ok(HostKeyPolicy::AcceptAny)
        ));
    }

    #[test]
    fn unset_trust_policy_returns_before_opening_transport() {
        let mut cfg = crate::SshConfig::new("unused.invalid", 22, "test");
        cfg.host_key_policy = HostKeyPolicy::Unconfigured;
        // If the early check regresses, opening this empty command fails immediately.
        cfg.transport = crate::Transport::Command(String::new());
        assert!(matches!(
            crate::connect_blocking(cfg),
            Err(SshError::MissingKnownHostsPath)
        ));
    }

    #[test]
    fn strict_known_hosts_accepts_only_the_matching_key() {
        const HOST: &str = "fixture.invalid";
        const KEY_ONE: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEbUTSsFSgKFVevW47qO9Z9prKncxv62aNet7TP1GWH9";
        const KEY_TWO: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIC5Gh3ytJZwEaelcIlW9PujapJPITpUUyu79CwZ5rCJ6";
        let first = PublicKey::from_openssh(KEY_ONE).unwrap();
        let second = PublicKey::from_openssh(KEY_TWO).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let policy = strict(path.clone());
        let check = |host, key| crate::runtime().block_on(verify(&policy, host, 22, key));

        assert!(matches!(check(HOST, &first), Verdict::Unknown(_)));
        assert!(!path.exists());
        std::fs::write(&path, format!("{HOST} {KEY_ONE}\n")).unwrap();
        assert!(matches!(check(HOST, &first), Verdict::Accepted));
        assert!(matches!(check("other.invalid", &first), Verdict::Unknown(_)));
        assert!(matches!(check(HOST, &second), Verdict::Changed { line: 1, .. }));
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            format!("{HOST} {KEY_ONE}\n")
        );
    }

    #[test]
    fn default_identity_discovery_uses_the_platform_home() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let ssh = home.join(".ssh");
        std::fs::create_dir(&ssh).unwrap();
        std::fs::create_dir(ssh.join("id_ecdsa")).unwrap();
        std::fs::write(ssh.join("id_ed25519"), "test file, not an actual key").unwrap();
        std::fs::write(ssh.join("id_rsa"), "test file, not an actual key").unwrap();
        assert_eq!(
            crate::auth::key_paths(Some(home)),
            [ssh.join("id_ed25519"), ssh.join("id_rsa")]
        );
        assert!(crate::auth::key_paths(None).is_empty());
    }
}
