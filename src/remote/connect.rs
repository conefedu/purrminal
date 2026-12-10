//! Background SSH connection attempts for the connect card.
//!
//! An attempt runs on its own thread: it builds the `SshConfig` from the
//! profile, reports milestones and host key prompts over a channel, blocks
//! the host key callback until the UI answers, and finally hands back the
//! connected session.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use purrminal_config::{Config, Profile, ProfileKind, SshAuth, SshOptions};
use purrminal_remote::flow::HostKeyView;
use purrminal_ssh::{
    AuthMethod, ConnectStep, HostKeyDecision, HostKeyInfo, HostKeyPolicy, HostKeyStatus, SshConfig, SshControl, SshError, SshSession,
    UnknownHostAction,
};

use crate::session::{PendingParts, SharedVault, APP_VAULT_PASSPHRASE_ENV};

/// Convert the raw SSH handle immediately: dropping an unclaimed raw session
/// alone does not close its transport (a standalone reader can remain live).
pub struct ConnectedSsh {
    pub(super) parts: PendingParts,
    pub(super) control: SshControl,
    pub(super) banner: Option<String>,
    pub(super) forward_errors: Vec<String>,
}

impl From<SshSession> for ConnectedSsh {
    fn from(mut session: SshSession) -> Self {
        Self {
            control: session.control(),
            banner: session.banner.take(),
            forward_errors: std::mem::take(&mut session.forward_errors),
            parts: PendingParts::new(session.into_session_parts()),
        }
    }
}

pub enum Msg {
    Step(ConnectStep),
    HostKey(HostKeyView, std::sync::mpsc::Sender<HostKeyDecision>),
    Done(Result<ConnectedSsh, SshError>),
}

/// Secrets typed into the connect card for this attempt.
#[derive(Clone, Default)]
pub struct Secrets {
    pub password: Option<String>,
    /// key path -> passphrase
    pub passphrases: HashMap<String, String>,
}

pub struct AttemptHandle {
    pub rx: mpsc::Receiver<Msg>,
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
    build_config_with_password(profile, config, secrets, |o| {
        let guard = vault.lock().unwrap();
        let v = guard.as_ref()?;
        purrminal_vault::SecretStore::ssh_password(v, &o.user, &o.host, o.port).ok().flatten()
    })
}

fn build_config_with_password(
    profile: &Profile, config: &Config, secrets: &Secrets, mut lookup: impl FnMut(&SshOptions) -> Option<String>,
) -> Result<SshConfig, SshError> {
    let ProfileKind::Ssh(options) = &profile.kind else {
        return Err(SshError::Profile("not an SSH profile".into()));
    };
    let saved = config.profile(&profile.id).is_some();
    // Apply the gate to each resolved hop, not just the card's top-level profile.
    let mut password = |p: &Profile| password_options(p).and_then(&mut lookup);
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
    // Dropping this single receiver drops unread results even if a connected
    // transport still holds a sender through its host-key prompt.
    let (tx, rx) = mpsc::channel();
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
            let result = purrminal_ssh::connect_blocking(cfg).map(ConnectedSsh::from);
            deliver(&tx, &c2, Msg::Done(result));
        })
        .expect("spawn connect thread");
    AttemptHandle { rx, cancelled }
}

/// The message already owns shutdown before the flag check. Cancellation,
/// failed send, and an unread successful send all preserve that ownership.
fn deliver<T>(tx: &mpsc::Sender<T>, cancelled: &AtomicBool, message: T) {
    if !cancelled.load(Ordering::Acquire) {
        let _ = tx.send(message);
    }
}

/// These are the only auth modes that can consume a stored (or prompted) password.
fn password_options(profile: &Profile) -> Option<&SshOptions> {
    let ProfileKind::Ssh(o) = &profile.kind else { return None };
    match o.auth {
        None | Some(SshAuth::Password | SshAuth::KeyboardInteractive) => Some(o),
        Some(SshAuth::Agent | SshAuth::PublicKey) => None,
    }
}

pub fn can_prompt_password(profile: &Profile) -> bool {
    password_options(profile).is_some()
}

/// `~/Downloads` (or home) for SFTP downloads.
pub fn download_dir() -> PathBuf {
    dirs::download_dir().or_else(dirs::home_dir).unwrap_or_else(std::env::temp_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(closes: &Arc<std::sync::atomic::AtomicUsize>) -> PendingParts {
        use purrminal_session::{SessionControl, SessionParts};
        struct Probe(Arc<std::sync::atomic::AtomicUsize>);
        impl SessionControl for Probe {
            fn resize(&self, _: u16, _: u16) {}
            fn close(&self) { self.0.fetch_add(1, Ordering::SeqCst); }
            fn is_closed(&self) -> bool { self.0.load(Ordering::SeqCst) != 0 }
            fn wait_closed(&self, _: Duration) -> bool { self.is_closed() }
        }
        PendingParts::new(SessionParts {
            reader: Box::new(std::io::empty()), writer: Box::new(std::io::sink()),
            control: Arc::new(Probe(closes.clone())),
        })
    }

    #[test]
    fn abandoned_success_closes_even_with_a_sender_retained_by_the_transport() {
        use std::sync::atomic::AtomicUsize;
        for (cancel_before_send, drop_before_send) in [(true, false), (false, true), (false, false)] {
            let closes = Arc::new(AtomicUsize::new(0));
            let (tx, rx) = mpsc::channel();
            let mut rx = Some(rx);
            if drop_before_send { drop(rx.take()); }
            deliver(&tx, &AtomicBool::new(cancel_before_send), pending(&closes));
            assert_eq!(closes.load(Ordering::SeqCst), usize::from(cancel_before_send || drop_before_send));
            drop(rx); // unread queue; tx is deliberately still alive
            assert_eq!(closes.load(Ordering::SeqCst), 1);
            drop(tx);
            assert_eq!(closes.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn queued_first_connection_keeps_its_own_split_and_transport() {
        use super::super::{OpenRequest, PreparedLink};
        use std::sync::atomic::AtomicUsize;
        let (a, b) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let completed = |request: OpenRequest, count: &Arc<_>| {
            let (tx, rx) = mpsc::channel();
            deliver(&tx, &AtomicBool::new(false), pending(count));
            request.complete(PreparedLink { parts: rx.try_recv().unwrap(), description: "fixture".into() })
        };
        let (split_a, abandoned) = completed(OpenRequest::routed(Some(17)), &a);
        let (split_b, claimed) = completed(OpenRequest::default(), &b);
        assert_eq!((split_a, split_b), (Some(17), None));
        let link = claimed.take().unwrap();
        assert!(claimed.take().is_none());
        drop((abandoned, claimed));
        assert_eq!(a.load(Ordering::SeqCst), 1);
        assert_eq!(b.load(Ordering::SeqCst), 0);
        drop(link);
        assert_eq!(b.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn stale_reconnect_or_lost_pane_closes_only_its_delivery() {
        use super::super::{LatestDelivery, PreparedLink};
        use std::sync::atomic::AtomicUsize;
        let old = Arc::new(AtomicUsize::new(0));
        let new = Arc::new(AtomicUsize::new(0));
        let mut pane = LatestDelivery::new();
        let offer = |count: &Arc<_>| PreparedLink { parts: pending(count), description: "fixture".into() };
        let stale = pane.offer(offer(&old));
        let current = pane.offer(offer(&new));
        assert_eq!(old.load(Ordering::SeqCst), 1);
        assert!(pane.claim(&stale).is_none());
        assert_eq!(new.load(Ordering::SeqCst), 0);
        drop(pane); // unbound before the current callback was dispatched
        assert_eq!(new.load(Ordering::SeqCst), 1);
        drop(current); // an event cannot take a reconnect without its matching pane
        assert_eq!(new.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn claimed_success_transfers_once_and_closes_only_on_pane_drop() {
        use super::super::{LatestDelivery, PreparedLink};
        use crate::session::{GridSize, RemoteStart, Session, SessionEvent};
        use std::sync::atomic::AtomicUsize;
        let closes = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel();
        deliver(&tx, &AtomicBool::new(false), pending(&closes));
        let mut ticket = LatestDelivery::new();
        let slot = ticket.offer(PreparedLink { parts: rx.try_recv().unwrap(), description: "fixture".into() });
        let ready = ticket.claim(&slot).unwrap();
        assert!(ticket.claim(&slot).is_none());
        drop(ticket);
        let pane = Session::spawn_prepared_remote(ready.description, ready.parts,
            GridSize { cols: 80, rows: 24 }, Default::default());
        assert!(matches!(pane.events.recv_timeout(Duration::from_secs(5)), Ok(SessionEvent::Wakeup)));
        assert!(matches!(pane.events.recv_timeout(Duration::from_secs(5)),
            Ok(SessionEvent::RemoteStart(RemoteStart::Connected))));
        assert_eq!(closes.load(Ordering::SeqCst), 0);
        drop(pane);
        assert_eq!(closes.load(Ordering::SeqCst), 1);
    }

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
    fn individual_auth_modes_only_read_passwords_they_can_use() {
        use SshAuth::*;
        for (auth, reads, labels) in [
            (Some(Agent), 0, vec!["agent"]),
            (Some(PublicKey), 0, vec!["key fixture-key"]),
            (Some(Password), 1, vec!["password"]),
            (Some(KeyboardInteractive), 1, vec!["keyboard-interactive"]),
            (None, 1, vec!["agent", "key fixture-key", "password", "keyboard-interactive"]),
        ] {
            let p = Profile::new("solo", "solo", ProfileKind::Ssh(SshOptions {
                host: "solo.invalid".into(), auth,
                // A literal fixture avoids discovery of the machine's default identity files.
                private_keys: vec!["fixture-key".into()], ..Default::default()
            }));
            let mut config = Config::default();
            config.ssh.known_hosts_file = Some("fixture-known-hosts".into());
            let mut calls = 0;
            let cfg = build_config_with_password(&p, &config, &Secrets::default(), |_| {
                calls += 1;
                Some("fixture".into())
            }).unwrap();
            assert_eq!(calls, reads);
            assert_eq!(cfg.auth.iter().map(AuthMethod::label).collect::<Vec<_>>(), labels);
            assert!(matches!(cfg.host_key_policy, HostKeyPolicy::KnownHosts { unknown: UnknownHostAction::Reject, .. }));
        }
    }

    #[test]
    fn saved_chain_uses_each_hops_own_auth_mode_for_vault_access() {
        let mut config = Config::default();
        config.ssh.known_hosts_file = Some("fixture-known-hosts".into());
        let profile = |id: &str, auth, jump: Option<&str>| Profile::new(id, id, ProfileKind::Ssh(SshOptions {
            host: format!("{id}.invalid"), auth: Some(auth), jump_host: jump.map(str::to_owned),
            private_keys: vec!["fixture-key".into()], ..Default::default()
        }));
        for (hop_auth, target_auth, expected) in [
            (SshAuth::Agent, SshAuth::Password, "target.invalid"),
            (SshAuth::KeyboardInteractive, SshAuth::PublicKey, "hop.invalid"),
        ] {
            let target = profile("target", target_auth, Some("hop"));
            config.profiles = vec![profile("hop", hop_auth, None), target.clone()];
            let mut read_hosts = Vec::new();
            let cfg = build_config_with_password(&target, &config, &Secrets::default(), |o| {
                read_hosts.push(o.host.clone());
                Some("fixture".into())
            }).unwrap();
            assert_eq!(read_hosts, [expected]);
            assert!(cfg.jump.is_some());
        }
    }

    #[test]
    fn password_prompt_only_where_it_can_help() {
        let mut o = SshOptions::default();
        assert!(can_prompt_password(&Profile::new("a", "a", ProfileKind::Ssh(o.clone()))));
        o.auth = Some(purrminal_config::SshAuth::PublicKey);
        assert!(!can_prompt_password(&Profile::new("a", "a", ProfileKind::Ssh(o))));
    }
}
