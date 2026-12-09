//! Behavioral oracle and an opt-in CPU benchmark. The reference intentionally
//! scans the ordered public map, independently of the compiled dispatch path.
use std::time::{Duration, Instant};
use purrminal_keymap::{default_keymap, KeySequence, Keymap, Keystroke, MatchResult, Matcher, Platform};

#[derive(Default)]
struct Scan {
    pending: Vec<Keystroke>,
    last: Option<Instant>,
}

impl Scan {
    fn push(&mut self, map: &Keymap, stroke: Keystroke, now: Instant, timeout: Duration) -> MatchResult {
        if self.last.is_some_and(|t| now.duration_since(t) > timeout) {
            self.pending.clear();
        }
        self.last = Some(now);
        self.pending.push(stroke);
        for start in 0..self.pending.len() {
            let tail = &self.pending[start..];
            let mut exact = None;
            let mut longer = false;
            for (action, sequences) in &map.bindings {
                for seq in sequences {
                    if seq.0 == tail {
                        if exact.is_none() { exact = Some(action); }
                    } else if seq.0.len() > tail.len() && seq.starts_with(tail) {
                        longer = true;
                    }
                }
            }
            if longer {
                self.pending.drain(..start);
                return MatchResult::Pending;
            }
            if let Some(action) = exact {
                self.pending.clear();
                self.last = None;
                return MatchResult::Action(action.clone());
            }
        }
        self.pending.clear();
        self.last = None;
        MatchResult::NoMatch
    }
}

fn key(s: &str) -> Keystroke { Keystroke::parse(s).unwrap() }

#[test]
fn fallback_preserves_longest_prefix_and_exact_priority_across_resets() {
    let mut map = Keymap::new();
    for (action, seq) in [
        ("dead-end", "A B D"), ("second", "B C"), ("first", "B C"),
        ("longer", "B C E"), ("single", "C"), ("alt", "A"),
    ] { map.bind(action, KeySequence::parse(seq).unwrap()); }
    let mut m = Matcher::new(map.clone());
    let t = Instant::now();
    for s in ["A", "B", "C"] { assert_eq!(m.push_at(key(s), t), MatchResult::Pending); }
    assert_eq!(m.pending(), &[key("B"), key("C")]);
    assert_eq!(m.push_at(key("E"), t + m.timeout), MatchResult::Action("longer".into()));
    m.push_at(key("A"), t);
    m.push_at(key("B"), t);
    assert_eq!(m.push_at(key("C"), t + m.timeout + Duration::from_nanos(1)), MatchResult::Action("single".into()));
    m.push_at(key("A"), t);
    map.set("longer", vec![]);
    m.set_keymap(map.clone());
    assert!(m.pending().is_empty());
    assert_eq!(m.keymap(), &map);
    m.push_at(key("B"), t);
    assert_eq!(m.push_at(key("C"), t), MatchResult::Action("first".into()));
    m.push_at(key("B"), t);
    m.reset();
    assert_eq!(m.push_at(key("C"), t), MatchResult::Action("single".into()));
}

fn check(m: &mut Matcher, scan: &mut Scan, stroke: &Keystroke, now: Instant) {
    let expected = scan.push(m.keymap(), stroke.clone(), now, m.timeout);
    assert_eq!(m.push_at(stroke.clone(), now), expected);
    assert_eq!(m.pending(), scan.pending.as_slice());
}

#[test]
fn every_platform_binding_and_miss_matches_the_ordered_scan() {
    let now = Instant::now();
    for platform in [Platform::Linux, Platform::MacOS, Platform::Windows] {
        let map = default_keymap(platform);
        let mut m = Matcher::new(map.clone());
        let mut scan = Scan::default();
        for seq in map.bindings.values().flatten() {
            for stroke in &seq.0 { check(&mut m, &mut scan, stroke, now); }
            check(&mut m, &mut scan, &key("中"), now);
            for length in 1..seq.0.len() {
                for stroke in &seq.0[..length] { check(&mut m, &mut scan, stroke, now); }
                check(&mut m, &mut scan, &key("Escape"), now);
            }
        }
    }
}

#[test]
fn generated_overlapping_sequences_match_scan_after_every_stroke() {
    let keys = ["A", "B", "Ctrl-K", "Ctrl-Shift", "Up", "中", "Alt--", "F12"].map(key);
    let mut seed = 0xbea1_cafe_u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize
    };
    let mut m = Matcher::new(Keymap::new());
    let mut now = Instant::now();
    for _ in 0..24 {
        let mut map = Keymap::new();
        for action in 0..25 {
            let seqs = (0..3).map(|_| {
                // Empty sequences are also possible via the public tuple struct;
                // they must not reserve a key or match the empty suffix.
                KeySequence((0..(next() % 6)).map(|_| keys[next() % 8].clone()).collect())
            }).collect();
            map.set(&format!("action-{action:02}"), seqs);
        }
        m.set_keymap(map);
        let mut scan = Scan::default();
        for i in 0..1024 {
            now += match i % 71 {
                0 => m.timeout + Duration::from_nanos(1),
                1 => m.timeout,
                _ => Duration::from_millis(1),
            };
            check(&mut m, &mut scan, &keys[next() % keys.len()], now);
            if i % 223 == 0 { m.reset(); scan = Scan::default(); }
        }
    }
}

fn trace(map: &Keymap) -> Vec<Keystroke> {
    let mut keys = Vec::new();
    for (typed, action) in [
        ("git status", "new-tab"), ("cargo test", "copy"), ("cargo check", "paste"),
        ("echo hello", "split-right"), ("rustc --version", "tab-3"),
        ("pwd", "settings"), ("cd src", "close-tab"),
    ] {
        keys.extend(typed.chars().map(|c| if c == ' ' { key("Space") } else { key(&c.to_string()) }));
        keys.push(key("Enter"));
        if let Some(seq) = map.get(action).first() { keys.extend_from_slice(&seq.0); }
    }
    keys
}

#[test]
#[ignore = "CPU timing: cargo test --release -p purrminal-keymap --test matcher_index -- --ignored --nocapture"]
fn compare_dispatch() {
    use std::hint::black_box;
    fn time(trace: &[Keystroke], mut push: impl FnMut(Keystroke) -> MatchResult) -> (Duration, usize) {
        let timer = Instant::now();
        let mut checksum = 0;
        for _ in 0..256 {
            for k in trace {
                checksum += match black_box(push(black_box(k).clone())) {
                    MatchResult::NoMatch => 1, MatchResult::Pending => 2, MatchResult::Action(s) => 3 + s.len(),
                };
            }
        }
        (timer.elapsed(), checksum)
    }
    for platform in [Platform::Linux, Platform::MacOS, Platform::Windows] {
        let map = default_keymap(platform);
        let trace = trace(&map);
        let t = Instant::now();
        let mut m = Matcher::new(map.clone());
        let mut scan = Scan::default();
        for k in &trace { check(&mut m, &mut scan, k, t); }
        let mut old = vec![];
        let mut new = vec![];
        for round in 0..10 {
            let mut baseline = || time(&trace, |k| scan.push(&map, k, t, Duration::from_secs(2)));
            let mut indexed = || time(&trace, |k| m.push_at(k, t));
            let (a, b) = if round % 2 == 0 { (baseline(), indexed()) } else {
                let b = indexed(); (baseline(), b)
            };
            assert_eq!(a.1, b.1);
            if round != 0 { old.push(a.0.as_nanos()); new.push(b.0.as_nanos()); }
        }
        old.sort_unstable(); new.sort_unstable();
        let n = (trace.len() * 256) as f64;
        eprintln!("{platform:?}, {} pre-parsed strokes/trace, median ns/stroke: scan {:.2}, index {:.2}",
            trace.len(), old[4] as f64 / n, new[4] as f64 / n);
    }
}
