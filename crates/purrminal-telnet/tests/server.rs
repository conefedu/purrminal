//! Against a tiny in-process telnet server that negotiates like a real one.
use std::io::{Read, Write};
use std::net::{TcpListener, ToSocketAddrs};
use std::sync::mpsc;
use std::time::Duration;
use purrminal_session::SessionControl;
use purrminal_telnet::*;

const IAC: u8 = 255;
const DO: u8 = 253;
const DONT: u8 = 254;
const WILL: u8 = 251;
const WONT: u8 = 252;
const SB: u8 = 250;
const SE: u8 = 240;

/// Server: negotiates, reports what it saw on `seen`, echoes `> line` back.
fn server(remote_echo: bool) -> (u16, mpsc::Receiver<Event>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (seen_tx, seen) = mpsc::channel();
    std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut hello = vec![IAC, DO, 31, IAC, DO, 24, IAC, WILL, 3, IAC, DO, 99];
        if remote_echo {
            hello.extend([IAC, WILL, 1]);
        }
        hello.extend([IAC, SB, 24, 1, IAC, SE]);
        hello.extend(b"login: ");
        hello.extend([0xC3, IAC, IAC]); // data containing byte 255
        s.write_all(&hello).unwrap();
        let mut p = Parser::default();
        let mut line = vec![];
        let mut buf = [0u8; 1024];
        loop {
            let n = match s.read(&mut buf) {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            for ev in p.feed(&buf[..n]) {
                if let Event::Data(d) = &ev {
                    for &b in d {
                        line.push(b);
                        if line.ends_with(b"\r\n") {
                            if line == b"quit\r\n" {
                                return; // drop the connection
                            }
                            let mut reply = b"> ".to_vec();
                            for &b in &line {
                                reply.push(b);
                                if b == IAC {
                                    reply.push(IAC);
                                }
                            }
                            s.write_all(&reply).unwrap();
                            line.clear();
                        }
                    }
                }
                let _ = seen_tx.send(ev);
            }
        }
    });
    (port, seen)
}

fn collect(seen: &mpsc::Receiver<Event>, want: usize) -> Vec<Event> {
    let mut v = vec![];
    while v.len() < want {
        match seen.recv_timeout(Duration::from_secs(10)) {
            Ok(Event::Data(_)) => {}
            Ok(e) => v.push(e),
            Err(_) => break,
        }
    }
    v
}

fn read_until(r: &mut purrminal_session::ChunkReader, needle: &[u8]) -> Vec<u8> {
    let mut acc = vec![];
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !acc.windows(needle.len()).any(|w| w == needle) {
        assert!(std::time::Instant::now() < deadline, "timeout; got {acc:?}");
        if let Some(c) = r.recv_timeout(Duration::from_millis(100)) {
            acc.extend(c);
        }
    }
    acc
}

#[test]
fn negotiation_naws_ttype_and_data() {
    let (port, seen) = server(true);
    let mut cfg = TelnetConfig::new("127.0.0.1", port);
    cfg.cols = 100;
    cfg.rows = 30;
    cfg.term = "xterm-test".into();
    let mut s = TelnetSession::connect(cfg).unwrap();
    let mut r = s.take_reader().unwrap();
    let ctl = s.control();

    // Data with an escaped 255 arrives unescaped, without protocol bytes.
    let got = read_until(&mut r, &[0xC3, 0xFF]);
    assert!(got.ends_with(b"login: \xC3\xFF"), "{got:?}");

    let ev = collect(&seen, 6);
    assert!(ev.contains(&Event::Will(31)), "{ev:?}");
    assert!(
        ev.contains(&Event::Subnegotiation(31, vec![0, 100, 0, 30])),
        "{ev:?}"
    );
    assert!(ev.contains(&Event::Will(24)), "{ev:?}");
    assert!(ev.contains(&Event::Do(3)), "accepts SGA: {ev:?}");
    assert!(ev.contains(&Event::Wont(99)), "refuses unknown: {ev:?}");
    assert!(ev.contains(&Event::Do(1)), "accepts server echo: {ev:?}");
    let ev2 = collect(&seen, 1);
    assert_eq!(
        ev2,
        vec![Event::Subnegotiation(
            24,
            [&[0u8][..], b"xterm-test"].concat()
        )]
    );
    assert!(ctl.remote_echo());

    ctl.resize(132, 43);
    assert_eq!(
        collect(&seen, 1),
        vec![Event::Subnegotiation(31, vec![0, 132, 0, 43])]
    );

    // Enter (\r) is sent as CRLF; no local echo because the server echoes.
    let mut w = s.writer();
    w.write_all(b"hello\r").unwrap();
    let got = read_until(&mut r, b"> hello\r\n");
    assert!(!got.starts_with(b"hello"), "{got:?}");

    // An IAC byte typed by the user is escaped on the wire.
    w.write_all(&[0xFF, b'\r']).unwrap();
    read_until(&mut r, b"> \xFF\r\n");

    w.write_all(b"quit\r").unwrap();
    assert!(ctl.wait_closed(Duration::from_secs(10)));
    let mut rest = vec![];
    r.read_to_end(&mut rest).unwrap();
    assert!(w.write_all(b"x").is_err());
}

#[test]
fn local_echo_until_server_echoes() {
    let (port, _seen) = server(false);
    let mut s = TelnetSession::connect(TelnetConfig::new("127.0.0.1", port)).unwrap();
    let mut r = s.take_reader().unwrap();
    read_until(&mut r, b"login: ");
    s.writer().write_all(b"abc\r").unwrap();
    let got = read_until(&mut r, b"> abc\r\n");
    assert!(
        got.windows(5).any(|w| w == b"abc\r\n"),
        "local echo first: {got:?}"
    );
    s.control().close();
    assert!(s.control().wait_closed(Duration::from_secs(10)));
}

#[test]
fn from_profile() {
    let o = purrminal_config::TelnetOptions {
        host: "h".into(),
        port: 2323,
        ..Default::default()
    };
    let c = TelnetConfig::from_profile(&o);
    assert_eq!((c.host.as_str(), c.port, c.local_echo), ("h", 2323, true));
    assert_eq!(c.output_newlines, purrminal_session::NewlineMode::CrLf);
    let _ = (DONT, WONT);
}

#[test]
fn localhost_connects_to_a_single_stack_server() {
    let addresses: Vec<_> = ("localhost", 0).to_socket_addrs().unwrap().collect();
    assert!(addresses.iter().all(|a| a.ip().is_loopback()));
    // Where localhost has both IPv4 and IPv6 records, listen on the later
    // address only. Still exercise the public entry point on single-stack hosts.
    let listener = addresses.iter().rev().find_map(|a| TcpListener::bind(a).ok()).unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut session = TelnetSession::connect(TelnetConfig::new("localhost", port)).unwrap();
    let (mut peer, _) = listener.accept().unwrap();
    peer.write_all(b"ready").unwrap();
    assert_eq!(read_until(&mut session.take_reader().unwrap(), b"ready"), b"ready");
    session.control().close();
}

#[test]
fn last_public_handle_closes_an_idle_session_without_peer_activity() {
    // Readers may outlive tabs. Conversely, taking a usable writer/control
    // from a session must keep the connection alive when its container drops.
    let wait = Duration::from_secs(3);
    for drop_writer_last in [true, false] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut cfg = TelnetConfig::new("127.0.0.1", listener.local_addr().unwrap().port());
        cfg.local_echo = false;
        let mut session = TelnetSession::connect(cfg).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(wait)).unwrap();
        let mut terminal = session.take_reader().unwrap();
        let ctl = session.control();
        let mut writer = session.writer();
        drop(session);
        if drop_writer_last {
            drop(ctl);
            writer.write_all(b"still open").unwrap();
            let mut message = [0; 10];
            peer.read_exact(&mut message).unwrap();
            assert_eq!(&message, b"still open");
            drop(writer);
        } else {
            drop(writer);
            peer.write_all(b"still open").unwrap();
            assert_eq!(read_until(&mut terminal, b"still open"), b"still open");
            drop(ctl);
        }
        assert_eq!(peer.read(&mut [0; 1]).unwrap(), 0, "socket remained open");
        // Keep the peer open; its own shutdown must not be needed for the
        // client reader to see EOF and release its channel sender.
        let (done, result) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            let _ = done.send(terminal.read(&mut [0; 1]));
        });
        assert_eq!(result.recv_timeout(wait).unwrap().unwrap(), 0);
        reader.join().unwrap();
    }
}
