//! Password / keyboard-interactive auth against a real root-run OpenSSH.
//! Ignored by default; `tools/ssh-password-check.sh` creates a throwaway
//! user + sshd on 127.0.0.1, runs this with `--ignored`, and cleans up.
use std::io::Read;
use std::time::Duration;
use purrminal_ssh::*;

fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| panic!("{k} not set; run tools/ssh-password-check.sh"))
}

fn run(method: AuthMethod) -> String {
    let mut c = SshConfig::new(
        "127.0.0.1",
        env("PURRMINAL_SSH_PW_PORT").parse().unwrap(),
        env("PURRMINAL_SSH_PW_USER"),
    );
    c.host_key_policy = HostKeyPolicy::KnownHosts {
        path: env("PURRMINAL_SSH_PW_KNOWN_HOSTS").into(),
        unknown: UnknownHostAction::Reject,
    };
    c.auth = vec![method];
    c.pty = true;
    c.command = Some("whoami; echo pty=$(tty)".into());
    let (mut r, _w, ctl) = connect_blocking(c).expect("connect").into_parts();
    let mut out = String::new();
    r.read_to_string(&mut out).unwrap();
    assert!(ctl.wait_closed(Duration::from_secs(10)));
    assert_eq!(ctl.exit_status(), Some(0));
    out
}

#[test]
#[ignore]
fn openssh_password_auth() {
    let out = run(AuthMethod::Password(env("PURRMINAL_SSH_PW_PASS")));
    assert!(out.contains(&env("PURRMINAL_SSH_PW_USER")), "{out}");
    assert!(out.contains("pty=/dev/pts/"), "{out}");
}

#[test]
#[ignore]
fn openssh_keyboard_interactive_auth() {
    let out = run(AuthMethod::KeyboardInteractive(env("PURRMINAL_SSH_PW_PASS")));
    assert!(out.contains(&env("PURRMINAL_SSH_PW_USER")), "{out}");
}

#[test]
#[ignore]
fn openssh_wrong_password_rejected() {
    let mut c = SshConfig::new(
        "127.0.0.1",
        env("PURRMINAL_SSH_PW_PORT").parse().unwrap(),
        env("PURRMINAL_SSH_PW_USER"),
    );
    c.host_key_policy = HostKeyPolicy::KnownHosts {
        path: env("PURRMINAL_SSH_PW_KNOWN_HOSTS").into(),
        unknown: UnknownHostAction::Reject,
    };
    c.auth = vec![AuthMethod::Password("definitely-wrong".into())];
    assert!(matches!(
        connect_blocking(c),
        Err(SshError::AuthFailed { .. })
    ));
}
