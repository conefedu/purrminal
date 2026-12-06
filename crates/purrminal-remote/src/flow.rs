//! The connect flow state machine behind the connecting card.
//!
//! The UI owns a [`ConnectFlow`], feeds it [`FlowEvent`]s (from the user and
//! from the background connection attempt) and acts on the returned
//! [`Command`]s. Time is passed in explicitly (milliseconds on any monotonic
//! clock) so the machine is deterministic under test.

use purrminal_ssh::{ConnectStep, SshError};

/// The milestones drawn as the pipeline on the connecting card.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Stage {
    Transport,
    Handshake,
    HostKey,
    Auth,
    Shell,
}

impl Stage {
    pub const ALL: [Stage; 5] = [Stage::Transport, Stage::Handshake, Stage::HostKey, Stage::Auth, Stage::Shell];
    pub fn label(self) -> &'static str {
        match self {
            Stage::Transport => "LINK",
            Stage::Handshake => "KEX",
            Stage::HostKey => "TRUST",
            Stage::Auth => "AUTH",
            Stage::Shell => "SHELL",
        }
    }
    pub fn index(self) -> usize {
        Stage::ALL.iter().position(|s| *s == self).unwrap()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorClass {
    /// Refused, unreachable, DNS.
    Network,
    Timeout,
    /// Unknown key that policy rejected.
    HostKeyUnknown,
    /// MITM warning: key differs from known_hosts.
    HostKeyChanged,
    HostKeyRejected,
    Auth,
    /// Encrypted private key needs (another) passphrase.
    KeyLocked,
    /// Profile / config problem (missing key file, bad jump host…).
    Config,
    Protocol,
    /// The live session ended.
    Closed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlowError {
    pub class: ErrorClass,
    pub title: String,
    pub detail: String,
    pub hint: Option<String>,
    /// For [`ErrorClass::KeyLocked`]: the key file.
    pub key_path: Option<String>,
    /// For jump chains: the hop that failed (`user@host:port`).
    pub via: Option<String>,
}

impl FlowError {
    pub fn new(class: ErrorClass, title: &str, detail: impl Into<String>) -> Self {
        Self { class, title: title.into(), detail: detail.into(), hint: None, key_path: None, via: None }
    }
    fn hint(mut self, h: &str) -> Self {
        self.hint = Some(h.into());
        self
    }
    /// Worth retrying automatically (reconnect loop) — transient failures only.
    pub fn transient(&self) -> bool {
        matches!(self.class, ErrorClass::Network | ErrorClass::Timeout | ErrorClass::Closed | ErrorClass::Protocol)
    }
}

/// Maps an SSH error to a user-facing error card.
pub fn classify(e: &SshError) -> FlowError {
    use ErrorClass::*;
    match e {
        SshError::Jump { via, source } => {
            let mut inner = classify(source);
            inner.title = format!("{} (via {via})", inner.title);
            inner.via = Some(via.clone());
            inner
        }
        SshError::Connect { addr, source } => {
            let (title, hint) = match source.kind() {
                std::io::ErrorKind::ConnectionRefused => ("Connection refused", "Nothing is listening on that port. Check the port and that sshd is running."),
                std::io::ErrorKind::TimedOut => ("Host did not answer", "A firewall may be dropping packets. Check the address or try a jump host."),
                _ if source.to_string().contains("lookup") || source.to_string().contains("resolve") || source.to_string().contains("not known") => {
                    ("Host not found", "The name did not resolve. Check spelling or DNS.")
                }
                _ => ("Network unreachable", "Check the address, VPN and proxy settings."),
            };
            FlowError::new(Network, title, format!("{addr}: {source}")).hint(hint)
        }
        SshError::Timeout(addr) => FlowError::new(Timeout, "Timed out", format!("no SSH handshake from {addr}"))
            .hint("Raise the ready timeout in the profile, or check the network path."),
        SshError::MissingKnownHostsPath => FlowError::new(Config, "No known_hosts file", e.to_string()),
        SshError::UnknownHostKey { host, fingerprint } => {
            FlowError::new(HostKeyUnknown, "Unverified host", format!("{host} presented {fingerprint}"))
                .hint("Verify the fingerprint with the server owner, then trust it.")
        }
        SshError::HostKeyChanged { host, line, fingerprint } => FlowError::new(
            HostKeyChanged,
            "Host key changed",
            format!("{host} now presents {fingerprint}; known_hosts line {line} has a different key"),
        )
        .hint("This can mean someone is intercepting the connection. If the server was reinstalled, remove the old line from known_hosts."),
        SshError::HostKeyRejected { host } => FlowError::new(HostKeyRejected, "Host key rejected", format!("you declined the key for {host}")),
        SshError::AuthFailed { tried } => FlowError::new(
            Auth,
            "Authentication failed",
            if tried.is_empty() { "no auth methods were available".into() } else { format!("tried {}", tried.join(", ")) },
        )
        .hint("Check the user name, or add a key / password to the profile."),
        SshError::Key { path, source } => {
            let msg = source.to_string().to_lowercase();
            // russh's KeyIsEncrypted reads "The key is encrypted".
            let locked = ["crypt", "passphrase", "cipher", "padding"].iter().any(|k| msg.contains(k));
            if locked {
                let mut f = FlowError::new(KeyLocked, "Key is locked", format!("{} needs a passphrase", path.display()));
                f.key_path = Some(path.display().to_string());
                f
            } else {
                FlowError::new(Config, "Cannot load key", format!("{}: {source}", path.display()))
                    .hint("Check the key path in the profile.")
            }
        }
        SshError::Agent(m) => FlowError::new(Auth, "ssh-agent unavailable", m.clone()).hint("Start ssh-agent or pick another auth method."),
        SshError::Refused(what) => FlowError::new(Protocol, "Server refused request", format!("server refused {what}")),
        SshError::Protocol(p) => FlowError::new(Protocol, "Connection dropped", p.to_string()),
        SshError::KnownHosts(k) => FlowError::new(Config, "known_hosts unreadable", k.to_string()),
        SshError::Forward(m) => FlowError::new(Network, "Forward failed", m.clone()),
        SshError::Profile(m) => FlowError::new(Config, "Profile problem", m.clone()),
    }
}

/// What the connection needs from the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Secret {
    Password { user: String, host: String },
    Passphrase { key_path: String },
}

/// The host key dialog payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostKeyView {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    pub fingerprint: String,
    /// `Some(line)` if known_hosts has a different key (changed).
    pub changed_line: Option<usize>,
}

impl HostKeyView {
    /// The fingerprint body split into 4-char groups for legibility
    /// (`SHA256:abcd efgh …`).
    pub fn grouped(&self) -> Vec<String> {
        let body = self.fingerprint.strip_prefix("SHA256:").unwrap_or(&self.fingerprint);
        body.chars().collect::<Vec<_>>().chunks(4).map(|c| c.iter().collect()).collect()
    }

    /// A deterministic 8×8 symmetric glyph derived from the fingerprint
    /// bytes, for at-a-glance comparison (true = lit cell). Pure function of
    /// the fingerprint text.
    pub fn glyph(&self) -> [[bool; 8]; 8] {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut bits = [0u64; 2];
        for (i, b) in self.fingerprint.bytes().enumerate() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
            bits[i % 2] ^= h.rotate_left((i % 61) as u32);
        }
        let mut g = [[false; 8]; 8];
        for (y, row) in g.iter_mut().enumerate() {
            for x in 0..4 {
                let bit = (bits[y / 4] >> ((y % 4) * 16 + x * 4)) & 1 == 1;
                row[x] = bit;
                row[7 - x] = bit;
            }
        }
        g
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FlowState {
    Idle,
    Connecting { stage: Stage, attempt: u32, started_ms: u64, detail: String },
    VerifyHostKey { key: HostKeyView, attempt: u32, started_ms: u64 },
    NeedSecret { secret: Secret, error: Option<String>, tries: u32, attempt: u32 },
    Connected { since_ms: u64, latency_ms: u64 },
    Reconnecting { attempt: u32, at_ms: u64, reason: String },
    Failed { error: FlowError, attempt: u32 },
    Cancelled,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FlowEvent {
    Start { now: u64 },
    Step(ConnectStep),
    HostKeyPrompt(HostKeyView),
    HostKeyDecision { accept: bool, save: bool },
    /// The attempt failed.
    Failed(FlowError),
    SecretSubmitted { now: u64 },
    SecretCancelled,
    Connected { now: u64 },
    /// A connected session ended.
    Disconnected { now: u64, reason: String },
    Tick { now: u64 },
    Retry { now: u64 },
    Cancel,
}

impl FlowEvent {
    fn now(&self) -> Option<u64> {
        match self {
            FlowEvent::Start { now }
            | FlowEvent::SecretSubmitted { now }
            | FlowEvent::Connected { now }
            | FlowEvent::Disconnected { now, .. }
            | FlowEvent::Tick { now }
            | FlowEvent::Retry { now } => Some(*now),
            _ => None,
        }
    }
}

/// Side effects the UI must perform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Start a new background connection attempt (with secrets gathered so far).
    Attempt,
    /// Unblock the waiting host key callback.
    AnswerHostKey { accept: bool, save: bool },
    /// Abort the in-flight attempt.
    Abort,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReconnectPolicy {
    pub enabled: bool,
    pub max_attempts: u32,
    pub base_ms: u64,
    pub max_ms: u64,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self { enabled: true, max_attempts: 6, base_ms: 1000, max_ms: 30_000 }
    }
}

impl ReconnectPolicy {
    /// Exponential backoff: base, 2×base, 4×base … capped.
    pub fn delay_ms(&self, attempt: u32) -> u64 {
        let shift = attempt.saturating_sub(1).min(20);
        (self.base_ms << shift).min(self.max_ms)
    }
}

pub const MAX_SECRET_TRIES: u32 = 3;

#[derive(Clone, Debug)]
pub struct ConnectFlow {
    pub state: FlowState,
    pub policy: ReconnectPolicy,
    /// Whether a password prompt makes sense for this profile (auto or
    /// password / keyboard-interactive auth).
    pub can_prompt_password: bool,
    pub user: String,
    pub host: String,
    /// Stages completed in the current attempt (for the pipeline).
    pub done: Vec<Stage>,
    /// Hop currently being worked on (jump chains).
    pub hop: Option<String>,
    /// True while a reconnect cycle is running (affects failure routing).
    reconnecting: bool,
    /// Secret tries consumed by the attempt in flight.
    pending_tries: u32,
    /// Latest clock value seen in any event.
    last_now: u64,
    pub log: Vec<String>,
}

impl ConnectFlow {
    pub fn new(user: &str, host: &str, can_prompt_password: bool, policy: ReconnectPolicy) -> Self {
        Self {
            state: FlowState::Idle,
            policy,
            can_prompt_password,
            user: user.into(),
            host: host.into(),
            done: vec![],
            hop: None,
            reconnecting: false,
            pending_tries: 0,
            last_now: 0,
            log: vec![],
        }
    }

    fn attempt(&self) -> u32 {
        match &self.state {
            FlowState::Connecting { attempt, .. }
            | FlowState::VerifyHostKey { attempt, .. }
            | FlowState::NeedSecret { attempt, .. }
            | FlowState::Reconnecting { attempt, .. }
            | FlowState::Failed { attempt, .. } => *attempt,
            _ => 0,
        }
    }

    fn begin(&mut self, now: u64, attempt: u32) -> Vec<Command> {
        self.done.clear();
        self.hop = None;
        self.state = FlowState::Connecting { stage: Stage::Transport, attempt, started_ms: now, detail: String::new() };
        vec![Command::Attempt]
    }

    fn mark(&mut self, upto: Stage) {
        for s in Stage::ALL {
            if s < upto && !self.done.contains(&s) {
                self.done.push(s);
            }
        }
    }

    /// Whether the connecting card is busy (spinner) as opposed to waiting on
    /// the user or idle.
    pub fn busy(&self) -> bool {
        matches!(self.state, FlowState::Connecting { .. } | FlowState::Reconnecting { .. })
    }

    pub fn handle(&mut self, ev: FlowEvent) -> Vec<Command> {
        use FlowState as S;
        let attempt = self.attempt();
        if let Some(n) = ev.now() {
            self.last_now = self.last_now.max(n);
        }
        match (&mut self.state, ev) {
            (S::Idle | S::Failed { .. } | S::Cancelled, FlowEvent::Start { now }) => {
                self.reconnecting = false;
                self.log.push("connect".into());
                self.begin(now, 1)
            }
            (S::Failed { .. }, FlowEvent::Retry { now }) => {
                self.reconnecting = false;
                self.log.push("retry".into());
                self.begin(now, attempt + 1)
            }
            (S::Connecting { stage, detail, .. }, FlowEvent::Step(step)) => {
                let (s, d, hop) = match step {
                    ConnectStep::Transport { host, port } => (Stage::Transport, format!("{host}:{port}"), Some(host)),
                    ConnectStep::Handshake { host } => (Stage::Handshake, format!("key exchange with {host}"), Some(host)),
                    ConnectStep::Authenticating { host, methods } => (Stage::Auth, format!("{} → {}", host, methods.join(" · ")), Some(host)),
                    ConnectStep::OpeningShell => (Stage::Shell, "requesting pty + shell".into(), None),
                };
                // A jump chain restarts LINK for the next hop; keep the furthest stage.
                if s >= *stage || hop.as_deref() != self.hop.as_deref() {
                    *stage = s;
                }
                *detail = d;
                if hop.is_some() {
                    self.hop = hop;
                }
                let st = *stage;
                self.mark(st);
                vec![]
            }
            (S::Connecting { started_ms, .. }, FlowEvent::HostKeyPrompt(key)) => {
                let started = *started_ms;
                self.mark(Stage::HostKey);
                self.state = S::VerifyHostKey { key, attempt, started_ms: started };
                vec![]
            }
            (S::VerifyHostKey { started_ms, .. }, FlowEvent::HostKeyDecision { accept, save }) => {
                let started = *started_ms;
                if accept {
                    self.mark(Stage::Auth);
                    self.state = S::Connecting { stage: Stage::Auth, attempt, started_ms: started, detail: "host trusted".into() };
                }
                // A rejection comes back as Failed(HostKeyRejected) from the attempt.
                vec![Command::AnswerHostKey { accept, save }]
            }
            (S::VerifyHostKey { .. }, FlowEvent::Cancel) => {
                self.state = S::Cancelled;
                vec![Command::AnswerHostKey { accept: false, save: false }, Command::Abort]
            }
            (S::Connecting { started_ms, .. } | S::VerifyHostKey { started_ms, .. }, FlowEvent::Connected { now }) => {
                let latency = now.saturating_sub(*started_ms);
                self.done = Stage::ALL.to_vec();
                self.reconnecting = false;
                self.state = S::Connected { since_ms: now, latency_ms: latency };
                vec![]
            }
            (S::Connecting { .. } | S::VerifyHostKey { .. }, FlowEvent::Failed(err)) => self.on_failure(err, attempt),
            (S::NeedSecret { .. }, FlowEvent::SecretSubmitted { now }) => {
                let tries = match &self.state {
                    S::NeedSecret { tries, .. } => *tries,
                    _ => 0,
                };
                self.done.clear();
                self.state = S::Connecting { stage: Stage::Auth, attempt, started_ms: now, detail: "retrying with credentials".into() };
                self.pending_tries = tries;
                vec![Command::Attempt]
            }
            (S::NeedSecret { .. }, FlowEvent::SecretCancelled | FlowEvent::Cancel) => {
                self.state = S::Cancelled;
                vec![]
            }
            (S::Connected { .. }, FlowEvent::Disconnected { now, reason }) => {
                if self.policy.enabled {
                    self.reconnecting = true;
                    self.state = S::Reconnecting { attempt: 1, at_ms: now + self.policy.delay_ms(1), reason };
                } else {
                    self.state = S::Failed { error: FlowError::new(ErrorClass::Closed, "Session ended", reason), attempt: 0 };
                }
                vec![]
            }
            (S::Reconnecting { attempt, at_ms, .. }, FlowEvent::Tick { now }) if now >= *at_ms => {
                let a = *attempt;
                self.begin(now, a)
            }
            (S::Reconnecting { attempt, .. }, FlowEvent::Retry { now }) => {
                let a = *attempt;
                self.begin(now, a)
            }
            (S::Connecting { .. } | S::Reconnecting { .. }, FlowEvent::Cancel) => {
                self.state = S::Cancelled;
                self.reconnecting = false;
                vec![Command::Abort]
            }
            (_, _) => vec![],
        }
    }

    fn on_failure(&mut self, err: FlowError, attempt: u32) -> Vec<Command> {
        use FlowState as S;
        self.log.push(format!("fail: {}", err.title));
        let tries = std::mem::take(&mut self.pending_tries);
        // Credentials the user can fix right here.
        let secret = match err.class {
            ErrorClass::KeyLocked => err.key_path.clone().map(|key_path| Secret::Passphrase { key_path }),
            ErrorClass::Auth if self.can_prompt_password && err.via.is_none() => {
                Some(Secret::Password { user: self.user.clone(), host: self.host.clone() })
            }
            _ => None,
        };
        if let Some(secret) = secret {
            if tries < MAX_SECRET_TRIES {
                let error = (tries > 0).then(|| match &secret {
                    Secret::Password { .. } => "Wrong password. Try again.".to_string(),
                    Secret::Passphrase { .. } => "Wrong passphrase. Try again.".to_string(),
                });
                self.reconnecting = false;
                self.state = S::NeedSecret { secret, error, tries: tries + 1, attempt };
                return vec![];
            }
        }
        if self.reconnecting && err.transient() && attempt < self.policy.max_attempts {
            let next = attempt + 1;
            // `at_ms` is relative to the failure; callers pass Tick with their clock.
            let at = self.last_now.saturating_add(self.policy.delay_ms(next));
            self.state = S::Reconnecting { attempt: next, at_ms: at, reason: err.detail.clone() };
            return vec![];
        }
        self.reconnecting = false;
        self.state = S::Failed { error: err, attempt };
        vec![]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow() -> ConnectFlow {
        ConnectFlow::new("ops", "db", true, ReconnectPolicy::default())
    }

    fn net() -> FlowError {
        FlowError::new(ErrorClass::Network, "Connection refused", "x")
    }

    fn auth() -> FlowError {
        FlowError::new(ErrorClass::Auth, "Authentication failed", "tried agent")
    }

    #[test]
    fn happy_path_with_host_key_prompt() {
        let mut f = flow();
        assert_eq!(f.handle(FlowEvent::Start { now: 0 }), vec![Command::Attempt]);
        assert!(f.busy());
        f.handle(FlowEvent::Step(ConnectStep::Transport { host: "db".into(), port: 22 }));
        f.handle(FlowEvent::Step(ConnectStep::Handshake { host: "db".into() }));
        assert_eq!(f.done, vec![Stage::Transport]);
        let key = HostKeyView { host: "db".into(), port: 22, algorithm: "ssh-ed25519".into(), fingerprint: "SHA256:abcdefgh".into(), changed_line: None };
        f.handle(FlowEvent::HostKeyPrompt(key.clone()));
        assert!(matches!(f.state, FlowState::VerifyHostKey { .. }));
        assert!(!f.busy());
        assert_eq!(f.handle(FlowEvent::HostKeyDecision { accept: true, save: true }), vec![Command::AnswerHostKey { accept: true, save: true }]);
        assert!(matches!(f.state, FlowState::Connecting { stage: Stage::Auth, .. }));
        f.handle(FlowEvent::Step(ConnectStep::OpeningShell));
        f.handle(FlowEvent::Connected { now: 420 });
        assert_eq!(f.state, FlowState::Connected { since_ms: 420, latency_ms: 420 });
        assert_eq!(f.done.len(), 5);
    }

    #[test]
    fn rejecting_host_key_fails_without_retry_loop() {
        let mut f = flow();
        f.handle(FlowEvent::Start { now: 0 });
        f.handle(FlowEvent::HostKeyPrompt(HostKeyView { host: "h".into(), port: 22, algorithm: "a".into(), fingerprint: "f".into(), changed_line: Some(3) }));
        assert_eq!(f.handle(FlowEvent::HostKeyDecision { accept: false, save: false }), vec![Command::AnswerHostKey { accept: false, save: false }]);
        f.handle(FlowEvent::Failed(FlowError::new(ErrorClass::HostKeyRejected, "Host key rejected", "")));
        assert!(matches!(f.state, FlowState::Failed { error: FlowError { class: ErrorClass::HostKeyRejected, .. }, .. }));
    }

    #[test]
    fn password_prompt_retries_then_gives_up() {
        let mut f = flow();
        f.handle(FlowEvent::Start { now: 0 });
        f.handle(FlowEvent::Failed(auth()));
        assert_eq!(f.state, FlowState::NeedSecret { secret: Secret::Password { user: "ops".into(), host: "db".into() }, error: None, tries: 1, attempt: 1 });
        for i in 1..MAX_SECRET_TRIES {
            assert_eq!(f.handle(FlowEvent::SecretSubmitted { now: 10 }), vec![Command::Attempt]);
            f.handle(FlowEvent::Failed(auth()));
            let FlowState::NeedSecret { error, tries, .. } = &f.state else { panic!("{:?}", f.state) };
            assert_eq!(*tries, i + 1);
            assert_eq!(error.as_deref(), Some("Wrong password. Try again."));
        }
        f.handle(FlowEvent::SecretSubmitted { now: 10 });
        f.handle(FlowEvent::Failed(auth()));
        assert!(matches!(f.state, FlowState::Failed { .. }));
        // Retry from the error card starts a fresh attempt.
        assert_eq!(f.handle(FlowEvent::Retry { now: 99 }), vec![Command::Attempt]);
        assert!(matches!(f.state, FlowState::Connecting { attempt: 2, .. }));
    }

    #[test]
    fn no_password_prompt_for_key_only_profiles_or_jump_failures() {
        let mut f = ConnectFlow::new("u", "h", false, ReconnectPolicy::default());
        f.handle(FlowEvent::Start { now: 0 });
        f.handle(FlowEvent::Failed(auth()));
        assert!(matches!(f.state, FlowState::Failed { .. }));
        let mut f = flow();
        f.handle(FlowEvent::Start { now: 0 });
        let mut e = auth();
        e.via = Some("j@bastion:22".into());
        f.handle(FlowEvent::Failed(e));
        assert!(matches!(f.state, FlowState::Failed { .. }));
    }

    #[test]
    fn locked_key_asks_for_passphrase() {
        let mut f = ConnectFlow::new("u", "h", false, ReconnectPolicy::default());
        f.handle(FlowEvent::Start { now: 0 });
        let mut e = FlowError::new(ErrorClass::KeyLocked, "Key is locked", "");
        e.key_path = Some("/k/id_rsa".into());
        f.handle(FlowEvent::Failed(e));
        assert_eq!(f.state, FlowState::NeedSecret { secret: Secret::Passphrase { key_path: "/k/id_rsa".into() }, error: None, tries: 1, attempt: 1 });
        f.handle(FlowEvent::SecretCancelled);
        assert_eq!(f.state, FlowState::Cancelled);
        assert_eq!(f.handle(FlowEvent::Start { now: 5 }), vec![Command::Attempt]);
    }

    #[test]
    fn auto_reconnect_with_backoff() {
        let mut f = flow();
        f.handle(FlowEvent::Start { now: 0 });
        f.handle(FlowEvent::Connected { now: 100 });
        f.handle(FlowEvent::Disconnected { now: 1000, reason: "eof".into() });
        assert_eq!(f.state, FlowState::Reconnecting { attempt: 1, at_ms: 2000, reason: "eof".into() });
        assert!(f.handle(FlowEvent::Tick { now: 1500 }).is_empty());
        assert_eq!(f.handle(FlowEvent::Tick { now: 2000 }), vec![Command::Attempt]);
        f.handle(FlowEvent::Failed(net()));
        assert_eq!(f.state, FlowState::Reconnecting { attempt: 2, at_ms: 4000, reason: "x".into() });
        // Manual "retry now" skips the wait.
        assert_eq!(f.handle(FlowEvent::Retry { now: 2500 }), vec![Command::Attempt]);
        for _ in 2..6 {
            f.handle(FlowEvent::Failed(net()));
            let FlowState::Reconnecting { attempt, .. } = f.state.clone() else { panic!("{:?}", f.state) };
            f.handle(FlowEvent::Retry { now: 3000 + attempt as u64 });
        }
        f.handle(FlowEvent::Failed(net()));
        assert!(matches!(f.state, FlowState::Failed { attempt: 6, .. }), "{:?}", f.state);
    }

    #[test]
    fn reconnect_stops_on_auth_errors_and_can_be_cancelled() {
        let mut f = ConnectFlow::new("u", "h", false, ReconnectPolicy::default());
        f.handle(FlowEvent::Start { now: 0 });
        f.handle(FlowEvent::Connected { now: 1 });
        f.handle(FlowEvent::Disconnected { now: 2, reason: "reset".into() });
        f.handle(FlowEvent::Tick { now: 5000 });
        f.handle(FlowEvent::Failed(auth()));
        assert!(matches!(f.state, FlowState::Failed { .. }));
        let mut f = flow();
        f.handle(FlowEvent::Start { now: 0 });
        f.handle(FlowEvent::Connected { now: 1 });
        f.handle(FlowEvent::Disconnected { now: 2, reason: "reset".into() });
        assert_eq!(f.handle(FlowEvent::Cancel), vec![Command::Abort]);
        assert_eq!(f.state, FlowState::Cancelled);
    }

    #[test]
    fn disabled_reconnect_reports_closed() {
        let mut f = ConnectFlow::new("u", "h", true, ReconnectPolicy { enabled: false, ..Default::default() });
        f.handle(FlowEvent::Start { now: 0 });
        f.handle(FlowEvent::Connected { now: 1 });
        f.handle(FlowEvent::Disconnected { now: 2, reason: "bye".into() });
        assert!(matches!(f.state, FlowState::Failed { error: FlowError { class: ErrorClass::Closed, .. }, .. }));
    }

    #[test]
    fn backoff_caps() {
        let p = ReconnectPolicy::default();
        assert_eq!((1..=7).map(|a| p.delay_ms(a)).collect::<Vec<_>>(), vec![1000, 2000, 4000, 8000, 16000, 30000, 30000]);
        assert_eq!(p.delay_ms(200), 30000);
    }

    #[test]
    fn stray_events_are_ignored() {
        let mut f = flow();
        assert!(f.handle(FlowEvent::Connected { now: 1 }).is_empty());
        assert_eq!(f.state, FlowState::Idle);
        assert!(f.handle(FlowEvent::HostKeyDecision { accept: true, save: true }).is_empty());
        f.handle(FlowEvent::Start { now: 0 });
        assert!(f.handle(FlowEvent::Start { now: 0 }).is_empty(), "no double attempt");
    }

    #[test]
    fn jump_chain_steps_track_hops() {
        let mut f = flow();
        f.handle(FlowEvent::Start { now: 0 });
        f.handle(FlowEvent::Step(ConnectStep::Transport { host: "bastion".into(), port: 22 }));
        f.handle(FlowEvent::Step(ConnectStep::Authenticating { host: "bastion".into(), methods: vec!["agent".into()] }));
        f.handle(FlowEvent::Step(ConnectStep::Transport { host: "db".into(), port: 22 }));
        let FlowState::Connecting { stage, detail, .. } = &f.state else { panic!() };
        assert_eq!((*stage, detail.as_str()), (Stage::Transport, "db:22"));
        assert_eq!(f.hop.as_deref(), Some("db"));
    }

    fn io(kind: std::io::ErrorKind) -> SshError {
        SshError::Connect { addr: "h:22".into(), source: std::io::Error::new(kind, "boom") }
    }

    #[test]
    fn classifies_ssh_errors() {
        assert_eq!(classify(&io(std::io::ErrorKind::ConnectionRefused)).title, "Connection refused");
        assert_eq!(classify(&io(std::io::ErrorKind::TimedOut)).class, ErrorClass::Network);
        assert_eq!(classify(&SshError::Timeout("h".into())).class, ErrorClass::Timeout);
        assert_eq!(classify(&SshError::AuthFailed { tried: vec!["agent".into(), "password".into()] }).detail, "tried agent, password");
        let c = classify(&SshError::HostKeyChanged { host: "h".into(), line: 4, fingerprint: "SHA256:x".into() });
        assert_eq!(c.class, ErrorClass::HostKeyChanged);
        assert!(c.hint.unwrap().contains("intercept"));
        let j = classify(&SshError::Jump { via: "j@b:22".into(), source: Box::new(SshError::AuthFailed { tried: vec![] }) });
        assert_eq!((j.class, j.via.as_deref()), (ErrorClass::Auth, Some("j@b:22")));
        assert!(j.title.ends_with("(via j@b:22)"));
        assert!(classify(&io(std::io::ErrorKind::ConnectionRefused)).transient());
        assert!(!classify(&SshError::AuthFailed { tried: vec![] }).transient());
    }

    #[test]
    fn fingerprint_presentation() {
        let k = HostKeyView { host: "h".into(), port: 22, algorithm: "ssh-ed25519".into(), fingerprint: "SHA256:abcdEFGHijkl".into(), changed_line: None };
        assert_eq!(k.grouped(), vec!["abcd", "EFGH", "ijkl"]);
        let g = k.glyph();
        for row in g {
            for x in 0..4 {
                assert_eq!(row[x], row[7 - x], "mirror symmetric");
            }
        }
        assert_eq!(g, k.glyph(), "deterministic");
        let other = HostKeyView { fingerprint: "SHA256:abcdEFGHijkm".into(), ..k.clone() };
        assert_ne!(g, other.glyph(), "one char changes the glyph");
    }
}
