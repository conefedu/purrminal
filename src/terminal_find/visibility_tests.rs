//! Compare the row-slice visibility guard with the old cell-by-cell walk.
use super::*;
use alacritty_terminal::{event::VoidListener, term::test::TermSize, vte::ansi::Processor};

fn scalar<T>(term: &Term<T>, hit: &Match) -> bool {
    let mut point = *hit.start();
    if hit.is_empty() || point.line < term.topmost_line() || hit.end().line > term.bottommost_line()
        || point.column >= term.columns() || hit.end().column >= term.columns()
    { return false; }
    loop {
        if term.grid()[point.line][point.column].flags.contains(Flags::HIDDEN) { return false; }
        if point == *hit.end() { return true; }
        point = point.add(term, Boundary::None, 1);
    }
}

#[test]
fn visibility_agrees_at_every_endpoint_across_history_and_screen() {
    let mut term = Term::new(Default::default(), &TermSize::new(9, 3), VoidListener);
    let mut parser: Processor = Processor::new();
    parser.advance(&mut term, "012345678界e\u{301}\r\na\r\nb\r\nc\r\n".as_bytes());
    let (first, last, cols) = (term.topmost_line().0, term.bottommost_line().0, term.columns());
    assert!(first < 0);
    let points: Vec<_> = (first - 1..=last + 1)
        .flat_map(|line| (0..=cols).map(move |col| Point::new(Line(line), Column(col)))).collect();
    for phase in 0..5 {
        for line in first..=last {
            for col in 0..cols {
                let i = (line - first) as usize * cols + col;
                let hidden = match phase {
                    0 => false, 1 => col == 0, 2 => col == cols - 1, 3 => i % 7 == 2, _ => true,
                };
                term.grid_mut()[Line(line)][Column(col)].flags.set(Flags::HIDDEN, hidden);
            }
        }
        for &a in &points {
            for &b in &points {
                let span = a..=b;
                assert_eq!(visible_match(&term, &span), scalar(&term, &span), "{phase}: {span:?}");
            }
        }
    }
}

#[test]
#[ignore = "optimized CPU timing of find visibility checks only"]
fn compare_find_visibility_walks() {
    use std::{hint::black_box, time::Instant};
    let mut term = Term::new(Default::default(), &TermSize::new(80, 24), VoidListener);
    let mut parser: Processor = Processor::new();
    parser.advance(&mut term, "0123456789".repeat(8 * 120).as_bytes());
    // Some spans reject early. Use exactly the same real grid and input
    // coordinates on both paths; initial regex search/paint are not measured.
    for line in (term.topmost_line().0..=term.bottommost_line().0).step_by(7) {
        term.grid_mut()[Line(line)][Column(27)].flags.insert(Flags::HIDDEN);
    }
    for n in [1, 4, 64, 200] {
        let spans: Vec<_> = (0..512usize).map(|i| {
            let p = Point::new(term.topmost_line() + (i % 110) as i32, Column(i * 13 % 80));
            p..=p.add(&term, Boundary::None, n - 1)
        }).collect();
        let expected = spans.iter().filter(|m| scalar(&term, m)).count();
        assert_eq!(spans.iter().filter(|m| visible_match(&term, m)).count(), expected);
        fn sample<const ROWS: bool>(term: &Term<VoidListener>, spans: &[Match], expected: usize) -> f64 {
            let started = Instant::now();
            for _ in 0..64 {
                let matches = black_box(spans).iter().filter(|m| {
                    if ROWS { visible_match(black_box(term), m) } else { scalar(black_box(term), m) }
                }).count();
                assert_eq!(black_box(matches), expected);
            }
            started.elapsed().as_nanos() as f64 / (64 * spans.len()) as f64
        }
        let (mut before, mut after) = (Vec::new(), Vec::new());
        for trial in 0..9 {
            if trial % 2 == 0 {
                before.push(sample::<false>(&term, &spans, expected));
                after.push(sample::<true>(&term, &spans, expected));
            } else {
                after.push(sample::<true>(&term, &spans, expected));
                before.push(sample::<false>(&term, &spans, expected));
            }
        }
        before.sort_by(f64::total_cmp);
        after.sort_by(f64::total_cmp);
        println!("{n} cells, {expected}/512 visible: scalar {:.2} ns, rows {:.2} ns", before[4], after[4]);
    }
}
