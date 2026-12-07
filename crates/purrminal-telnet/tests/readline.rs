//! Wire-level tests; the only peer is an ephemeral IPv4 loopback socket.
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::time::Duration;
use purrminal_config::{TelnetInputMode, TelnetOptions};
use purrminal_session::{ChunkReader, NewlineMode, SessionControl};
use purrminal_telnet::{TelnetConfig, TelnetSession};

fn connected(mode: TelnetInputMode, nl: NewlineMode) -> (TelnetSession, TcpStream) {
    let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let mut cfg = TelnetConfig::from_profile(&TelnetOptions {
        host: "127.0.0.1".into(),
        port: l.local_addr().unwrap().port(),
        input_mode: mode,
        ..Default::default()
    });
    cfg.output_newlines = nl;
    let client = TelnetSession::connect(cfg).unwrap();
    let sock = l.accept().unwrap().0;
    sock.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
    (client, sock)
}

fn expect(reader: &mut impl Read, expected: &[u8]) {
    let mut got = vec![0; expected.len()];
    reader.read_exact(&mut got).unwrap();
    assert_eq!(got, expected);
}

fn expect_terminal(reader: &mut ChunkReader, expected: &[u8]) {
    // Terminates even if a regression means the terminal receives no bytes.
    let mut got = vec![];
    while got.len() < expected.len() {
        got.extend(reader.recv_timeout(Duration::from_secs(4)).expect("terminal data"));
    }
    assert_eq!(got, expected);
}

const IAC: u8 = 255;
const WILL: u8 = 251;
const WONT: u8 = 252;
const DO: u8 = 253;
const DONT: u8 = 254;

#[test]
fn draft_never_precedes_real_protocol_reply_and_reply_never_enters_draft() {
    for (mode, eol) in [
        (NewlineMode::Keep, b"\n".as_slice()), (NewlineMode::Lf, b"\n"),
        (NewlineMode::Cr, b"\r"), (NewlineMode::CrLf, b"\r\n"),
    ] {
        let (mut session, mut server) = connected(TelnetInputMode::Readline, mode);
        let (mut a, mut b, ctl) = (session.writer(), session.writer(), session.control());
        let mut view = session.take_reader().unwrap();
        // WILL ECHO hides local text, but does not change send-on-Enter.
        server.write_all(&[IAC, WILL, 1]).unwrap();
        expect(&mut server, &[IAC, DO, 1]);
        a.write_all(b"AB").unwrap();
        b.write_all(b"\x7f").unwrap(); // cloned writers share the same draft
        ctl.write_readline_paste("我").unwrap().unwrap();
        assert_eq!(ctl.write_readline_paste("bad\nrest").unwrap().unwrap_err().kind(), io::ErrorKind::InvalidData);
        // Sentinel orders the peer data: these bytes must come first, with
        // only IAC quoting, even when an output newline translator is active.
        ctl.write_protocol_reply(b"\x1b[1;2R\r\n\xff\n").unwrap().unwrap();
        expect(&mut server, b"\x1b[1;2R\r\n\xff\xff\n");
        server.write_all(b"prompt").unwrap();
        expect_terminal(&mut view, b"prompt"); // no edit, paste, or protocol echo
        b.write_all(b"\r").unwrap();
        expect(&mut server, &["A我".as_bytes(), eol].concat());

        // When server echo ends, only new, printable local edits are rendered.
        server.write_all(&[IAC, WONT, 1]).unwrap();
        expect(&mut server, &[IAC, DONT, 1]);
        a.write_all(b"X").unwrap();
        ctl.write_readline_paste("Y").unwrap().unwrap();
        a.write_all(b"\x7fZ\r").unwrap();
        expect_terminal(&mut view, b"XY\x08 \x08Z\r\n");
        expect(&mut server, &[b"XZ".as_slice(), eol].concat());
        ctl.close();
        let mut tail = vec![];
        server.read_to_end(&mut tail).unwrap();
        assert!(tail.is_empty(), "trailing application bytes: {tail:?}");
    }
}

#[test]
fn eof_drops_pending_input_and_rejects_replies_and_pastes() {
    let (session, mut server) = connected(TelnetInputMode::Readline, NewlineMode::Keep);
    let mut writer = session.writer();
    let ctl = session.control();
    writer.write_all(b"pending\x1b[200~incomplete\r").unwrap();
    writer.flush().unwrap(); // flush isn't Enter
    server.shutdown(Shutdown::Write).unwrap();
    assert!(ctl.wait_closed(Duration::from_secs(4)));
    assert_eq!(writer.write(b"\r").unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(ctl.write_protocol_reply(b"reply").unwrap().unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(ctl.write_readline_paste("text").unwrap().unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    drop((writer, ctl, session));
    let mut got = vec![];
    server.read_to_end(&mut got).unwrap();
    assert!(got.is_empty(), "EOF must not flush: {got:?}");
}

#[test]
fn normal_and_local_echo_keep_immediate_wire_and_default_paste_reply_paths() {
    for mode in [TelnetInputMode::Normal, TelnetInputMode::LocalEcho] {
        let (mut session, mut server) = connected(mode, NewlineMode::Keep);
        let mut view = session.take_reader().unwrap();
        let ctl = session.control();
        assert!(ctl.write_protocol_reply(b"reply").is_none());
        assert!(ctl.write_readline_paste("multi\nline").is_none());
        session.writer().write_all(b"\x1b[A\xff").unwrap();
        expect(&mut server, b"\x1b[A\xff\xff");
        server.write_all(b"*").unwrap();
        expect_terminal(&mut view, if mode == TelnetInputMode::LocalEcho { b"\x1b[A\xff*" } else { b"*" });
        ctl.close();
    }
}
