use super::*;

#[test]
fn ordinary_receive_buffer_is_one_exact_data_event() {
    let data: Vec<_> = (0..8192).map(|i| (i % 255) as u8).collect();
    let mut parser = Parser::default();
    assert!(parser.feed(&[]).is_empty());
    assert_eq!(parser.feed(&data), vec![Event::Data(data)]);
    assert_eq!(parser.st, St::Data);
}

#[test]
fn exact_events_and_pending_state_match_bytewise_across_read_boundaries() {
    // Try all pairs of cuts, including an empty initial, middle or final
    // read. Compare each call, not just the final stream with Data merged.
    let stream = [
        b"\x1b[31m".as_slice(),
        "猫".as_bytes(),
        &[IAC, IAC, IAC, WILL, ECHO, IAC, WONT, ECHO],
        b"abc",
        &[IAC, DO, SGA, IAC, DONT, SGA, IAC, 241],
        &[IAC, SB, TTYPE, 0, b'x', IAC, IAC, IAC, 17, IAC, SE],
        b"\r\n",
        &[IAC],
    ]
    .concat();
    for a in 0..=stream.len() {
        for b in a..=stream.len() {
            let mut parser = Parser::default();
            let mut bytewise = Parser::default();
            for part in [&stream[..a], &stream[a..b], &stream[b..], b"z\0"] {
                assert_eq!(parser.feed(part), bytewise.feed_bytes(part), "cuts {a}/{b}");
                assert_eq!(parser.st, bytewise.st);
                assert_eq!(parser.sb_opt, bytewise.sb_opt);
                assert_eq!(parser.sb, bytewise.sb);
            }
        }
    }
}

/// Parser CPU + event allocation/drop per read, not network or GUI latency.
/// Run: cargo test --release -p purrminal-telnet --lib receive_parser_cost -- --ignored --nocapture
#[test]
#[ignore = "optimized CPU timing experiment, not a correctness threshold"]
fn receive_parser_cost() {
    use std::{hint::black_box, time::Instant};

    type Feed = fn(&mut Parser, &[u8]) -> Vec<Event>;
    fn ns_per_read(feed: Feed, bytes: &[u8], rounds: usize) -> f64 {
        let feed = black_box(feed);
        let mut parser = Parser::default();
        let start = Instant::now();
        for _ in 0..rounds {
            black_box(feed(&mut parser, black_box(bytes)));
        }
        start.elapsed().as_nanos() as f64 / rounds as f64
    }

    let plain = b"\x1b[32muser@host\x1b[0m:~$ a line of terminal output\r\n";
    let plain: Vec<_> = plain.iter().copied().cycle().take(8192).collect();
    let mut mixed = plain.clone();
    mixed[4096..4099].copy_from_slice(&[IAC, WILL, ECHO]);
    let controls = [IAC, DO, SGA, IAC, IAC, b'x'];
    for (label, bytes) in [
        ("8B plain", &plain[..8]),
        ("80B plain", &plain[..80]),
        ("512B plain", &plain[..512]),
        ("8192B plain", plain.as_slice()),
        ("8192B mixed", mixed.as_slice()),
        ("6B controls", controls.as_slice()),
    ] {
        assert_eq!(
            Parser::default().feed(bytes),
            Parser::default().feed_bytes(bytes)
        );
        let rounds = (8 * 1024 * 1024 / bytes.len()).min(100_000);
        let mut old = [0.0; 9];
        let mut new = [0.0; 9];
        for (i, (a, b)) in old.iter_mut().zip(&mut new).enumerate() {
            let sample_old = || ns_per_read(Parser::feed_bytes, bytes, rounds);
            let sample_new = || ns_per_read(Parser::feed, bytes, rounds);
            if i % 2 == 0 {
                *a = sample_old();
                *b = sample_new();
            } else {
                *b = sample_new();
                *a = sample_old();
            }
        }
        old.sort_by(f64::total_cmp);
        new.sort_by(f64::total_cmp);
        println!(
            "{label}: bytewise {:.1} ns/read; feed {:.1} ns/read",
            old[4], new[4]
        );
    }
}
