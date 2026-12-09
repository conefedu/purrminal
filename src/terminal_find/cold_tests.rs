//! Compare every emitted range and selected ordinal to a full pinned-DFA walk.
use super::*;
use alacritty_terminal::{event::VoidListener, term::test::TermSize, vte::ansi::Processor};

fn grid(cols: usize, rows: usize, input: &str) -> Term<VoidListener> {
    let mut term = Term::new(Default::default(), &TermSize::new(cols, rows), VoidListener);
    let mut parser: Processor = Processor::new();
    parser.advance(&mut term, input.as_bytes());
    term
}

fn compare(term: &Term<VoidListener>, text: &str, current: Option<&Match>) -> Census {
    let mut query = Query::default();
    query.update(text);
    let actual = query.census(term, current).unwrap();
    let mut re = RegexSearch::new(&literal_expression(text)).unwrap();
    let expected = census(term, &mut re, current, None);
    assert_eq!((actual.total, actual.capped, actual.index, &actual.matches),
        (expected.total, expected.capped, expected.index, &expected.matches), "query {text:?}");
    actual
}

#[test]
fn all_printable_ascii_agrees_with_dfa_before_and_after_non_ascii_and_resize() {
    let printable: String = (' '..='~').collect();
    for cols in [5, 17, 80] {
        for head in ["", "Kkſs·界", "abc\r\n", "ab\x1b[8msK\x1b[0m"] {
            let body = format!("{head}{printable}{printable}\r\nA\u{301} SKſ 界𝄞\r\n{printable}");
            let mut term = grid(cols, 4, &body);
            for size in [cols, cols + 3, cols - 1] {
                term.resize(TermSize::new(size, 4));
                for ch in ' '..='~' {
                    let range = Point::new(Line(0), Column(2))..=Point::new(Line(0), Column(2));
                    compare(&term, &ch.to_string(), Some(&range));
                }
                for text in ["界", "ſ", "ss", "𝄞"] { compare(&term, text, None); }
            }
        }
    }
}

#[test]
fn concealment_and_caps_match_the_dfa_even_when_fallback_is_late() {
    let mut body = "aA\x1b[8ma\x1b[0ma".repeat(4800);
    // The Unicode scalar forces fallback near the raw scan limit; the 20,000
    // budget includes both hidden hits and already-counted ASCII prefix hits.
    body.push('界');
    body.push_str(&"aA".repeat(550));
    let mut term = grid(80, 8, &body);
    term.scroll_display(Scroll::Top);
    let c = compare(&term, "a", None);
    assert!(c.capped);
    assert_eq!(c.matches.len(), CENSUS_KEEP);
    assert!(c.total > CENSUS_KEEP && c.total < CENSUS_SCAN);
    let beyond = Point::new(term.bottommost_line() - 6, Column(3));
    compare(&term, "a", Some(&(beyond..=beyond)));
    let first = c.matches[0].clone();
    assert_eq!(compare(&term, "A", Some(&first)).index, Some(0));
}

#[test]
fn mixed_wide_cell_boundary_and_folded_matches_keep_selection_and_order() {
    for prefix in ["", "012345", "0123456", "01234567", "0\r\n0123456"] {
        let term = grid(8, 3, &format!("{prefix}界s\x1b[8mK\x1b[0msſkK\r\n\x1b[8ms\x1b[0m世S"));
        for text in ["s", "k", " ", "0"] {
            let c = compare(&term, text, None);
            for (i, hit) in c.matches.iter().enumerate() {
                assert_eq!(compare(&term, text, Some(hit)).index, Some(i));
            }
        }
    }
}

#[test]
#[ignore = "optimized cold-census model timing; not a UI latency threshold"]
fn compare_cold_first_key_census() {
    use std::{hint::black_box, time::Instant};
    let mut term = grid(80, 24, "");
    let mut parser: Processor = Processor::new();
    for i in 0..2048 {
        let row = format!("{i:04} workers=16 build: refreshed local profile (stage {} of 8)\r\n", i % 8);
        parser.advance(&mut term, row.as_bytes());
    }
    let dense = grid(80, 24, &"xxXXxX".repeat(6000));
    let mixed = grid(80, 24, &"界中文 build SſK status: READY é\r\n".repeat(2048));
    for (label, term, text) in [
        ("sparse digits", &term, "7"), ("common letter", &term, "e"),
        ("punctuation", &term, ":"), ("dense capped", &dense, "x"), ("mixed early fallback", &mixed, "s"),
    ] {
        let mut re = RegexSearch::new(&literal_expression(text)).unwrap();
        let current = compare(term, text, None).matches[0].clone();
        let sample = |re: &mut RegexSearch, ascii| {
            let start = Instant::now();
            for _ in 0..8 {
                let c = census(black_box(term), re, Some(&current), ascii);
                black_box((c.matches, c.index, c.total, c.capped));
            }
            start.elapsed().as_secs_f64() * 1e6 / 8.
        };
        let (mut before, mut after) = (Vec::new(), Vec::new());
        for i in 0..9 {
            if i % 2 == 0 { before.push(sample(&mut re, None)); after.push(sample(&mut re, Some(text.as_bytes()[0]))); }
            else { after.push(sample(&mut re, Some(text.as_bytes()[0]))); before.push(sample(&mut re, None)); }
        }
        before.sort_by(f64::total_cmp);
        after.sort_by(f64::total_cmp);
        println!("{label}: DFA {:.3} µs, prefix {:.3} µs", before[4], after[4]);
    }
}
