//! SSH sessions for purrminal, built on `russh`.
//!
//! A connected [`SshSession`] looks like a PTY to the terminal view:
//! a blocking [`Read`](std::io::Read) for output ([`SshReader`]), a
//! [`Write`](std::io::Write) for input ([`SshWriter`]) and a control handle
//! for resize / close / exit status ([`SshControl`]). The async work runs on
//! a small tokio runtime owned by this crate, so GPUI callers never need one.
//!
//! Supported: password, keyboard-interactive (answered with the password),
//! private key files (optionally encrypted), ssh-agent; `known_hosts`
//! verification (strict, trust-on-first-use or an interactive callback);
//! agent forwarding; remote command or login shell; keepalive; jump hosts
//! (chained, each hop authenticated on its own); SOCKS5 / HTTP CONNECT
//! proxies and `ProxyCommand`; local, remote and dynamic (SOCKS) port
//! forwarding, at connect time or added to a live session.

mod auth;
mod forward;
mod handler;
mod hostkeys;
pub mod proxy;
mod session;

pub use auth::{AgentKey, AuthMethod};

/// Blocking [`auth::agent_keys`] on the crate runtime.
pub fn agent_keys_blocking(socket: Option<&std::path::Path>) -> Result<Vec<AgentKey>, SshError> {
    let socket = socket.map(|p| p.to_path_buf());
    block_on(async move { auth::agent_keys(socket.as_deref()).await })
}
pub use forward::{ActiveForward, ForwardKind, PortForward};
pub use hostkeys::{HostKeyDecision, HostKeyInfo, HostKeyPolicy, HostKeyPrompt, HostKeyStatus, UnknownHostAction};
pub use proxy::Transport;
pub use session::{SshControl, SshReader, SshSession, SshWriter};

/// Algorithms agreed in the key exchange, for status displays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Negotiated {
    pub kex: String,
    pub cipher: String,
    pub mac: String,
    pub host_key: String,
}
// ConnectStep and ProgressHook are defined below.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum SshError {
    #[error("connecting to {addr}: {source}")]
    Connect {
        addr: String,
        source: std::io::Error,
    },
    #[error("timed out connecting to {0}")]
    Timeout(String),
    #[error("SSH host verification requires a known_hosts path. Set ssh.known_hosts_file in settings or make the user home directory available.")]
    MissingKnownHostsPath,
    #[error("host key for {host} is not in known_hosts ({fingerprint})")]
    UnknownHostKey { host: String, fingerprint: String },
    #[error("HOST KEY FOR {host} HAS CHANGED (known_hosts line {line}); now {fingerprint}")]
    HostKeyChanged {
        host: String,
        line: usize,
        fingerprint: String,
    },
    #[error("host key for {host} was rejected")]
    HostKeyRejected { host: String },
    #[error("authentication failed (tried: {})", tried.join(", "))]
    AuthFailed { tried: Vec<String> },
    #[error("loading key {path}: {source}")]
    Key {
        path: PathBuf,
        source: russh::keys::Error,
    },
    #[error("ssh-agent: {0}")]
    Agent(String),
    #[error("server refused {0}")]
    Refused(&'static str),
    #[error(transparent)]
    Protocol(#[from] russh::Error),
    #[error("known_hosts: {0}")]
    KnownHosts(russh::keys::Error),
    #[error("via jump host {via}: {source}")]
    Jump { via: String, source: Box<SshError> },
    #[error("port forward {0}")]
    Forward(String),
    #[error("profile: {0}")]
    Profile(String),
}

/// Everything needed to open one interactive session.
#[derive(Clone)]
pub struct SshConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Tried in order until one succeeds.
    pub auth: Vec<AuthMethod>,
    pub host_key_policy: HostKeyPolicy,
    pub agent_forward: bool,
    /// `None` uses `$SSH_AUTH_SOCK` (for agent auth and forwarding).
    pub agent_socket: Option<PathBuf>,
    /// `None` opens a login shell.
    pub command: Option<String>,
    /// Request a PTY (true for terminals; false for plain exec).
    pub pty: bool,
    pub term: String,
    pub cols: u16,
    pub rows: u16,
    pub env: Vec<(String, String)>,
    pub connect_timeout: Duration,
    /// Zero disables keepalive.
    pub keepalive_interval: Duration,
    pub keepalive_max: usize,
    /// How to reach `host` when there is no jump host.
    pub transport: Transport,
    proxy_env_remove: Vec<OsString>,
    /// Connect through this host first (it may have its own jump host).
    pub jump: Option<Box<SshConfig>>,
    /// Port forwards to set up once connected.
    pub forwards: Vec<PortForward>,
    /// Observer for connection milestones (UI progress). Applied to every
    /// hop of a jump chain when set with [`SshConfig::set_progress`].
    pub progress: Option<ProgressHook>,
}

/// A connection milestone, reported in order for each hop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectStep {
    /// Opening TCP / proxy / jump channel to `host:port`.
    Transport { host: String, port: u16 },
    /// Transport is up; key exchange and host key check.
    Handshake { host: String },
    /// Host key accepted; trying auth methods.
    Authenticating { host: String, methods: Vec<String> },
    /// Authenticated; requesting PTY and shell on the final host.
    OpeningShell,
}

pub type ProgressHook = std::sync::Arc<dyn Fn(ConnectStep) + Send + Sync>;

impl SshConfig {
    pub fn new(host: impl Into<String>, port: u16, user: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            port,
            user: user.into(),
            auth: vec![],
            host_key_policy: HostKeyPolicy::default(),
            agent_forward: false,
            agent_socket: None,
            command: None,
            pty: true,
            term: "xterm-256color".into(),
            cols: 80,
            rows: 24,
            env: vec![],
            connect_timeout: Duration::from_secs(20),
            keepalive_interval: Duration::from_secs(5),
            keepalive_max: 10,
            transport: Transport::Direct,
            proxy_env_remove: vec![],
            jump: None,
            forwards: vec![],
            progress: None,
        }
    }

    /// Sets the progress observer on this config and every jump hop.
    pub fn set_progress(&mut self, hook: ProgressHook) {
        let mut cur = Some(self);
        while let Some(c) = cur {
            c.progress = Some(hook.clone());
            cur = c.jump.as_deref_mut();
        }
    }

    pub(crate) fn report(&self, step: ConnectStep) {
        if let Some(p) = &self.progress {
            p(step);
        }
    }

    /// Keep an application-only variable out of ProxyCommand children, including
    /// those started by any jump host already configured on this connection.
    pub fn exclude_proxy_env(&mut self, key: impl Into<OsString>) {
        let key = key.into();
        let mut hop = Some(self);
        while let Some(config) = hop {
            if !config.proxy_env_remove.contains(&key) {
                config.proxy_env_remove.push(key.clone());
            }
            hop = config.jump.as_deref_mut();
        }
    }

    /// Builds the config for SSH profile `id` from a whole purrminal-config
    /// [`Config`](purrminal_config::Config), resolving the jump-host chain.
    /// `password` is asked for each hop's profile (from the vault, a prompt…).
    pub fn from_config(
        config: &purrminal_config::Config,
        id: &str,
        mut password: impl FnMut(&purrminal_config::Profile) -> Option<String>,
    ) -> Result<Self, SshError> {
        let chain = config.jump_chain(id).map_err(SshError::Profile)?;
        let target = config
            .profile(id)
            .ok_or_else(|| SshError::Profile(format!("unknown profile {id:?}")))?;
        let home = dirs::home_dir();
        let policy = hostkeys::profile_policy(&config.ssh, home.as_deref())?;
        let mut cfg: Option<SshConfig> = None;
        for p in chain.into_iter().chain(std::iter::once(target)) {
            let purrminal_config::ProfileKind::Ssh(o) = &p.kind else {
                return Err(SshError::Profile(format!(
                    "{:?} is not an SSH profile",
                    p.id
                )));
            };
            let mut c = Self::build_profile(
                o,
                &config.ssh,
                password(p),
                home.as_deref(),
                policy.clone(),
            );
            if let Some(j) = cfg.take() {
                c.jump = Some(Box::new(j));
            }
            cfg = Some(c);
        }
        Ok(cfg.expect("chain contains the target"))
    }

    /// Builds a config from a purrminal-config SSH profile. `password` comes
    /// from the caller's secret store (never from the config file).
    pub fn from_profile(
        opts: &purrminal_config::SshOptions,
        global: &purrminal_config::SshGlobal,
        password: Option<String>,
    ) -> Result<Self, SshError> {
        let home = dirs::home_dir();
        let policy = hostkeys::profile_policy(global, home.as_deref())?;
        Ok(Self::build_profile(
            opts,
            global,
            password,
            home.as_deref(),
            policy,
        ))
    }

    fn build_profile(
        opts: &purrminal_config::SshOptions,
        global: &purrminal_config::SshGlobal,
        password: Option<String>,
        home: Option<&std::path::Path>,
        policy: HostKeyPolicy,
    ) -> Self {
        use purrminal_config::SshAuth;
        let mut c = Self::new(opts.host.clone(), opts.port, opts.user.clone());
        c.agent_forward = opts.agent_forward;
        c.agent_socket = global
            .agent_socket
            .as_deref()
            .map(|p| expand_tilde(p, home));
        c.term = opts.term.clone();
        c.keepalive_interval = Duration::from_millis(opts.keepalive_interval as u64);
        c.keepalive_max = opts.keepalive_count_max as usize;
        c.transport = if let Some(h) = &opts.socks_proxy_host {
            Transport::Socks5 {
                host: h.clone(),
                port: opts.socks_proxy_port.unwrap_or(1080),
            }
        } else if let Some(h) = &opts.http_proxy_host {
            Transport::HttpConnect {
                host: h.clone(),
                port: opts.http_proxy_port.unwrap_or(8080),
            }
        } else if let Some(cmd) = &opts.proxy_command {
            Transport::Command(cmd.clone())
        } else {
            Transport::Direct
        };
        c.forwards = opts
            .forwarded_ports
            .iter()
            .map(PortForward::from_config)
            .collect();
        if let Some(ms) = opts.ready_timeout {
            c.connect_timeout = Duration::from_millis(ms as u64);
        }
        c.host_key_policy = policy;
        let keys: Vec<AuthMethod> = if opts.private_keys.is_empty() {
            auth::key_paths(home)
                .into_iter()
                .map(|p| AuthMethod::key_file(p, None))
                .collect()
        } else {
            opts.private_keys
                .iter()
                .map(|p| AuthMethod::key_file(expand_tilde(p, home), None))
                .collect()
        };
        let pw = |p: &Option<String>| p.clone().map(AuthMethod::Password).into_iter();
        let ki = |p: &Option<String>| p.clone().map(AuthMethod::KeyboardInteractive).into_iter();
        c.auth = match opts.auth {
            Some(SshAuth::Password) => pw(&password).collect(),
            Some(SshAuth::KeyboardInteractive) => ki(&password).collect(),
            Some(SshAuth::Agent) => vec![AuthMethod::Agent],
            Some(SshAuth::PublicKey) => keys,
            None => std::iter::once(AuthMethod::Agent)
                .chain(keys)
                .chain(pw(&password))
                .chain(ki(&password))
                .collect(),
        };
        c
    }
}

pub(crate) fn home_relative(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("~/");
    #[cfg(windows)]
    let rest = rest.or_else(|| path.strip_prefix("~\\"));
    rest
}

pub(crate) fn expand_tilde(path: &str, home: Option<&std::path::Path>) -> PathBuf {
    match (home_relative(path), home) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    }
}

/// The crate's private runtime (2 worker threads), created on first use.
pub fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("purrminal-ssh")
            .enable_all()
            .build()
            .expect("tokio runtime")
    })
}

/// Runs `fut` to completion on the crate runtime from synchronous code
/// (e.g. a GPUI background thread). Don't call it from async code.
pub fn block_on<T: Send + 'static>(fut: impl std::future::Future<Output = T> + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    runtime().spawn(async move {
        let _ = tx.send(fut.await);
    });
    rx.recv().expect("task on the purrminal-ssh runtime panicked")
}

/// Connects, authenticates and opens the shell/command channel.
pub async fn connect(cfg: SshConfig) -> Result<SshSession, SshError> {
    session::connect(cfg).await
}

/// Blocking [`connect`] for non-async callers (e.g. a GPUI background task).
/// Must not be called from inside a tokio runtime.
pub fn connect_blocking(cfg: SshConfig) -> Result<SshSession, SshError> {
    runtime().block_on(session::connect(cfg))
}

#[cfg(test)]
mod proxy_env_tests {
    use super::*;

    #[test]
    fn proxy_exclusion_applies_to_every_configured_hop() {
        let entry = SshConfig::new("entry.invalid", 22, "test");
        let mut intermediate = SshConfig::new("intermediate.invalid", 22, "test");
        intermediate.jump = Some(Box::new(entry));
        let mut target = SshConfig::new("target.invalid", 22, "test");
        target.jump = Some(Box::new(intermediate));
        target.exclude_proxy_env("PURRMINAL_TEST_FIXTURE_ONLY");
        target.exclude_proxy_env("PURRMINAL_TEST_FIXTURE_ONLY");

        let mut count = 0;
        let mut hop = Some(&target);
        while let Some(config) = hop {
            assert_eq!(config.proxy_env_remove, [OsString::from("PURRMINAL_TEST_FIXTURE_ONLY")]);
            hop = config.jump.as_deref();
            count += 1;
        }
        assert_eq!(count, 3);
    }
}
