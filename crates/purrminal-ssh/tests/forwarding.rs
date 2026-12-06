//! Jump hosts, proxies and port forwarding against the throwaway OpenSSH
//! server (AllowTcpForwarding yes). Everything listens on 127.0.0.1 only.
mod common;

use common::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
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
    c.connect_timeout = Duration::from_secs(30);
    c.pty = false;
    c
}

/// Runs `cmd` remotely and returns all of its output.
fn run(mut cfg: SshConfig, cmd: &str) -> String {
    cfg.command = Some(cmd.into());
    let sess = connect_blocking(cfg).expect("connect");
    let (mut r, _w, ctl) = sess.into_parts();
    let mut out = String::new();
    r.read_to_string(&mut out).unwrap();
    assert!(ctl.wait_closed(Duration::from_secs(20)));
    out
}

/// TCP echo server replying `echo:<line>` per line.
fn echo_server() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            std::thread::spawn(move || {
                let mut w = s.try_clone().unwrap();
                for line in BufReader::new(s).lines() {
                    let Ok(line) = line else { break };
                    if w.write_all(format!("echo:{line}\n").as_bytes()).is_err() {
                        break;
                    }
                }
            });
        }
    });
    port
}

fn roundtrip(port: u16, msg: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    s.write_all(format!("{msg}\n").as_bytes()).unwrap();
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).unwrap();
    line.trim_end().to_string()
}

fn pipe(a: TcpStream, b: TcpStream) {
    let (a2, b2) = (a.try_clone().unwrap(), b.try_clone().unwrap());
    let t = std::thread::spawn(move || {
        let (mut a, mut b) = (a, b);
        let _ = std::io::copy(&mut a, &mut b);
        let _ = b.shutdown(Shutdown::Write);
    });
    let (mut a2, mut b2) = (a2, b2);
    let _ = std::io::copy(&mut b2, &mut a2);
    let _ = a2.shutdown(Shutdown::Write);
    let _ = t.join();
}

/// Minimal SOCKS5 proxy (no auth, CONNECT, IPv4 or domain). Counts uses.
fn socks5_proxy(uses: Arc<AtomicUsize>) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut c in l.incoming().flatten() {
            let uses = uses.clone();
            std::thread::spawn(move || {
                let mut b = [0u8; 2];
                c.read_exact(&mut b).unwrap();
                let mut m = vec![0u8; b[1] as usize];
                c.read_exact(&mut m).unwrap();
                c.write_all(&[5, 0]).unwrap();
                let mut h = [0u8; 4];
                c.read_exact(&mut h).unwrap();
                let host = match h[3] {
                    1 => {
                        let mut a = [0u8; 4];
                        c.read_exact(&mut a).unwrap();
                        std::net::Ipv4Addr::from(a).to_string()
                    }
                    3 => {
                        let mut n = [0u8; 1];
                        c.read_exact(&mut n).unwrap();
                        let mut d = vec![0u8; n[0] as usize];
                        c.read_exact(&mut d).unwrap();
                        String::from_utf8(d).unwrap()
                    }
                    t => panic!("addr type {t}"),
                };
                let mut p = [0u8; 2];
                c.read_exact(&mut p).unwrap();
                let up = TcpStream::connect((host.as_str(), u16::from_be_bytes(p))).unwrap();
                c.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
                uses.fetch_add(1, Ordering::SeqCst);
                pipe(c, up);
            });
        }
    });
    port
}

/// Minimal HTTP CONNECT proxy. Counts uses.
fn http_proxy(uses: Arc<AtomicUsize>) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            let uses = uses.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let mut req = String::new();
                r.read_line(&mut req).unwrap();
                loop {
                    let mut l = String::new();
                    r.read_line(&mut l).unwrap();
                    if l == "\r\n" {
                        break;
                    }
                }
                let target = req.split_whitespace().nth(1).unwrap().to_string();
                assert!(req.starts_with("CONNECT "), "{req}");
                let up = TcpStream::connect(target).unwrap();
                let mut c = c;
                c.write_all(b"HTTP/1.1 200 Connection established\r\nX-Test: 1\r\n\r\n")
                    .unwrap();
                uses.fetch_add(1, Ordering::SeqCst);
                pipe(c, up);
            });
        }
    });
    port
}

#[test]
fn local_forward_from_config_and_live_add_remove() {
    require_sshd!();
    let s = TestSshd::start();
    let echo = echo_server();
    let mut cfg = base(&s);
    cfg.command = Some("sleep 120".into());
    cfg.forwards = vec![PortForward::local("127.0.0.1", 0, "127.0.0.1", echo)];
    let sess = connect_blocking(cfg).unwrap();
    assert!(sess.forward_errors.is_empty(), "{:?}", sess.forward_errors);
    let port = sess.forwards[0].bound_port;
    assert_ne!(port, 0);
    assert_eq!(roundtrip(port, "one"), "echo:one");
    assert_eq!(
        roundtrip(port, "two"),
        "echo:two",
        "listener serves repeated connections"
    );

    let ctl = sess.control();
    let added = ctl
        .add_forward(PortForward::local("127.0.0.1", 0, "localhost", echo))
        .unwrap();
    assert_eq!(roundtrip(added.bound_port, "live"), "echo:live");
    assert_eq!(ctl.forwards().len(), 2);
    assert!(ctl.remove_forward(added.id));
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        TcpStream::connect(("127.0.0.1", added.bound_port)).is_err(),
        "listener closed"
    );

    ctl.close();
    assert!(ctl.wait_closed(Duration::from_secs(20)));
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        TcpStream::connect(("127.0.0.1", port)).is_err(),
        "forwards end with the session"
    );
}

#[test]
fn remote_forward() {
    require_sshd!();
    let s = TestSshd::start();
    let echo = echo_server();
    let mut cfg = base(&s);
    cfg.command = Some("sleep 120".into());
    cfg.forwards = vec![PortForward::remote("127.0.0.1", 0, "127.0.0.1", echo)];
    let sess = connect_blocking(cfg).unwrap();
    assert!(sess.forward_errors.is_empty(), "{:?}", sess.forward_errors);
    // sshd runs on this machine, so its listening port is reachable here.
    let port = sess.forwards[0].bound_port;
    assert_ne!(port, 0);
    assert_eq!(roundtrip(port, "via-server"), "echo:via-server");

    let ctl = sess.control();
    let id = sess.forwards[0].id;
    assert!(ctl.remove_forward(id));
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        TcpStream::connect(("127.0.0.1", port)).is_err(),
        "cancel-tcpip-forward honoured"
    );
    ctl.close();
}

#[test]
fn dynamic_forward_socks5_and_socks4a() {
    require_sshd!();
    let s = TestSshd::start();
    let echo = echo_server();
    let mut cfg = base(&s);
    cfg.command = Some("sleep 120".into());
    cfg.forwards = vec![PortForward::dynamic("127.0.0.1", 0)];
    let sess = connect_blocking(cfg).unwrap();
    let port = sess.forwards[0].bound_port;

    // SOCKS5 with a domain name.
    let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    c.write_all(&[5, 1, 0]).unwrap();
    let mut b = [0u8; 2];
    c.read_exact(&mut b).unwrap();
    assert_eq!(b, [5, 0]);
    let mut req = vec![5, 1, 0, 3, 9];
    req.extend(b"localhost");
    req.extend(echo.to_be_bytes());
    c.write_all(&req).unwrap();
    let mut rep = [0u8; 10];
    c.read_exact(&mut rep).unwrap();
    assert_eq!(rep[1], 0, "SOCKS5 success");
    c.write_all(b"socks5\n").unwrap();
    let mut line = String::new();
    BufReader::new(&c).read_line(&mut line).unwrap();
    assert_eq!(line, "echo:socks5\n");

    // SOCKS4 with an IPv4 address.
    let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut req = vec![4, 1];
    req.extend(echo.to_be_bytes());
    req.extend([127, 0, 0, 1, 0]);
    c.write_all(&req).unwrap();
    let mut rep = [0u8; 8];
    c.read_exact(&mut rep).unwrap();
    assert_eq!(rep[1], 90, "SOCKS4 granted");
    c.write_all(b"socks4\n").unwrap();
    let mut line = String::new();
    BufReader::new(&c).read_line(&mut line).unwrap();
    assert_eq!(line, "echo:socks4\n");

    // A closed target port is reported as a failure, not a hang.
    let closed = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    c.write_all(&[5, 1, 0]).unwrap();
    c.read_exact(&mut b).unwrap();
    let mut req = vec![5, 1, 0, 1, 127, 0, 0, 1];
    req.extend(closed.to_be_bytes());
    c.write_all(&req).unwrap();
    let mut rep = [0u8; 10];
    c.read_exact(&mut rep).unwrap();
    assert_ne!(rep[1], 0);
    sess.control().close();
}

#[test]
fn jump_host_chain() {
    require_sshd!();
    let s = TestSshd::start();
    // One hop: the "inner" host is the same sshd, reached from the jump host.
    let mut cfg = base(&s);
    cfg.jump = Some(Box::new(base(&s)));
    assert_eq!(run(cfg, "echo jumped-$((40+2))").trim(), "jumped-42");

    // Two hops, and the inner host is named "localhost" (resolved by the hop).
    let mut inner = base(&s);
    inner.host = "localhost".into();
    inner.host_key_policy = HostKeyPolicy::AcceptAny;
    let mut mid = base(&s);
    mid.jump = Some(Box::new(base(&s)));
    inner.jump = Some(Box::new(mid));
    assert_eq!(run(inner, "echo two-hops").trim(), "two-hops");
}

#[test]
fn jump_host_errors_are_attributed() {
    require_sshd!();
    let s = TestSshd::start();
    let mut cfg = base(&s);
    let mut bad_jump = base(&s);
    bad_jump.auth = vec![AuthMethod::key_file(&s.enc_key, Some("wrong".into()))];
    cfg.jump = Some(Box::new(bad_jump));
    let err = connect_blocking(cfg).err().expect("must fail");
    assert!(
        matches!(&err, SshError::Jump { source, .. } if matches!(**source, SshError::Key { .. } | SshError::AuthFailed { .. })),
        "{err}"
    );

    let closed = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut cfg = base(&s);
    cfg.port = closed;
    cfg.jump = Some(Box::new(base(&s)));
    let err = connect_blocking(cfg).err().expect("must fail");
    assert!(err.to_string().contains("cannot reach"), "{err}");
}

#[test]
fn socks5_http_and_command_proxies() {
    require_sshd!();
    let s = TestSshd::start();
    let socks_uses = Arc::new(AtomicUsize::new(0));
    let mut cfg = base(&s);
    cfg.host = "localhost".into(); // resolved by the proxy (domain request)
    cfg.host_key_policy = HostKeyPolicy::AcceptAny;
    cfg.transport = Transport::Socks5 {
        host: "127.0.0.1".into(),
        port: socks5_proxy(socks_uses.clone()),
    };
    assert_eq!(run(cfg, "echo via-socks").trim(), "via-socks");
    assert_eq!(socks_uses.load(Ordering::SeqCst), 1);

    let http_uses = Arc::new(AtomicUsize::new(0));
    let mut cfg = base(&s);
    cfg.transport = Transport::HttpConnect {
        host: "127.0.0.1".into(),
        port: http_proxy(http_uses.clone()),
    };
    assert_eq!(run(cfg, "echo via-http").trim(), "via-http");
    assert_eq!(http_uses.load(Ordering::SeqCst), 1);

    if std::process::Command::new("socat")
        .arg("-V")
        .output()
        .is_ok()
    {
        let mut cfg = base(&s);
        cfg.transport = Transport::Command("exec socat - TCP:%h:%p".into());
        assert_eq!(run(cfg, "echo via-command").trim(), "via-command");
    } else {
        eprintln!("socat missing; ProxyCommand case skipped");
    }
}

#[test]
fn everything_from_purrminal_config_profiles() {
    require_sshd!();
    let s = TestSshd::start();
    let echo = echo_server();
    let socks_uses = Arc::new(AtomicUsize::new(0));
    let socks = socks5_proxy(socks_uses.clone());
    use purrminal_config::*;
    let mut c = Config::default();
    c.ssh.verify_host_keys = false;
    let opts = |host: &str| SshOptions {
        host: host.into(),
        port: s.port,
        user: s.user.clone(),
        auth: Some(SshAuth::PublicKey),
        private_keys: vec![s.user_key.display().to_string()],
        ..Default::default()
    };
    let mut bastion = opts("127.0.0.1");
    bastion.socks_proxy_host = Some("127.0.0.1".into());
    bastion.socks_proxy_port = Some(socks);
    let mut inner = opts("localhost");
    inner.jump_host = Some("bastion".into());
    inner.forwarded_ports = vec![ForwardedPort {
        kind: PortForwardType::Local,
        host: "127.0.0.1".into(),
        port: 0,
        target_address: "127.0.0.1".into(),
        target_port: echo,
        description: "echo".into(),
    }];
    c.profiles.push(Profile::new(
        "bastion",
        "Bastion",
        ProfileKind::Ssh(bastion),
    ));
    c.profiles
        .push(Profile::new("inner", "Inner", ProfileKind::Ssh(inner)));

    let mut asked = vec![];
    let mut cfg = SshConfig::from_config(&c, "inner", |p| {
        asked.push(p.id.clone());
        None
    })
    .unwrap();
    assert_eq!(asked, ["bastion", "inner"]);
    assert!(cfg.jump.is_some());
    cfg.agent_socket = Some(s.path("no-agent.sock"));
    cfg.jump.as_mut().unwrap().agent_socket = Some(s.path("no-agent.sock"));
    cfg.pty = false;
    cfg.command = Some("sleep 120".into());
    let sess = connect_blocking(cfg).unwrap();
    assert_eq!(
        socks_uses.load(Ordering::SeqCst),
        1,
        "bastion reached through its SOCKS proxy"
    );
    assert_eq!(roundtrip(sess.forwards[0].bound_port, "cfg"), "echo:cfg");
    sess.control().close();

    // Cycles are rejected before connecting.
    if let ProfileKind::Ssh(o) = &mut c
        .profiles
        .iter_mut()
        .find(|p| p.id == "bastion")
        .unwrap()
        .kind
    {
        o.jump_host = Some("inner".into());
    }
    assert!(matches!(
        SshConfig::from_config(&c, "inner", |_| None),
        Err(SshError::Profile(_))
    ));
}
