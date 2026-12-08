//! Transport tests use an ephemeral IPv4 loopback peer; no remote endpoint is needed.
use purrminal_config::{import::import_tabby_yaml, Newlines, ProfileKind, TelnetOptions};
use purrminal_session::{ChunkReader, SessionControl};
use purrminal_telnet::{TelnetConfig, TelnetSession};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(3);

fn open(options: &TelnetOptions) -> (TelnetSession, TcpStream) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let mut cfg = TelnetConfig::from_profile(options);
    cfg.host = "127.0.0.1".into();
    cfg.port = listener.local_addr().unwrap().port();
    let client = TelnetSession::connect(cfg).unwrap();
    let (peer, _) = listener.accept().unwrap();
    peer.set_read_timeout(Some(WAIT)).unwrap();
    (client, peer)
}

fn reader_bytes(reader: &mut ChunkReader, expected: &[u8]) {
    let mut actual = Vec::new();
    while actual.len() < expected.len() {
        let chunk = reader.recv_timeout(WAIT).expect("decoded data before timeout/EOF");
        assert!(!chunk.is_empty(), "an empty application event is not data");
        actual.extend(chunk);
    }
    assert_eq!(actual, expected);
}

#[test]
fn receive_preserves_octets_and_coalesces_crlf_across_wire_and_control_boundaries() {
    // None represents absent Tabby provider setting (CRLF); null explicitly keeps.
    for (mode, target) in [
        (None, Some(b"\r\n".as_slice())),
        (Some("null"), None),
        (Some("cr"), Some(b"\r".as_slice())),
        (Some("lf"), Some(b"\n".as_slice())),
        (Some("crlf"), Some(b"\r\n".as_slice())),
    ] {
        let field = mode.map(|m| format!(", outputNewlines: {m}")).unwrap_or_default();
        let yaml = format!("profiles: [{{ id: test, type: telnet, options: {{ inputMode: null, inputNewlines: cr{field} }} }}]");
        let report = import_tabby_yaml(&yaml).unwrap();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        let ProfileKind::Telnet(profile) = &report.config.profile("test").unwrap().kind else {
            panic!("synthetic profile must be Telnet")
        };
        let (mut client, mut peer) = open(profile);
        let mut terminal = client.take_reader().unwrap();

        // Wait for the standalone CR to actually reach the reader before LF is sent.
        peer.write_all(b"X\r").unwrap();
        reader_bytes(&mut terminal, &[b"X".as_slice(), target.unwrap_or(b"\r")].concat());

        // WILL option 13 (CR) is refused verbatim, never transformed as data.
        peer.write_all(&[255, 251, 13]).unwrap();
        let mut reply = [0; 3];
        peer.read_exact(&mut reply).unwrap();
        assert_eq!(reply, [255, 254, 13]);

        let untouched: Vec<u8> = (0..=255).filter(|b| !matches!(b, b'\r' | b'\n')).collect();
        let mut wire = b"\nY\nZ\r\nW\r\r".to_vec();
        for &byte in &untouched {
            wire.push(byte);
            if byte == 255 {
                wire.push(byte); // Telnet's escaped application IAC.
            }
        }
        wire.push(b'\r'); // EOF immediately after a bare CR must not drop it.
        peer.write_all(&wire).unwrap();
        let mut expected = match target {
            None => b"\nY\nZ\r\nW\r\r".to_vec(),
            Some(t) => [b"Y".as_slice(), t, b"Z", t, b"W", t, t].concat(),
        };
        expected.extend(&untouched);
        expected.extend(target.unwrap_or(b"\r"));

        // The opposite direction still obeys inputNewlines: cr.
        client.writer().write_all(b"K\n").unwrap();
        let mut keys = [0; 2];
        peer.read_exact(&mut keys).unwrap();
        assert_eq!(&keys, b"K\r");

        peer.shutdown(Shutdown::Write).unwrap();
        assert!(client.control().wait_closed(WAIT));
        let mut actual = Vec::new();
        terminal.read_to_end(&mut actual).unwrap();
        assert_eq!(actual, expected, "{mode:?}");
    }
}

#[test]
fn literal_implicit_and_strip_rules_in_both_directions_preserve_telnet_framing() {
    // Byte-local expansion, *not* normalizing existing CRLF. The 255 on the
    // wire is doubled only by the Telnet framing layer, not the translator.
    let modes: [(&str, &[u8]); 3] = [
        ("strip", b"ABC\xff!"),
        ("implicit_cr", b"A\rB\r\nC\r\r\n\xff!"),
        ("implicit_lf", b"A\r\nB\nC\r\n\n\xff!"),
    ];
    for i in 0..modes.len() {
        let (send, wire) = modes[i];
        let (recv, screen) = modes[(i + 1) % modes.len()];
        let report = import_tabby_yaml(&format!(
            "profiles: [{{id: t, type: telnet, options: {{inputMode: null, inputNewlines: {send}, outputNewlines: {recv}}}}}]"
        )).unwrap();
        assert!(report.warnings.is_empty());
        let ProfileKind::Telnet(options) = &report.config.profile("t").unwrap().kind else { panic!() };
        let (mut client, mut peer) = open(options);
        let mut view = client.take_reader().unwrap();
        let mut writer = client.writer();
        writer.write_all(b"A\rB\nC\r").unwrap();
        writer.write_all(b"\n\xff!").unwrap();
        let frame: Vec<_> = wire.iter().flat_map(|b| std::iter::repeat_n(*b, if *b == 255 { 2 } else { 1 })).collect();
        let mut got = vec![0; frame.len()];
        peer.read_exact(&mut got).unwrap();
        assert_eq!(got, frame);

        peer.write_all(b"A\rB\nC\r").unwrap();
        // Control option 13 itself must not be translated. Its ack orders
        // the two sends so the boundary in the peer's CRLF is genuine.
        peer.write_all(&[255, 251, 13]).unwrap();
        let mut ack = [0; 3];
        peer.read_exact(&mut ack).unwrap();
        assert_eq!(ack, [255, 254, 13]);
        peer.write_all(b"\n\xff\xff!").unwrap();
        peer.shutdown(Shutdown::Write).unwrap();
        assert!(client.control().wait_closed(WAIT));
        let mut received = vec![];
        view.read_to_end(&mut received).unwrap();
        assert_eq!(received, screen);
    }
}

#[test]
fn receive_rule_does_not_transform_local_echo() {
    let (mut client, mut peer) = open(&TelnetOptions {
        input_newlines: Newlines::Lf,
        output_newlines: Newlines::Cr,
        ..TelnetOptions::default()
    });
    let mut terminal = client.take_reader().unwrap();
    client.writer().write_all(b"K\n").unwrap();
    let mut keys = [0; 2];
    peer.read_exact(&mut keys).unwrap();
    assert_eq!(&keys, b"K\r");
    reader_bytes(&mut terminal, b"K\r");
    peer.write_all(b"P\r").unwrap();
    reader_bytes(&mut terminal, b"P\n");
    peer.shutdown(Shutdown::Both).unwrap();
    assert!(client.control().wait_closed(WAIT));
}
