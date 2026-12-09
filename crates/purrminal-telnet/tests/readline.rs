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
        ctl.use_readline_draft_view(std::sync::Arc::new(|| panic!("non-readline draft wake")));
        assert_eq!(ctl.readline_draft(), None);
        assert!(ctl.write_protocol_reply(b"reply").is_none());
        assert!(ctl.write_readline_paste("multi\nline").is_none());
        session.writer().write_all(b"\x1b[A\xff").unwrap();
        expect(&mut server, b"\x1b[A\xff\xff");
        server.write_all(b"*").unwrap();
        expect_terminal(&mut view, if mode == TelnetInputMode::LocalEcho { b"\x1b[A\xff*" } else { b"*" });
        ctl.close();
    }
}

#[test]
fn owned_view_edits_without_touching_peer_output_and_commits_once() {
    let (mut session, mut server) = connected(TelnetInputMode::Readline, NewlineMode::Cr);
    let (mut writer, ctl, mut reader) = (session.writer(), session.control(), session.take_reader().unwrap());
    ctl.use_readline_draft_view(std::sync::Arc::new(|| {}));
    writer.write_all(b"AB\x7f").unwrap();
    ctl.write_readline_paste("我").unwrap().unwrap();
    assert_eq!(ctl.readline_draft().as_deref(), Some("A我"));

    // Peer output and raw emulator replies stay independent of the draft.
    server.write_all(b"peer").unwrap();
    expect_terminal(&mut reader, b"peer");
    ctl.write_protocol_reply(b"\x1b[2;5R").unwrap().unwrap();
    expect(&mut server, b"\x1b[2;5R");
    writer.write_all(b"\x7fC\r\n").unwrap();
    expect(&mut server, b"AC\r");
    expect_terminal(&mut reader, b"AC\r\n");
    assert_eq!(ctl.readline_draft(), None);
    writer.write_all(b"\r").unwrap(); // intentional empty input still advances
    expect(&mut server, b"\r");
    expect_terminal(&mut reader, b"\r\n");
    ctl.close();
    let mut tail = vec![];
    server.read_to_end(&mut tail).unwrap();
    assert!(tail.is_empty());
}

#[test]
fn echo_and_eof_invalidate_without_stream_bytes_or_revealing_old_input() {
    let (mut session, mut server) = connected(TelnetInputMode::Readline, NewlineMode::Keep);
    let (mut writer, ctl, mut reader) = (session.writer(), session.control(), session.take_reader().unwrap());
    let (changed, wakes) = std::sync::mpsc::channel();
    ctl.use_readline_draft_view(std::sync::Arc::new(move || { let _ = changed.send(()); }));
    let timeout = Duration::from_secs(4);

    // Crucially, two negotiations with no intervening writes still revoke
    // all previously visible text. No fake terminal data is required to wake.
    writer.write_all(b"old").unwrap();
    assert_eq!(ctl.readline_draft().as_deref(), Some("old"));
    server.write_all(&[IAC, WILL, 1]).unwrap();
    expect(&mut server, &[IAC, DO, 1]);
    wakes.recv_timeout(timeout).unwrap();
    assert_eq!(ctl.readline_draft(), None);
    server.write_all(&[IAC, WONT, 1]).unwrap();
    expect(&mut server, &[IAC, DONT, 1]);
    wakes.recv_timeout(timeout).unwrap();
    assert_eq!(ctl.readline_draft(), None);
    writer.write_all(b"\r").unwrap();
    expect(&mut server, b"old\n");
    server.write_all(b"*").unwrap();
    expect_terminal(&mut reader, b"*"); // fully hidden submission: not even CRLF

    server.write_all(&[IAC, WILL, 1]).unwrap();
    expect(&mut server, &[IAC, DO, 1]);
    wakes.recv_timeout(timeout).unwrap();
    ctl.write_readline_paste("masked").unwrap().unwrap();
    assert_eq!(ctl.readline_draft(), None);
    server.write_all(&[IAC, WONT, 1]).unwrap();
    expect(&mut server, &[IAC, DONT, 1]);
    wakes.recv_timeout(timeout).unwrap();
    writer.write_all(b"X").unwrap();
    assert_eq!(ctl.readline_draft().as_deref(), Some("X"));
    writer.write_all(b"\r").unwrap();
    expect(&mut server, b"maskedX\n");
    expect_terminal(&mut reader, b"X\r\n");

    writer.write_all(b"unsent").unwrap();
    assert_eq!(ctl.readline_draft().as_deref(), Some("unsent"));
    server.shutdown(Shutdown::Write).unwrap();
    wakes.recv_timeout(timeout).unwrap();
    assert!(ctl.wait_closed(timeout));
    assert_eq!(ctl.readline_draft(), None);
    let mut tail = vec![];
    reader.read_to_end(&mut tail).unwrap();
    assert!(tail.is_empty());
    drop((session, ctl, writer));
    server.read_to_end(&mut tail).unwrap();
    assert!(tail.is_empty());
}

#[test]
fn history_recalls_a_visible_line_restores_the_draft_and_only_enter_sends() {
    let (mut session, mut peer) = connected(TelnetInputMode::Readline, NewlineMode::CrLf);
    let (ctl, mut keys, mut reader) = (session.control(), session.writer(), session.take_reader().unwrap());
    ctl.use_readline_draft_view(std::sync::Arc::new(|| {}));
    keys.write_all("第一次\r\nsecond\r".as_bytes()).unwrap();
    expect(&mut peer, "第一次\r\nsecond\r\n".as_bytes());
    expect_terminal(&mut reader, "第一次\r\nsecond\r\n".as_bytes());

    keys.write_all(b"unfinished").unwrap();
    for byte in b"\x1b[A" { keys.write_all(&[*byte]).unwrap(); }
    assert_eq!(ctl.readline_draft().as_deref(), Some("second"));
    keys.write_all(b"\x10\x10").unwrap(); // Ctrl-P at oldest entry stays there
    assert_eq!(ctl.readline_draft().as_deref(), Some("第一次"));
    keys.write_all(b"\x0e\x1bOB").unwrap(); // Ctrl-N, then application Down
    assert_eq!(ctl.readline_draft().as_deref(), Some("unfinished"));
    keys.write_all(b"\x1bOA").unwrap();
    ctl.write_readline_paste("!").unwrap().unwrap();
    assert_eq!(ctl.readline_draft().as_deref(), Some("second!"));
    // Neither the keyboard sequences nor any recalled text should reach the
    // peer until Enter. The emulator's reply bypasses the editor as usual.
    ctl.write_protocol_reply(b"<reply>").unwrap().unwrap();
    expect(&mut peer, b"<reply>");
    keys.write_all(b"\r").unwrap();
    expect(&mut peer, b"second!\r\n");
    expect_terminal(&mut reader, b"second!\r\n");
    ctl.close();
}

#[test]
fn history_never_recalls_hidden_input_or_lines_from_a_previous_echo_generation() {
    let (mut session, mut peer) = connected(TelnetInputMode::Readline, NewlineMode::Keep);
    let (ctl, mut keys, mut reader) = (session.control(), session.writer(), session.take_reader().unwrap());
    ctl.use_readline_draft_view(std::sync::Arc::new(|| {}));
    keys.write_all(b"first\r").unwrap();
    expect(&mut peer, b"first\n");
    expect_terminal(&mut reader, b"first\r\n");

    peer.write_all(&[IAC, WILL, 1]).unwrap();
    expect(&mut peer, &[IAC, DO, 1]);
    keys.write_all(b"HIDDEN\x1b[A\rprefix").unwrap();
    expect(&mut peer, b"HIDDEN\n");
    assert_eq!(ctl.readline_draft(), None);

    peer.write_all(&[IAC, WONT, 1]).unwrap();
    expect(&mut peer, &[IAC, DONT, 1]);
    // A navigation key cannot replace the hidden part of the current draft.
    keys.write_all(b"suffix\x10\r\x1b[A").unwrap();
    expect(&mut peer, b"prefixsuffix\n");
    expect_terminal(&mut reader, b"suffix\r\n");
    assert_eq!(ctl.readline_draft(), None);
    keys.write_all(b"last\r").unwrap();
    expect(&mut peer, b"last\n");
    expect_terminal(&mut reader, b"last\r\n");
    // Even two complete ECHO transitions between keyboard writes purge history.
    peer.write_all(&[IAC, WILL, 1, IAC, WONT, 1]).unwrap();
    expect(&mut peer, &[IAC, DO, 1, IAC, DONT, 1]);
    keys.write_all(b"draft\x10").unwrap();
    assert_eq!(ctl.readline_draft().as_deref(), Some("draft"));
    ctl.write_protocol_reply(b"*").unwrap().unwrap();
    expect(&mut peer, b"*");
    ctl.close();
    let mut tail = vec![];
    peer.read_to_end(&mut tail).unwrap();
    assert!(tail.is_empty());
}

#[test]
fn middle_edits_and_pastes_are_local_until_one_enter() {
    let (mut session, mut peer) = connected(TelnetInputMode::Readline, NewlineMode::CrLf);
    let (ctl, mut keys, mut reader) = (session.control(), session.writer(), session.take_reader().unwrap());
    ctl.use_readline_draft_view(std::sync::Arc::new(|| {}));
    keys.write_all("a👩‍💻e\u{301}Z".as_bytes()).unwrap();
    for b in b"\x1b[D\x1bOD\x1b[3~" { keys.write_all(&[*b]).unwrap(); }
    assert_eq!(ctl.readline_draft_with_cursor(), Some(("a👩‍💻Z".into(), "a👩‍💻".len())));
    keys.write_all(b"\x7f").unwrap(); // previous whole emoji
    ctl.write_readline_paste("你").unwrap().unwrap();
    keys.write_all(b"\x1bOH(\x1b[F)").unwrap();
    assert_eq!(ctl.readline_draft_with_cursor(), Some(("(a你Z)".into(), "(a你Z)".len())));
    ctl.write_protocol_reply(b"<reply>").unwrap().unwrap();
    expect(&mut peer, b"<reply>"); // all edits remain local
    keys.write_all(b"\r\n").unwrap();
    expect(&mut peer, "(a你Z)\r\n".as_bytes());
    expect_terminal(&mut reader, "(a你Z)\r\n".as_bytes()); // scrollback gets just the submitted line
    ctl.close();
}

/// Exercise real migration, native save/reload and the wire, rather than
/// setting transport flags the app might never set when it opens a profile.
fn imported_hex(send_newlines: &str) -> (TelnetSession, TcpStream) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let yaml = format!(
        "version: 8\nprofileDefaults:\n  telnet:\n    options: {{inputMode: readline-hex, inputNewlines: {send_newlines}, outputNewlines: null}}\nprofiles:\n  - {{id: hex, type: telnet, options: {{host: '127.0.0.1', port: {}}}}}\n",
        listener.local_addr().unwrap().port(),
    );
    let config = purrminal_config::import::import_tabby_yaml(&yaml).unwrap().config;
    let reopened = purrminal_config::Config::from_toml_str(&config.to_toml_string().unwrap()).unwrap();
    let purrminal_config::ProfileKind::Telnet(opts) = &reopened.profile("hex").unwrap().kind else { panic!() };
    let session = TelnetSession::connect(TelnetConfig::from_profile(opts)).unwrap();
    let peer = listener.accept().unwrap().0;
    peer.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
    (session, peer)
}

#[test]
fn imported_hex_decodes_only_on_enter_then_translates_and_quotes_the_wire() {
    let (mut session, mut peer) = imported_hex("crlf");
    let (mut keys, ctl, mut terminal) = (session.writer(), session.control(), session.take_reader().unwrap());
    ctl.use_readline_draft_view(std::sync::Arc::new(|| {}));
    keys.write_all(b"4100 ").unwrap();
    ctl.write_readline_paste("0x0A 0xFF fE").unwrap().unwrap();
    assert_eq!(ctl.readline_draft().as_deref(), Some("4100 0x0A 0xFF fE"));
    // Sentinel proves no keyboard bytes preceded Enter, and protocol replies
    // bypass decoding and newline translation without entering the draft.
    ctl.write_protocol_reply(b"\x1b[1;2R\n").unwrap().unwrap();
    expect(&mut peer, b"\x1b[1;2R\n");
    keys.write_all(b"\r\n").unwrap();
    expect(&mut peer, b"A\0\r\n\xff\xff\xfe");
    expect_terminal(&mut terminal, b"4100 0x0A 0xFF fE\r\n");
    // Echo shows the user's notation, not the decoded control bytes.
    keys.write_all(b"\x1b[A").unwrap();
    assert_eq!(ctl.readline_draft().as_deref(), Some("4100 0x0A 0xFF fE"));
    peer.write_all(b"reply\x07").unwrap();
    expect_terminal(&mut terminal, b"reply\x07"); // receive mode remains independent
    ctl.close();
    let mut tail = Vec::new();
    peer.read_to_end(&mut tail).unwrap();
    assert!(tail.is_empty(), "no implicit newline, replay, or close flush");
}

#[test]
fn imported_hex_rejects_the_entire_bad_line_without_history_or_wire_prefix() {
    let (mut session, mut peer) = imported_hex("null");
    let (mut keys, ctl, mut terminal) = (session.writer(), session.control(), session.take_reader().unwrap());
    ctl.use_readline_draft_view(std::sync::Arc::new(|| {}));
    for line in ["41 xz", "0x", "00 123", "12 0Xff", "４１", "41 0x0z"] {
        ctl.write_readline_paste(line).unwrap().unwrap();
        keys.write_all(b"\r").unwrap();
        let notice = String::from_utf8(terminal.recv_timeout(Duration::from_secs(4)).unwrap()).unwrap();
        assert!(notice.contains("nothing sent"), "expected a recoverable error");
        assert!(!notice.contains(line), "do not include rejected input in the error");
        keys.write_all(b"\x1b[A").unwrap();
        assert_eq!(ctl.readline_draft(), None);
    }
    keys.write_all(b"\r   \r001bFe\r").unwrap();
    ctl.close();
    let mut bytes = vec![];
    peer.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"\x00\x1b\xfe", "invalid and empty lines must not emit even a prefix/newline");
}

#[test]
fn hex_submissions_translate_newlines_independently() {
    let (session, mut peer) = imported_hex("crlf");
    // Within one submission CRLF normalizes once; between submissions the
    // two intentionally supplied line endings must never consume each other.
    session.writer().write_all(b"0d0A\r0d\r0A\r").unwrap();
    session.control().close();
    let mut got = Vec::new();
    peer.read_to_end(&mut got).unwrap();
    assert_eq!(got, b"\r\n\r\n\r\n");
}

#[test]
fn hidden_hex_is_not_shown_recalled_or_silently_flushed() {
    let (mut session, mut peer) = imported_hex("null");
    let (mut keys, ctl, mut terminal) = (session.writer(), session.control(), session.take_reader().unwrap());
    ctl.use_readline_draft_view(std::sync::Arc::new(|| {}));
    peer.write_all(&[IAC, WILL, 1]).unwrap();
    expect(&mut peer, &[IAC, DO, 1]);
    let all = (0u8..=255).map(|b| format!("{b:02x}")).collect::<String>();
    ctl.write_readline_paste(&all).unwrap().unwrap();
    assert_eq!(ctl.readline_draft(), None);
    keys.write_all(b"\r").unwrap();
    let mut expected: Vec<u8> = (0..=255).collect();
    expected.push(IAC); // Telnet doubles one literal 0xff, not any other byte
    expect(&mut peer, &expected);
    peer.write_all(&[IAC, WONT, 1]).unwrap();
    expect(&mut peer, &[IAC, DONT, 1]);
    keys.write_all(b"\x1b[A").unwrap();
    assert_eq!(ctl.readline_draft(), None);
    ctl.write_readline_paste("beef").unwrap().unwrap();
    ctl.close();
    let mut tail = Vec::new();
    peer.read_to_end(&mut tail).unwrap();
    assert!(tail.is_empty());
    terminal.read_to_end(&mut tail).unwrap();
    assert!(tail.is_empty(), "hidden hex may not be echoed in either representation");
}
