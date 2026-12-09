//! Integration tests against a real, throwaway OpenSSH server.
mod common;

use common::*;
use std::io::{Read, Write};
use std::time::Duration;
use purrminal_ssh::*;

macro_rules! require_sshd {
    () => {
        if !available() {
            eprintln!("skipping: {SSHD} or ssh-keygen not installed");
            return;
        }
    };
}

fn base(s: &TestSshd) -> SshConfig {
    let mut c = SshConfig::new("127.0.0.1", s.port, s.user.clone());
    c.host_key_policy = HostKeyPolicy::KnownHosts {
        path: s.path("known_hosts"),
        unknown: UnknownHostAction::AcceptNew,
    };
    c.auth = vec![AuthMethod::key_file(&s.user_key, None)];
    c.agent_socket = Some(s.path("no-agent.sock"));
    c.connect_timeout = Duration::from_secs(20);
    c
}

#[test]
fn key_auth_interactive_shell_resize_and_exit_status() {
    require_sshd!();
    let s = TestSshd::start();
    let mut cfg = base(&s);
    cfg.cols = 100;
    cfg.rows = 30;
    let mut sess = connect_blocking(cfg).expect("connect");
    assert_eq!(
        sess.banner.as_deref().map(str::trim),
        Some("purrminal-ssh test server")
    );
    let (alg, fp) = sess.server_key.clone().unwrap();
    assert_eq!(alg, "ssh-ed25519");
    assert!(fp.starts_with("SHA256:"));

    let mut r = sess.take_reader().unwrap();
    let mut w = sess.writer();
    let ctl = sess.control();
    w.write_all(b"export PS1='$ '; echo \"ans=$((6*7))\"\n")
        .unwrap();
    read_until(&mut r, "ans=42", 20);
    w.write_all(b"stty size; tty\n").unwrap();
    read_until(&mut r, "30 100", 20);
    ctl.resize(132, 43);
    std::thread::sleep(Duration::from_millis(300));
    w.write_all(b"stty size\n").unwrap();
    read_until(&mut r, "43 132", 20);
    w.write_all(b"exit 3\n").unwrap();
    assert!(
        ctl.wait_closed(Duration::from_secs(20)),
        "session did not end"
    );
    assert_eq!(ctl.exit_status(), Some(3));
    // Reader drains then reports EOF.
    let mut rest = Vec::new();
    r.read_to_end(&mut rest).unwrap();
}

#[test]
fn exec_without_pty_and_std_read_interface() {
    require_sshd!();
    let s = TestSshd::start();
    let mut cfg = base(&s);
    cfg.pty = false;
    cfg.command = Some("printf 'hello\\n'; echo err >&2; cat".into());
    let sess = connect_blocking(cfg).unwrap();
    let (mut r, mut w, ctl) = sess.into_parts();
    w.write_all(b"from-stdin\n").unwrap();
    ctl.send_eof();
    let mut out = String::new();
    r.read_to_string(&mut out).unwrap();
    assert!(
        out.contains("hello") && out.contains("err") && out.contains("from-stdin"),
        "{out:?}"
    );
    assert!(ctl.wait_closed(Duration::from_secs(10)));
    assert_eq!(ctl.exit_status(), Some(0));
}

#[test]
fn known_hosts_strict_tofu_and_changed_key() {
    require_sshd!();
    let s = TestSshd::start();
    let kh = s.path("kh_strict");

    // Strict + empty file: refused, with the fingerprint in the error.
    let mut cfg = base(&s);
    cfg.host_key_policy = HostKeyPolicy::KnownHosts {
        path: kh.clone(),
        unknown: UnknownHostAction::Reject,
    };
    match connect_blocking(cfg.clone()) {
        Err(SshError::UnknownHostKey { fingerprint, .. }) => {
            assert!(fingerprint.starts_with("SHA256:"))
        }
        Err(e) => panic!("unexpected error {e}"),
        Ok(_) => panic!("unknown host accepted"),
    }
    assert!(!kh.exists());

    // TOFU learns it in OpenSSH format...
    let mut tofu = cfg.clone();
    tofu.host_key_policy = HostKeyPolicy::KnownHosts {
        path: kh.clone(),
        unknown: UnknownHostAction::AcceptNew,
    };
    tofu.command = Some("true".into());
    connect_blocking(tofu)
        .unwrap()
        .control()
        .wait_closed(Duration::from_secs(10));
    let learned = std::fs::read_to_string(&kh).unwrap();
    let learned = learned.trim_start();
    assert!(
        learned.starts_with(&format!("[127.0.0.1]:{} ssh-ed25519 ", s.port)),
        "{learned}"
    );
    assert_eq!(
        learned.split_whitespace().nth(1),
        s.known_hosts_line().split_whitespace().nth(1)
    );

    // ...after which strict mode accepts.
    cfg.command = Some("true".into());
    connect_blocking(cfg.clone()).expect("now known");

    // A different ed25519 key for the same host must be refused, even with TOFU.
    let other = s.path("other_host");
    std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&other)
        .status()
        .unwrap();
    let other_pub = std::fs::read_to_string(other.with_extension("pub")).unwrap();
    let mut parts = other_pub.split_whitespace();
    std::fs::write(
        &kh,
        format!(
            "[127.0.0.1]:{} {} {}\n",
            s.port,
            parts.next().unwrap(),
            parts.next().unwrap()
        ),
    )
    .unwrap();
    let mut tofu = cfg.clone();
    tofu.host_key_policy = HostKeyPolicy::KnownHosts {
        path: kh.clone(),
        unknown: UnknownHostAction::AcceptNew,
    };
    match connect_blocking(tofu) {
        Err(SshError::HostKeyChanged { line, .. }) => assert_eq!(line, 1),
        Err(e) => panic!("unexpected error {e}"),
        Ok(_) => panic!("changed host key accepted"),
    }
}

#[test]
fn prompt_callback_decides() {
    require_sshd!();
    let s = TestSshd::start();
    let kh = s.path("kh_prompt");
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mk = |decision: HostKeyDecision| {
        let seen = seen.clone();
        let mut c = base(&s);
        c.command = Some("true".into());
        c.host_key_policy = HostKeyPolicy::KnownHosts {
            path: kh.clone(),
            unknown: UnknownHostAction::Prompt(std::sync::Arc::new(move |info: &HostKeyInfo| {
                seen.lock().unwrap().push((
                    info.status,
                    info.fingerprint.clone(),
                    info.algorithm.clone(),
                ));
                decision
            })),
        };
        c
    };
    assert!(matches!(
        connect_blocking(mk(HostKeyDecision::Reject)),
        Err(SshError::HostKeyRejected { .. })
    ));
    connect_blocking(mk(HostKeyDecision::AcceptOnce)).unwrap();
    assert!(!kh.exists(), "accept-once must not write known_hosts");
    connect_blocking(mk(HostKeyDecision::AcceptAndSave)).unwrap();
    assert!(kh.exists());
    connect_blocking(mk(HostKeyDecision::Reject)).expect("known now, no prompt");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert!(seen
        .iter()
        .all(|(st, _, alg)| *st == HostKeyStatus::Unknown && alg == "ssh-ed25519"));
}

#[test]
fn auth_failures_fallbacks_and_encrypted_keys() {
    require_sshd!();
    let s = TestSshd::start();
    // Wrong key → AuthFailed listing what was tried.
    let wrong = s.path("stranger");
    std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&wrong)
        .status()
        .unwrap();
    let mut cfg = base(&s);
    cfg.auth = vec![
        AuthMethod::key_file(&wrong, None),
        AuthMethod::Password("nope".into()),
    ];
    match connect_blocking(cfg.clone()) {
        Err(SshError::AuthFailed { tried }) => assert_eq!(tried.len(), 2, "{tried:?}"),
        Err(e) => panic!("unexpected {e}"),
        Ok(_) => panic!("authenticated with wrong key"),
    }
    // Falls through a failing method to a working one.
    cfg.auth = vec![
        AuthMethod::Password("nope".into()),
        AuthMethod::key_file(&wrong, None),
        AuthMethod::key_file(&s.user_key, None),
    ];
    cfg.command = Some("true".into());
    connect_blocking(cfg.clone()).expect("fallback to good key");

    // Encrypted RSA key: wrong passphrase is a key error, right one works (rsa-sha2 negotiated).
    cfg.auth = vec![AuthMethod::key_file(&s.enc_key, Some("wrong".into()))];
    assert!(matches!(
        connect_blocking(cfg.clone()),
        Err(SshError::Key { .. })
    ));
    cfg.auth = vec![AuthMethod::key_file(&s.enc_key, Some(s.enc_pass.clone()))];
    connect_blocking(cfg).expect("encrypted rsa key");
}

#[test]
fn agent_auth_and_agent_forwarding() {
    require_sshd!();
    let s = TestSshd::start();
    let agent = TestAgent::start(s.dir.path(), &s.user_key);
    let mut cfg = base(&s);
    cfg.auth = vec![AuthMethod::Agent];
    cfg.agent_socket = Some(agent.socket.clone());
    cfg.agent_forward = true;
    cfg.pty = false;
    // On the server, the forwarded agent must list our test key.
    cfg.command = Some("echo sock=${SSH_AUTH_SOCK:+set}; ssh-add -l".into());
    let sess = connect_blocking(cfg.clone()).expect("agent auth");
    let (mut r, _w, ctl) = sess.into_parts();
    let mut out = String::new();
    r.read_to_string(&mut out).unwrap();
    ctl.wait_closed(Duration::from_secs(10));
    assert!(out.contains("sock=set"), "{out}");
    assert!(
        out.contains("purrminal-ssh-test") && out.contains("ED25519"),
        "{out}"
    );
    assert_eq!(ctl.exit_status(), Some(0));

    // Without forwarding the remote side has no agent.
    cfg.agent_forward = false;
    let (mut r, _w, ctl) = connect_blocking(cfg).unwrap().into_parts();
    let mut out = String::new();
    r.read_to_string(&mut out).unwrap();
    ctl.wait_closed(Duration::from_secs(10));
    assert!(
        out.contains("sock=\n") || out.contains("sock=\r\n"),
        "{out}"
    );
}

#[test]
fn close_from_client_side() {
    require_sshd!();
    let s = TestSshd::start();
    let mut sess = connect_blocking(base(&s)).unwrap();
    let mut r = sess.take_reader().unwrap();
    let ctl = sess.control();
    sess.writer().write_all(b"echo ready\n").unwrap();
    read_until(&mut r, "ready", 20);
    ctl.close();
    assert!(ctl.wait_closed(Duration::from_secs(10)));
    let mut w = sess.writer();
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        w.write_all(b"x").is_err(),
        "writes after close fail with BrokenPipe"
    );
}

#[test]
fn connection_refused_and_async_api() {
    fn assert_refused(result: Result<SshSession, SshError>) {
        match result {
            Err(SshError::Connect { source, .. }) => assert_eq!(
                source.kind(),
                std::io::ErrorKind::ConnectionRefused,
                "raw OS error: {:?}",
                source.raw_os_error()
            ),
            _ => panic!("expected a TCP connection refusal"),
        }
    }
    let endpoint = reserved_refused_port();
    let mut cfg = SshConfig::new("127.0.0.1", endpoint.port(), "nobody");
    endpoint.assert_refused_within(cfg.connect_timeout);
    cfg.host_key_policy = HostKeyPolicy::AcceptAny;
    assert_refused(connect_blocking(cfg.clone()));
    // The async entry point works from a foreign runtime too.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    assert_refused(rt.block_on(connect(cfg)));
}

/// What the status bar reads: negotiated algorithms, SSH ping RTT and
/// shell-channel byte counters.
#[test]
fn negotiated_algorithms_ping_and_traffic_counters() {
    require_sshd!();
    let s = TestSshd::start();
    let mut sess = connect_blocking(base(&s)).expect("connect");
    let ctl = sess.control();
    let n = ctl.negotiated().expect("kex_done recorded the algorithms");
    assert!(!n.kex.is_empty() && !n.cipher.is_empty(), "{n:?}");
    assert_eq!(n.host_key, "ssh-ed25519");
    let mut r = sess.take_reader().unwrap();
    let mut w = sess.writer();
    let (rx0, tx0) = ctl.traffic();
    w.write_all(b"echo traffic-$((40+2))\n").unwrap();
    read_until(&mut r, "traffic-42", 20);
    let (rx1, tx1) = ctl.traffic();
    assert!(tx1 >= tx0 + 23, "sent {tx0} -> {tx1}");
    assert!(rx1 > rx0, "received {rx0} -> {rx1}");
    for _ in 0..3 {
        let c = ctl.clone();
        let rtt = block_on(async move { c.ping_async().await }).expect("ping");
        assert!(rtt < Duration::from_secs(5), "{rtt:?}");
    }
    ctl.close();
}

/// The manager's agent chip: identities listed from a throwaway ssh-agent.
#[test]
fn agent_keys_are_listed() {
    require_sshd!();
    let s = TestSshd::start();
    let agent = TestAgent::start(s.dir.path(), &s.user_key);
    let keys = agent_keys_blocking(Some(&agent.socket)).expect("list agent keys");
    assert_eq!(keys.len(), 1, "{keys:?}");
    assert_eq!(keys[0].algorithm, "ssh-ed25519");
    assert!(keys[0].fingerprint.starts_with("SHA256:"), "{:?}", keys[0]);
    assert!(keys[0].comment.contains("purrminal-ssh-test"), "{:?}", keys[0]);
    assert!(!keys[0].certificate);
    assert!(agent_keys_blocking(Some(&s.path("missing.sock"))).is_err());
}
