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
    early_output: bool,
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
        if self.early_output {
            session.data(channel, "tty ready\r\n")?;
        }
        session.channel_success(channel)?;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        command: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.data(channel, "stdout\r\n")?;
        session.extended_data(channel, 1, "stderr\r\n")?;
        match command {
            b"status" => session.exit_status_request(channel, 7)?,
            b"signal" => session.exit_signal_request(channel, russh::Sig::TERM, false, "", "")?,
            _ => {
                session.channel_failure(channel)?;
                session.close(channel)?;
                return Ok(());
            }
        }
        session.channel_success(channel)?;
        session.data(channel, "after reply\r\n")?;
        session.close(channel)?;
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.early_output {
            session.data(channel, "prompt> ")?;
        }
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
    start_with_output(ki_only, false)
}

fn start_with_output(ki_only: bool, early_output: bool) -> u16 {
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
                if let Ok(s) = server::run_stream(cfg, sock, Srv { ki_only, early_output }).await {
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

#[test]
fn early_channel_output_and_exit_notice_survive_requested_exec_startup() {
    let port = start_with_output(false, true);
    for (command, expected_status, expected_signal) in [
        ("status", Some(7), None),
        ("signal", None, Some("TERM")),
    ] {
        let mut c = cfg(port, vec![AuthMethod::Password(PASS.into())]);
        c.command = Some(command.into());
        let mut session = connect_blocking(c).expect("short command accepted");
        let control = session.control();
        assert!(control.wait_closed(Duration::from_secs(5)));
        let mut reader = session.take_reader().unwrap();
        // Non-blocking and blocking reads share the same cursor. Small reads
        // must neither repeat nor skip the prefix buffered before acceptance.
        let mut head = [0; 3];
        reader.read_exact(&mut head).unwrap();
        let mut output = head.to_vec();
        if let Some(rest) = reader.try_recv() {
            output.extend(rest);
        }
        reader.read_to_end(&mut output).unwrap();
        assert_eq!(output, b"tty ready\r\nstdout\r\nstderr\r\nafter reply\r\n");
        assert_eq!(control.exit_status(), expected_status);
        assert_eq!(control.exit_signal().as_deref(), expected_signal);
        assert_eq!(control.traffic(), (output.len() as u64, 0));
    }
}

#[test]
fn early_interactive_prompt_is_readable_as_soon_as_the_session_is_ready() {
    let port = start_with_output(false, true);
    let mut session = connect_blocking(cfg(port, vec![AuthMethod::Password(PASS.into())])).unwrap();
    let mut reader = session.take_reader().unwrap();
    assert_eq!(reader.try_recv().as_deref(), Some(b"tty ready\r\nprompt> ".as_slice()));
    session.writer().write_all(b"q").unwrap();
    assert!(session.control().wait_closed(Duration::from_secs(5)));
    let mut rest = Vec::new();
    reader.read_to_end(&mut rest).unwrap();
    assert_eq!(rest, b"welcome alice\r\n");
    assert_eq!(session.control().exit_status(), Some(7));
}

#[test]
fn early_output_does_not_turn_refused_exec_into_a_ready_session() {
    let port = start_with_output(false, true);
    let mut c = cfg(port, vec![AuthMethod::Password(PASS.into())]);
    c.command = Some("unavailable".into());
    // A configured forward is already listening by the time shell setup
    // begins. Refusal must release the port even though there is no public
    // session to close.
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    let addr = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    c.forwards.push(PortForward::local("127.0.0.1", addr.port(), "127.0.0.1", 1));
    let was_listening = Arc::new(AtomicBool::new(false));
    let observed = was_listening.clone();
    c.set_progress(Arc::new(move |step| {
        if step == ConnectStep::OpeningShell {
            observed.store(
                matches!(TcpListener::bind(addr), Err(e) if e.kind() == std::io::ErrorKind::AddrInUse),
                Ordering::SeqCst,
            );
        }
    }));
    assert!(matches!(connect_blocking(c), Err(SshError::Refused("exec"))));
    assert!(was_listening.load(Ordering::SeqCst));
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        match TcpListener::bind(addr) {
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => panic!("listener still bound after refused startup: {e}"),
        }
    }
}
