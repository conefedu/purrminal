//! Password and keyboard-interactive auth against an in-process russh
//! server (OpenSSH can only verify passwords when running as root; see
//! `tools/ssh-password-check.sh` for that variant).
use russh::server::{self, Auth, Msg, Response, Session};
use russh::{Channel, ChannelId};
use std::borrow::Cow;
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;
use purrminal_ssh::*;

const USER: &str = "alice";
const PASS: &str = "s3cret-for-tests";

#[derive(Clone)]
struct Srv {
    /// keyboard-interactive only (password method refused).
    ki_only: bool,
}

impl server::Handler for Srv {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        Ok(if !self.ki_only && user == USER && password == PASS {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _sub: &str,
        response: Option<Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        if !self.ki_only {
            return Ok(Auth::reject());
        }
        Ok(match response {
            None => Auth::Partial {
                name: Cow::Borrowed("login"),
                instructions: Cow::Borrowed(""),
                prompts: Cow::Owned(vec![(Cow::Borrowed("Password: "), false)]),
            },
            Some(mut r) => {
                let ok = user == USER && r.next().as_deref() == Some(PASS.as_bytes());
                if ok {
                    Auth::Accept
                } else {
                    Auth::reject()
                }
            }
        })
    }

    async fn channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _c: u32,
        _r: u32,
        _pw: u32,
        _ph: u32,
        _m: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        session.data(channel, format!("welcome {USER}\r\n").into_bytes())?;
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if data.contains(&b'q') {
            session.exit_status_request(channel, 7)?;
            session.close(channel)?;
        } else {
            session.data(channel, [b"echo:".as_slice(), data].concat())?;
        }
        Ok(())
    }
}

fn start(ki_only: bool) -> u16 {
    let dir = tempfile::tempdir().unwrap();
    let key_path = dir.path().join("host");
    let st = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&key_path)
        .status()
        .unwrap();
    assert!(st.success());
    let key = russh::keys::load_secret_key(&key_path, None).unwrap();
    let config = Arc::new(server::Config {
        keys: vec![key],
        auth_rejection_time: Duration::from_millis(10),
        auth_rejection_time_initial: Some(Duration::ZERO),
        ..Default::default()
    });
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    runtime().spawn(async move {
        let _dir = dir;
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        loop {
            let (sock, _) = listener.accept().await.unwrap();
            let cfg = config.clone();
            tokio::spawn(async move {
                if let Ok(s) = server::run_stream(cfg, sock, Srv { ki_only }).await {
                    let _ = s.await;
                }
            });
        }
    });
    port
}

fn cfg(port: u16, auth: Vec<AuthMethod>) -> SshConfig {
    let mut c = SshConfig::new("127.0.0.1", port, USER);
    c.host_key_policy = HostKeyPolicy::AcceptAny;
    c.auth = auth;
    c
}

fn run_session(c: SshConfig) {
    let mut sess = connect_blocking(c).expect("connect");
    let mut r = sess.take_reader().unwrap();
    let mut w = sess.writer();
    let ctl = sess.control();
    let mut buf = [0u8; 256];
    let n = r.read(&mut buf).unwrap();
    assert_eq!(&buf[..n], b"welcome alice\r\n");
    w.write_all(b"hi").unwrap();
    let n = r.read(&mut buf).unwrap();
    assert_eq!(&buf[..n], b"echo:hi");
    w.write_all(b"q").unwrap();
    assert!(ctl.wait_closed(Duration::from_secs(10)));
    assert_eq!(ctl.exit_status(), Some(7));
    assert_eq!(r.read(&mut buf).unwrap(), 0, "EOF after close");
}

#[test]
fn password_auth() {
    let port = start(false);
    run_session(cfg(port, vec![AuthMethod::Password(PASS.into())]));
    match connect_blocking(cfg(port, vec![AuthMethod::Password("wrong".into())])) {
        Err(SshError::AuthFailed { tried }) => assert_eq!(tried, vec!["password".to_string()]),
        Err(e) => panic!("{e}"),
        Ok(_) => panic!("wrong password accepted"),
    }
}

#[test]
fn keyboard_interactive_auth() {
    let port = start(true);
    // The password method is refused, keyboard-interactive succeeds.
    run_session(cfg(
        port,
        vec![
            AuthMethod::Password(PASS.into()),
            AuthMethod::KeyboardInteractive(PASS.into()),
        ],
    ));
    assert!(connect_blocking(cfg(
        port,
        vec![AuthMethod::KeyboardInteractive("bad".into())]
    ))
    .is_err());
}

#[test]
fn profile_conversion_builds_auth_chain() {
    let opts = purrminal_config::SshOptions {
        host: "example.com".into(),
        port: 2200,
        user: "me".into(),
        private_keys: vec!["~/.ssh/work".into()],
        agent_forward: true,
        keepalive_interval: 0,
        ..Default::default()
    };
    let global = purrminal_config::SshGlobal {
        known_hosts_file: Some("/tmp/kh".into()),
        ..Default::default()
    };
    let c = SshConfig::from_profile(&opts, &global, Some("pw".into())).unwrap();
    let labels: Vec<String> = c.auth.iter().map(AuthMethod::label).collect();
    assert_eq!(labels[0], "agent");
    assert!(labels[1].ends_with(".ssh/work"), "{labels:?}");
    assert_eq!(&labels[2..], ["password", "keyboard-interactive"]);
    assert!(c.agent_forward && c.keepalive_interval.is_zero());
    assert!(
        matches!(&c.host_key_policy, HostKeyPolicy::KnownHosts { path, unknown: UnknownHostAction::Reject } if path.to_str() == Some("/tmp/kh"))
    );

    let pw_only = purrminal_config::SshOptions {
        auth: Some(purrminal_config::SshAuth::Password),
        ..opts
    };
    assert_eq!(
        SshConfig::from_profile(&pw_only, &global, None).unwrap().auth.len(),
        0,
        "no secret → nothing to try"
    );
}
