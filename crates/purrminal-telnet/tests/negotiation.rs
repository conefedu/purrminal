//! Negotiation transcripts against a private in-process loopback peer.
use purrminal_session::{ChunkReader, SessionControl};
use purrminal_telnet::{Event, Parser, TelnetConfig, TelnetSession};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Barrier};
use std::time::Duration;

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;
const ECHO: u8 = 1;
const SGA: u8 = 3;
const TTYPE: u8 = 24;
const NAWS: u8 = 31;
const WAIT: Duration = Duration::from_secs(4);

struct Fixture {
    client: TelnetSession,
    screen: ChunkReader,
    peer: TcpStream,
}

impl Fixture {
    fn new() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut cfg = TelnetConfig::new("127.0.0.1", listener.local_addr().unwrap().port());
        cfg.local_echo = false;
        cfg.term = "test-term".into();
        let mut client = TelnetSession::connect(cfg).unwrap();
        let screen = client.take_reader().unwrap();
        let peer = listener.accept().unwrap().0;
        peer.set_read_timeout(Some(WAIT)).unwrap();
        Self { client, screen, peer }
    }

    fn exchange(&mut self, request: &[u8], expected: &[u8]) {
        // The visible marker confirms that the whole request was processed.
        // The outgoing marker delimits even an empty reply without sleeps.
        self.peer.write_all(&[request, b"!"].concat()).unwrap();
        assert_eq!(self.screen.recv_timeout(WAIT).unwrap(), b"!");
        self.client.writer().write_all(b"#").unwrap();
        let mut actual = vec![0; expected.len() + 1];
        self.peer.read_exact(&mut actual).unwrap();
        assert_eq!(actual, [expected, b"#"].concat());
    }
}

#[test]
fn options_acknowledge_changes_only_and_keep_directions_independent() {
    let mut f = Fixture::new();
    let off = [IAC, WONT, ECHO, IAC, WONT, SGA, IAC, DONT, TTYPE, IAC, DONT, NAWS];
    let on = [IAC, WILL, ECHO, IAC, WILL, SGA, IAC, DO, TTYPE];
    let accepted = [IAC, DO, ECHO, IAC, DO, SGA, IAC, WILL, TTYPE];
    let stopped = [IAC, DONT, ECHO, IAC, DONT, SGA, IAC, WONT, TTYPE];
    f.exchange(&off, &[]); // all off by default
    f.exchange(&[on, on].concat(), &accepted);
    assert!(f.client.control().remote_echo());
    // Agreeing to echo on the peer doesn't enable echo on the client, etc.
    f.exchange(
        &[IAC, DO, ECHO, IAC, WILL, NAWS, IAC, DO, 99, IAC, WILL, 42],
        &[IAC, WONT, ECHO, IAC, DONT, NAWS, IAC, WONT, 99, IAC, DONT, 42],
    );
    f.exchange(&[IAC, DONT, 99, IAC, WONT, 42], &[]);
    f.exchange(&[off, off].concat(), &stopped);
    assert!(!f.client.control().remote_echo());
    f.exchange(&on, &accepted);
    assert!(f.client.control().remote_echo());
}

#[test]
fn terminal_type_send_only_answers_within_its_negotiated_lifetime() {
    let mut f = Fixture::new();
    let send = [IAC, SB, TTYPE, 1, IAC, SE];
    let reply = [&[IAC, SB, TTYPE, 0][..], b"test-term", &[IAC, SE]].concat();
    f.exchange(&send, &[]);
    f.exchange(&[IAC, DO, TTYPE], &[IAC, WILL, TTYPE]);
    // SEND is a request for data, not an option acknowledgement; answer
    // every valid SEND (we support a single terminal type).
    f.exchange(&[send, send].concat(), &[reply.as_slice(), &reply].concat());
    f.exchange(&[IAC, SB, TTYPE, 0, IAC, SE], &[]);
    f.exchange(&[IAC, SB, TTYPE, 1, 0, IAC, SE], &[]);
    f.exchange(&[IAC, DONT, TTYPE], &[IAC, WONT, TTYPE]);
    f.exchange(&send, &[]);
    f.exchange(&[IAC, DO, TTYPE], &[IAC, WILL, TTYPE]);
    f.exchange(&send, &reply);
}

#[test]
fn naws_agrees_once_reports_changes_and_remembers_size_while_off() {
    let mut f = Fixture::new();
    let ctl = f.client.control();
    let on = [IAC, DO, NAWS];
    let off = [IAC, DONT, NAWS];
    ctl.resize(132, 48);
    f.exchange(&[], &[]);
    f.exchange(
        &[on, on].concat(),
        &[IAC, WILL, NAWS, IAC, SB, NAWS, 0, 132, 0, 48, IAC, SE],
    );
    ctl.resize(132, 48);
    ctl.resize(255, 60);
    ctl.resize(255, 60);
    f.exchange(&[], &[IAC, SB, NAWS, 0, 255, 255, 0, 60, IAC, SE]);
    f.exchange(&[off, off].concat(), &[IAC, WONT, NAWS]);
    ctl.resize(170, 52);
    ctl.resize(180, 55);
    f.exchange(&[], &[]);
    f.exchange(&on, &[IAC, WILL, NAWS, IAC, SB, NAWS, 0, 180, 0, 55, IAC, SE]);
}

#[test]
fn concurrent_resizes_stay_inside_negotiated_windows() {
    let mut f = Fixture::new();
    let ctl = f.client.control();
    let start = Arc::new(Barrier::new(2));
    let resized = std::thread::spawn({
        let (ctl, start) = (ctl.clone(), start.clone());
        move || {
            start.wait();
            for width in 81..=200 {
                ctl.resize(width, 42);
            }
        }
    });
    let periods = 16;
    let changes = [IAC, DO, NAWS, IAC, DONT, NAWS].repeat(periods);
    start.wait();
    f.peer.write_all(&[changes.as_slice(), b"!"].concat()).unwrap();
    assert_eq!(f.screen.recv_timeout(WAIT).unwrap(), b"!");
    resized.join().unwrap();
    f.peer.write_all(&[IAC, DO, NAWS, b'?']).unwrap();
    assert_eq!(f.screen.recv_timeout(WAIT).unwrap(), b"?");
    ctl.close();
    let mut wire = vec![];
    f.peer.read_to_end(&mut wire).unwrap();
    let mut events = Parser::default().feed(&wire).into_iter();
    let mut last_width = 0;
    let mut enabled = false;
    let mut accepted = 0;
    while let Some(event) = events.next() {
        let size = match event {
            Event::Will(NAWS) => {
                assert!(!enabled);
                enabled = true;
                accepted += 1;
                let Some(Event::Subnegotiation(NAWS, size)) = events.next() else {
                    panic!("WILL must be followed by an initial size")
                };
                size
            }
            Event::Wont(NAWS) => {
                assert!(enabled);
                enabled = false;
                continue;
            }
            Event::Subnegotiation(NAWS, size) if enabled => size,
            _ => panic!("unexpected frame: {event:?}"),
        };
        assert_eq!(size.len(), 4);
        let width = u16::from_be_bytes([size[0], size[1]]);
        assert!(width >= last_width, "out-of-order window sizes");
        last_width = width;
    }
    assert!(enabled);
    assert_eq!(accepted, periods + 1);
    assert_eq!(last_width, 200);
}
