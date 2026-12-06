//! Background SSH connection attempts for the connect card.
//!
//! An attempt runs on its own thread: it builds the `SshConfig` from the
//! profile, reports milestones and host key prompts over a channel, blocks
//! the host key callback until the UI answers, and finally hands back the
//! connected session.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use purrminal_config::{Config, Profile, ProfileKind};
use purrminal_remote::flow::HostKeyView;
use purrminal_ssh::{
    AuthMethod, ConnectStep, HostKeyDecision, HostKeyInfo, HostKeyPolicy, HostKeyStatus, SshConfig, SshError, SshSession,
    UnknownHostAction,
};

use crate::session::{SharedVault, APP_VAULT_PASSPHRASE_ENV};

pub enum Msg {
    Step(ConnectStep),
    HostKey(HostKeyView, std::sync::mpsc::Sender<HostKeyDecision>),
    Done(Result<SshSession, SshError>),
}

/// Secrets typed into the connect card for this attempt.
#[derive(Clone, Default)]
pub struct Secrets {
    pub password: Option<String>,
    /// key path -> passphrase
    pub passphrases: HashMap<String, String>,
}

pub struct AttemptHandle {
    pub rx: flume::Receiver<Msg>,
    pub cancelled: Arc<AtomicBool>,
}

impl Drop for AttemptHandle {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

fn apply_secrets(cfg: &mut SshConfig, secrets: &Secrets, top: bool) {
    for m in cfg.auth.iter_mut() {
        if let AuthMethod::KeyFile { path, passphrase } = m {
            if let Some(p) = secrets.passphrases.get(&path.display().to_string()) {
                *passphrase = Some(p.clone());
            }
        }
    }
    if top {
        if let Some(pw) = &secrets.password {
            let has_pw = cfg.auth.iter().any(|m| matches!(m, AuthMethod::Password(_) | AuthMethod::KeyboardInteractive(_)));
            if has_pw {
                for m in cfg.auth.iter_mut() {
                    match m {
                        AuthMethod::Password(p) | AuthMethod::KeyboardInteractive(p) => *p = pw.clone(),
                        _ => {}
                    }
                }
            } else {
                cfg.auth.push(AuthMethod::Password(pw.clone()));
                cfg.auth.push(AuthMethod::KeyboardInteractive(pw.clone()));
            }
        }
    }
    if let Some(j) = cfg.jump.as_deref_mut() {
        apply_secrets(j, secrets, false);
    }
}

fn prompt_on_unknown(cfg: &mut SshConfig, prompt: &purrminal_ssh::HostKeyPrompt) {
    if let HostKeyPolicy::KnownHosts { unknown, .. } = &mut cfg.host_key_policy {
        *unknown = UnknownHostAction::Prompt(prompt.clone());
    }
    if let Some(j) = cfg.jump.as_deref_mut() {
        prompt_on_unknown(j, prompt);
    }
}

/// Builds the config exactly like `Target::for_profile` does, then layers
/// the interactive pieces (prompting host key policy, typed secrets,
/// progress reporting) on top.
pub fn build_config(profile: &Profile, config: &Config, vault: &SharedVault, secrets: &Secrets) -> Result<SshConfig, SshError> {
    let ProfileKind::Ssh(options) = &profile.kind else {
        return Err(SshError::Profile("not an SSH profile".into()));
    };
    let saved = config.profile(&profile.id).is_some();
    let vault = vault.clone();
    let password = move |p: &Profile| -> Option<String> {
        let ProfileKind::Ssh(o) = &p.kind else { return None };
        let guard = vault.lock().unwrap();
        let v = guard.as_ref()?;
        purrminal_vault::SecretStore::ssh_password(v, &o.user, &o.host, o.port).ok().flatten()
    };
    let mut cfg = if saved {
        SshConfig::from_config(config, &profile.id, password)?
    } else {
        let pw = password(profile);
        SshConfig::from_profile(options, &config.ssh, pw)?
    };
    cfg.exclude_proxy_env(APP_VAULT_PASSPHRASE_ENV);
    apply_secrets(&mut cfg, secrets, true);
    Ok(cfg)
}

pub fn start(profile: Profile, config: Config, vault: SharedVault, secrets: Secrets) -> AttemptHandle {
    let (tx, rx) = flume::unbounded();
    let cancelled = Arc::new(AtomicBool::new(false));
    let c2 = cancelled.clone();
    std::thread::Builder::new()
        .name("purrminal-connect".into())
        .spawn(move || {
            let mut cfg = match build_config(&profile, &config, &vault, &secrets) {
                Ok(c) => c,
                Err(e) => {
                    let _ = tx.send(Msg::Done(Err(e)));
                    return;
                }
            };
            let ptx = tx.clone();
            let pc = c2.clone();
            let prompt: purrminal_ssh::HostKeyPrompt = Arc::new(move |info: &HostKeyInfo| {
                if pc.load(Ordering::Acquire) {
                    return HostKeyDecision::Reject;
                }
                let view = HostKeyView {
                    host: info.host.clone(),
                    port: info.port,
                    algorithm: info.algorithm.clone(),
                    fingerprint: info.fingerprint.clone(),
                    changed_line: match info.status {
                        HostKeyStatus::Changed { line } => Some(line),
                        HostKeyStatus::Unknown => None,
                    },
                };
                let (answer_tx, answer_rx) = std::sync::mpsc::channel();
                if ptx.send(Msg::HostKey(view, answer_tx)).is_err() {
                    return HostKeyDecision::Reject;
                }
                // Wait for the user, but give up if the card is closed.
                loop {
                    match answer_rx.recv_timeout(Duration::from_millis(200)) {
                        Ok(d) => return d,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) if !pc.load(Ordering::Acquire) => continue,
                        Err(_) => return HostKeyDecision::Reject,
                    }
                }
            });
            prompt_on_unknown(&mut cfg, &prompt);
            let stx = tx.clone();
            cfg.set_progress(Arc::new(move |s| {
                let _ = stx.send(Msg::Step(s));
            }));
            let result = purrminal_ssh::connect_blocking(cfg);
            if c2.load(Ordering::Acquire) {
                // Nobody is waiting: dropping the session closes it.
                return;
            }
            let _ = tx.send(Msg::Done(result));
        })
        .expect("spawn connect thread");
    AttemptHandle { rx, cancelled }
}

/// Whether a password prompt is meaningful for this profile.
pub fn can_prompt_password(profile: &Profile) -> bool {
    match &profile.kind {
        ProfileKind::Ssh(o) => matches!(
            o.auth,
            None | Some(purrminal_config::SshAuth::Password) | Some(purrminal_config::SshAuth::KeyboardInteractive)
        ),
        _ => false,
    }
}

/// `~/Downloads` (or home) for SFTP downloads.
pub fn download_dir() -> PathBuf {
    dirs::download_dir().or_else(dirs::home_dir).unwrap_or_else(std::env::temp_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use purrminal_config::SshOptions;

    #[test]
    fn typed_secrets_reach_the_auth_list() {
        let mut config = Config::default();
        config.ssh.verify_host_keys = false;
        let p = Profile::new(
            "ssh:x",
            "x",
            ProfileKind::Ssh(SshOptions { host: "h".into(), private_keys: vec!["/k/id".into()], ..Default::default() }),
        );
        config.profiles.push(p.clone());
        let vault: SharedVault = Default::default();
        let mut s = Secrets { password: Some("pw".into()), ..Default::default() };
        s.passphrases.insert("/k/id".into(), "pp".into());
        let cfg = build_config(&p, &config, &vault, &s).unwrap();
        let labels: Vec<String> = cfg.auth.iter().map(|m| m.label()).collect();
        assert_eq!(labels, vec!["agent", "key /k/id", "password", "keyboard-interactive"]);
        assert!(cfg.auth.iter().any(|m| matches!(m, AuthMethod::KeyFile { passphrase: Some(p), .. } if p == "pp")));
        assert!(cfg.auth.iter().any(|m| matches!(m, AuthMethod::Password(p) if p == "pw")));
    }

    #[test]
    fn password_prompt_only_where_it_can_help() {
        let mut o = SshOptions::default();
        assert!(can_prompt_password(&Profile::new("a", "a", ProfileKind::Ssh(o.clone()))));
        o.auth = Some(purrminal_config::SshAuth::PublicKey);
        assert!(!can_prompt_password(&Profile::new("a", "a", ProfileKind::Ssh(o))));
    }
}
