//! Against a socat pty pair: one end opened by SerialSession, the other by
//! the test as the "device". Skips (with a message) if socat is missing.
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use purrminal_serial::*;
use purrminal_session::{NewlineMode, SessionControl};

struct PtyPair {
    child: Child,
    a: PathBuf,
    b: PathBuf,
    _dir: tempfile::TempDir,
}

impl Drop for PtyPair {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn pty_pair() -> Option<PtyPair> {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    let child = match Command::new("socat")
        .arg(format!("pty,raw,echo=0,link={}", a.display()))
        .arg(format!("pty,raw,echo=0,link={}", b.display()))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => {
            eprintln!("socat not installed; skipping");
            return None;
        }
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !(a.exists() && b.exists()) {
        assert!(Instant::now() < deadline, "socat did not create ptys");
        std::thread::sleep(Duration::from_millis(20));
    }
    Some(PtyPair {
        child,
        a,
        b,
        _dir: dir,
    })
}

fn device(path: &Path) -> Box<dyn serialport::SerialPort> {
    serialport::new(path.to_str().unwrap(), 115_200)
        .timeout(Duration::from_millis(200))
        .open()
        .unwrap()
}

fn read_exact_timeout(r: &mut dyn Read, n: usize) -> Vec<u8> {
    let mut acc = vec![];
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut buf = [0u8; 256];
    while acc.len() < n {
        assert!(Instant::now() < deadline, "timeout; got {acc:?}");
        match r.read(&mut buf) {
            Ok(k) => acc.extend(&buf[..k]),
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => panic!("{e}"),
        }
    }
    acc
}

fn recv_n(r: &mut purrminal_session::ChunkReader, n: usize) -> Vec<u8> {
    let mut acc = vec![];
    let deadline = Instant::now() + Duration::from_secs(10);
    while acc.len() < n {
        assert!(Instant::now() < deadline, "timeout; got {acc:?}");
        if let Some(c) = r.recv_timeout(Duration::from_millis(100)) {
            acc.extend(c);
        }
    }
    acc
}

#[test]
fn bidirectional_with_newline_translation() {
    let Some(pair) = pty_pair() else { return };
    let mut cfg = SerialConfig::new(pair.a.to_str().unwrap(), 9600);
    cfg.output_newlines = NewlineMode::CrLf;
    cfg.input_newlines = NewlineMode::Lf;
    let mut s = SerialSession::open(cfg).unwrap();
    let mut r = s.take_reader().unwrap();
    let mut dev = device(&pair.b);

    s.writer().write_all(b"AT\r").unwrap();
    assert_eq!(read_exact_timeout(&mut dev, 4), b"AT\r\n");

    // All bytes pass through untouched apart from newlines.
    let payload: Vec<u8> = (0u8..=255).filter(|b| *b != b'\r' && *b != b'\n').collect();
    s.writer().write_all(&payload).unwrap();
    assert_eq!(read_exact_timeout(&mut dev, payload.len()), payload);

    dev.write_all(b"OK\r\nREADY\r").unwrap();
    assert_eq!(recv_n(&mut r, 9), b"OK\nREADY\n");

    s.control().close();
    assert!(s.control().wait_closed(Duration::from_secs(5)));
    assert!(s.writer().write_all(b"x").is_err());
}

#[test]
fn imported_strip_and_literal_implicit_rules_reach_the_serial_device_and_reader() {
    use purrminal_config::{import::import_tabby_yaml, ProfileKind};
    let Some(pair) = pty_pair() else { return };
    let modes: [(&str, &[u8]); 3] = [
        ("strip", b"ABC\x00\xff!"),
        ("implicit_cr", b"A\rB\r\nC\r\r\n\x00\xff!"),
        ("implicit_lf", b"A\r\nB\nC\r\n\n\x00\xff!"),
    ];
    let mut dev = device(&pair.b);
    for i in 0..modes.len() {
        let (send, wire) = modes[i];
        let (recv, screen) = modes[(i + 1) % modes.len()];
        let report = import_tabby_yaml(&format!(
            "profiles: [{{id: s, type: serial, options: {{port: fixture, baudrate: 115200, inputNewlines: {send}, outputNewlines: {recv}}}}}]"
        )).unwrap();
        assert!(report.warnings.is_empty());
        let ProfileKind::Serial(opts) = &report.config.profile("s").unwrap().kind else { panic!() };
        let mut cfg = SerialConfig::from_profile(opts).unwrap();
        cfg.port = pair.a.to_str().unwrap().into();
        let mut session = SerialSession::open(cfg).unwrap();
        let mut reader = session.take_reader().unwrap();
        let mut writer = session.writer();
        for part in [b"A\rB\nC\r".as_slice(), b"\n\x00\xff!"] {
            writer.write_all(part).unwrap();
            writer.flush().unwrap();
        }
        assert_eq!(read_exact_timeout(&mut dev, wire.len()), wire, "{send}");
        dev.write_all(b"A\rB\nC\r").unwrap();
        dev.write_all(b"\n\x00\xff!").unwrap();
        assert_eq!(recv_n(&mut reader, screen.len()), screen, "{recv}");
        session.control().close();
        assert!(session.control().wait_closed(Duration::from_secs(5)));
    }
}

#[test]
fn slow_send_and_device_disappearing() {
    let Some(mut pair) = pty_pair() else { return };
    let mut cfg = SerialConfig::new(pair.a.to_str().unwrap(), 115_200);
    cfg.slow_send = true;
    let s = SerialSession::open(cfg).unwrap();
    let mut dev = device(&pair.b);
    let t = Instant::now();
    let mut writer = s.writer();
    writer.write_all(b"0123456789").unwrap();
    writer.flush().unwrap(); // waits for delivery; write itself only admits
    assert!(
        t.elapsed() >= Duration::from_millis(18),
        "slow send paces bytes"
    );
    assert_eq!(read_exact_timeout(&mut dev, 10), b"0123456789");
    drop(dev);

    let parts = s.into_parts();
    let _ = pair.child.kill();
    let _ = pair.child.wait();
    assert!(
        parts.control.wait_closed(Duration::from_secs(10)),
        "EIO from vanished device ends session"
    );
    let mut rest = vec![];
    let mut reader = parts.reader;
    reader.read_to_end(&mut rest).unwrap();
}

#[test]
fn profile_mapping() {
    use purrminal_config::{Newlines, Parity, SerialOptions};
    let mut o = SerialOptions {
        port: "/dev/ttyUSB0".into(),
        baudrate: 9600,
        databits: 7,
        ..Default::default()
    };
    o.parity = Parity::Even;
    o.rtscts = true;
    o.output_newlines = Newlines::Crlf;
    let c = SerialConfig::from_profile(&o).unwrap();
    assert_eq!(c.data_bits, serialport::DataBits::Seven);
    assert_eq!(c.parity, serialport::Parity::Even);
    assert_eq!(c.flow_control, serialport::FlowControl::Hardware);
    assert_eq!(c.output_newlines, NewlineMode::CrLf);
    o.parity = Parity::Mark;
    assert!(matches!(
        SerialConfig::from_profile(&o),
        Err(SerialError::Unsupported(_))
    ));
    assert!(matches!(
        SerialConfig::from_profile(&SerialOptions::default()),
        Err(SerialError::NoPort)
    ));
}

/// Exercise the OS line discipline, not a simulated Write implementation.
/// After XOFF, the following marker reaching the application confirms the
/// pause byte was processed before the writer admitted any work.
#[cfg(target_os = "linux")]
#[test]
fn software_flow_pause_can_outlive_a_driver_timeout_then_resume_or_close() {
    use serialport::SerialPort;
    use std::sync::mpsc;

    for end in ["resume", "close", "unplug"] {
        let (mut peer, slave) = serialport::TTYPort::pair().unwrap();
        let mut cfg = SerialConfig::new(slave.name().unwrap(), 115_200);
        drop(slave);
        cfg.flow_control = serialport::FlowControl::Software;
        let mut s = SerialSession::open(cfg).unwrap();
        let mut r = s.take_reader().unwrap();
        peer.write_all(b"\x13!").unwrap();
        assert_eq!(recv_n(&mut r, 1), b"!");

        let mut writer = s.writer();
        writer.write_all(b"first\0\xff").unwrap();
        writer.write_all(b"second").unwrap();
        let (tx, result) = mpsc::channel();
        let flush = std::thread::spawn(move || tx.send(writer.flush()).unwrap());
        // 350ms exceeds three of the production port's 100ms I/O timeouts.
        assert!(matches!(
            result.recv_timeout(Duration::from_millis(350)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ), "XOFF must keep accepted output pending, not fail the flush");
        assert!(!s.control().input_failed());

        if end == "unplug" {
            drop(peer);
            assert!(s.control().wait_closed(Duration::from_secs(3)));
            assert!(result.recv_timeout(Duration::from_secs(1)).unwrap().is_err());
            assert!(s.control().input_failed(), "a true device loss is not a pause");
        } else if end == "close" {
            s.control().close();
            // Do not send XON: explicit close needs to interrupt the retry.
            assert!(s.control().wait_closed(Duration::from_secs(3)));
            assert!(result.recv_timeout(Duration::from_secs(1)).unwrap().is_err());
            assert!(!s.control().input_failed());
        } else {
            peer.write_all(b"\x11").unwrap();
            assert_eq!(read_exact_timeout(&mut peer, 13), b"first\0\xffsecond");
            result.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
            peer.write_all(b"still here").unwrap();
            assert_eq!(recv_n(&mut r, 10), b"still here");
            s.control().close();
            assert!(s.control().wait_closed(Duration::from_secs(3)));
        }
        flush.join().unwrap();
    }
}
