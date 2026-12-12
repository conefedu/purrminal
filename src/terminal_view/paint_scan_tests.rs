//! Full-scan reference comparisons on real Alacritty cells (no displayed window).
use super::{Census, Hit, Palette, Query, snapshot_cells};
use alacritty_terminal::{
    event::VoidListener, grid::Scroll, index::{Column, Direction, Line, Point, Side},
    selection::{Selection, SelectionType}, term::{Term, test::TermSize},
    vte::ansi::{NamedColor, Processor},
};
use std::hint::black_box;
use std::time::Instant;

const PALETTE: Palette = Palette {
    foreground: 0xd0d2da, background: 0x16181d, cursor: 0xa8c7dc,
    ansi: [0x304050, 0xab2156, 0x18af78, 0xc1bec3, 0x537faf, 0xdb7aae, 0x4389a8, 0x91a0a9,
           0x405260, 0xdb5176, 0x48cf98, 0xe1dee3, 0x739fcf, 0xeb9abe, 0x63a9c8, 0xb1c0c9],
};

// Pre-row-mask implementation: an independent oracle for the visible
// secondary wash, including matches that start above the spill viewport.
pub(super) fn viewport_wash(
    census: Option<&Census>, active: Option<&alacritty_terminal::term::search::Match>,
    rows: usize, cols: usize, offset: i32,
) -> Vec<bool> {
    let Some(census) = census else { return Vec::new(); };
    let mut marks = vec![false; rows * cols];
    for m in census.in_lines(Line(-offset), Line(rows as i32 - 1 - offset)) {
        if active == Some(m) { continue; }
        for line in m.start().line.0..=m.end().line.0 {
            let row = line + offset;
            if row < 0 || row >= rows as i32 { continue; }
            let from = if line == m.start().line.0 { m.start().column.0 } else { 0 };
            let to = if line == m.end().line.0 { m.end().column.0 } else { cols - 1 };
            for col in from..=to.min(cols - 1) {
                marks[row as usize * cols + col] = true;
            }
        }
    }
    marks
}

fn check(term: &Term<VoidListener>, hit: Option<&Hit>, census: Option<&Census>, spill: (usize, usize)) {
    for focused in [true, false] {
        assert_eq!(
            snapshot_cells::<_, true>(term, &PALETTE, focused, hit, census, spill),
            snapshot_cells::<_, false>(term, &PALETTE, focused, hit, census, spill),
            "focus={focused}, spill={spill:?}"
        );
    }
}

fn feed(term: &mut Term<VoidListener>, bytes: &str) {
    Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new().advance(term, bytes.as_bytes());
}

#[test]
fn selecting_either_half_highlights_the_same_wide_glyph_as_copy() {
    let mut term = Term::new(Default::default(), &TermSize::new(8, 3), VoidListener);
    feed(&mut term, "A中B");
    for col in [1, 2] {
        let p = Point::new(Line(0), Column(col));
        let mut sel = Selection::new(SelectionType::Simple, p, Side::Left);
        sel.update(p, Side::Right);
        term.selection = Some(sel);
        assert_eq!(term.selection_to_string().as_deref(), Some("中"));
        let snap = snapshot_cells::<_, true>(&term, &PALETTE, false, None, None, (0, 0));
        let runs: Vec<_> = snap.bgs.iter().map(|b| (b.row, b.col, b.cols)).collect();
        assert_eq!(runs, vec![(0, 1, 2)], "selected column {col}");
        check(&term, None, None, (0, 0));
    }
}

#[test]
fn wide_selection_edges_are_row_local_even_in_scrollback_spill() {
    let mut term = Term::new(Default::default(), &TermSize::new(8, 3), VoidListener);
    feed(&mut term, "A中B\r\nabcd\r\nAB猫\r\nxyz");
    // Drag back up through a head, an ASCII cell and a trailing spacer.
    let mut sel = Selection::new(SelectionType::Block, Point::new(Line(1), Column(2)), Side::Right);
    sel.update(Point::new(Line(-1), Column(2)), Side::Left);
    term.selection = Some(sel);
    let snap = snapshot_cells::<_, true>(&term, &PALETTE, false, None, None, (1, 0));
    let runs: Vec<_> = snap.bgs.iter().map(|b| (b.row, b.col, b.cols)).collect();
    assert_eq!(runs, vec![(0, 1, 2), (1, 2, 1), (2, 2, 2)]);
    check(&term, None, None, (1, 0));
}

#[test]
fn selection_does_not_expand_orphans_wrap_padding_or_concealed_cells() {
    for (stream, col) in [
        ("A中B\x1b[1;3H\x1b[P", 1), // orphaned head, now next to B
        ("A中B\x1b[1;2H\x1b[P", 1), // orphaned spacer, now next to A
        ("ABCDEFG中", 7),           // wrap padding, not the next line's pair
        ("A\x1b[8m中\x1b[0mB", 2), // do not hint at concealed glyph widths
    ] {
        let mut term = Term::new(Default::default(), &TermSize::new(8, 3), VoidListener);
        feed(&mut term, stream);
        let p = Point::new(Line(0), Column(col));
        let mut sel = Selection::new(SelectionType::Simple, p, Side::Left);
        sel.update(p, Side::Right);
        term.selection = Some(sel);
        let snap = snapshot_cells::<_, true>(&term, &PALETTE, false, None, None, (0, 0));
        let runs: Vec<_> = snap.bgs.iter().map(|b| (b.row, b.col, b.cols)).collect();
        assert_eq!(runs, vec![(0, col, 1)], "{stream:?}");
        if stream.contains("\x1b[8m") {
            assert!(snap.batches.iter().all(|(_, b)| !b.text.contains('中')));
        }
    }
}

#[test]
fn blank_tail_never_erases_an_overlay_cursor_or_dynamic_background() {
    let mut term = Term::new(Default::default(), &TermSize::new(32, 6), VoidListener);
    feed(&mut term, "x\r\n\r\n猫e\u{301}\r\n\x1b[4;32H");
    check(&term, None, None, (0, 0));
    let snap = snapshot_cells::<_, true>(&term, &PALETTE, true, None, None, (0, 0));
    assert!(snap.bgs.iter().any(|r| (r.row,r.col,r.cols) == (3,31,1)));

    for ty in [SelectionType::Simple, SelectionType::Block, SelectionType::Lines] {
        let mut sel = Selection::new(ty, Point::new(Line(0), Column(5)), Side::Left);
        sel.update(Point::new(Line(3), Column(30)), Side::Right);
        term.selection = Some(sel);
        check(&term, None, None, (0, 0));
    }
    term.selection = None;
    let mut q = Query::default();
    q.update("猫");
    let stamp = crate::terminal_stamp::GridId::fresh().at(0);
    let (hit, census) = q.find_and_census_for_stamp(&mut term, None, Direction::Right, stamp);
    assert!(hit.hit().is_some());
    check(&term, hit.hit(), census.as_ref().and_then(|c| c.for_stamp(stamp)), (0, 0));

    feed(&mut term, "\x1b[?25l\x1b[2J\x1b]11;#182b3c\x07");
    assert!(term.renderable_content().colors[NamedColor::Background].is_some());
    check(&term, None, None, (0, 0));
    feed(&mut term, "\x1b]10;#314253\x07\x1b[H\x1b[1mZ\x1b[0m");
    check(&term, None, None, (0, 0));
    let text = snapshot_cells::<_, true>(&term, &PALETTE, false, None, None, (0, 0));
    assert!(text.batches.iter().any(|(_, b)| b.text == "Z" && b.bold && b.fg == 0x314253));
    let snap = snapshot_cells::<_, true>(&term, &PALETTE, false, None, None, (0, 0));
    assert_eq!(snap.bgs.len(), 6);
    assert!(snap.bgs.iter().all(|r| r.col == 0 && r.cols == 32));
}

#[test]
fn full_snapshots_agree_on_styles_selection_history_and_clipped_spill() {
    let mut term = Term::new(Default::default(), &TermSize::new(55, 12), VoidListener);
    let mut seed = 532; // fixed, for reproducibility
    let tokens = [" ", "    ", "x", "中", "e\u{301}", "░", "\x1b[0m", "\x1b[8m", "\x1b[4m",
        "\x1b[9m", "\x1b[7m", "\x1b[2;3m", "\x1b[1m", "\x1b[48;2;13;24;25m", "\x1b[48;5;17m",
        "\x1b[48;2;13;24;26m", "\x1b[49m", "\x1b[93m", "\t", "\x1b[K", "\x1b[3C"];
    for round in 0..64 {
        let mut stream = String::new();
        for _ in 0..4 {
            for _ in 0..22 {
                seed = (seed * 25173 + 13849) % 65536;
                stream.push_str(tokens[(seed as usize >> 4) % tokens.len()]);
            }
            stream.push_str("\x1b[0m\r\n");
        }
        feed(&mut term, &stream);
        term.scroll_display(Scroll::Bottom);
        check(&term, None, None, (0, 0));
        term.scroll_display(Scroll::Delta(2 + round % 7));
        check(&term, None, None, (2, 3));
        let mut sel = Selection::new(SelectionType::Block, Point::new(Line(-2), Column(12)), Side::Left);
        sel.update(Point::new(Line(3), Column(46)), Side::Right);
        term.selection = Some(sel);
        check(&term, None, None, (0, 2));
        term.selection = None;
    }
}

fn bench_fixture(kind: &str) -> Term<VoidListener> {
    let mut term = Term::new(Default::default(), &TermSize::new(120, 40), VoidListener);
    let mut stream = String::from("\x1b[?25l");
    for y in 1..=40 {
        stream.push_str(&format!("\x1b[{y};1H"));
        match kind {
            "shell" => {
                if y < 14 { stream.push_str(&format!("build /work  {:02}  ready", y)); }
            }
            "logs" => stream.push_str(&format!("\x1b[32mINFO\x1b[0m 12:59:{y:02}  cache hit for build item {}", 20*y)),
            "tui" => {
                stream.push_str(if y % 2 == 0 { "\x1b[48;5;237m" } else { "\x1b[48;5;239m" });
                stream.push_str("\x1b[2K cpu  ███████  ok  \x1b[0m");
            }
            "dense" => stream.push_str(&"abcdefgh".repeat(15)),
            _ => unreachable!(),
        }
    }
    feed(&mut term, &stream);
    term
}

#[test]
#[ignore = "opt-in CPU timing of viewport snapshot only, no window, shaping, GPU or lock contention"]
fn compare_viewport_snapshots() {
    fn us_per_frame<const FAST: bool>(term: &Term<VoidListener>) -> f64 {
        let start = Instant::now();
        let reps = 256;
        for _ in 0..reps {
            black_box(snapshot_cells::<_, FAST>(black_box(term), black_box(&PALETTE), false, None, None, (0, 0)));
        }
        start.elapsed().as_secs_f64() * 1e6 / f64::from(reps)
    }
    for kind in ["shell", "logs", "tui", "dense"] {
        let term = bench_fixture(kind);
        check(&term, None, None, (0, 0));
        let (mut full, mut fast) = (Vec::new(), Vec::new());
        for i in 0..9 {
            if i % 2 == 0 {
                full.push(us_per_frame::<false>(&term));
                fast.push(us_per_frame::<true>(&term));
            } else {
                fast.push(us_per_frame::<true>(&term));
                full.push(us_per_frame::<false>(&term));
            }
        }
        full.sort_by(f64::total_cmp);
        fast.sort_by(f64::total_cmp);
        println!("120x40 {kind}: full {:.2} us/frame, optimized {:.2} us/frame", full[4], fast[4]);
    }
}

fn selected(term: &mut Term<VoidListener>, literal: &str) -> (Hit, Census) {
    let stamp = crate::terminal_stamp::GridId::fresh().at(1);
    let mut q = Query::default();
    q.update(literal);
    let (state, census) = q.find_and_census_for_stamp(term, None, Direction::Right, stamp);
    (state.hit().expect("fixture has a current hit").clone(),
        census.unwrap().for_stamp(stamp).unwrap().clone())
}

#[test]
fn find_washes_preserve_wrapped_blank_endpoints_selection_spill_and_osc11() {
    let mut term = Term::new(Default::default(), &TermSize::new(12, 6), VoidListener);
    feed(&mut term, &"history\r\n".repeat(15));
    // The x is in the final column. The match wraps to a wide glyph and
    // a plain space that trimming would otherwise drop after that glyph.
    feed(&mut term, "\x1b[2J\x1b[1;12Hx猫 \x1b[3;12Hx猫 \x1b[5;12Hx猫 \x1b[6;12H");
    let (hit, census) = selected(&mut term, "x猫 ");
    assert_eq!(census.total, 3);
    term.scroll_display(Scroll::Bottom);
    let spans: Vec<_> = census.in_lines(Line(0), Line(5)).collect();
    assert_eq!(spans.len(), 3);
    assert!(spans.iter().all(|m| m.start().line < m.end().line && m.end().column == Column(2)));
    let snap = snapshot_cells::<_, true>(&term, &PALETTE, false, Some(&hit), Some(&census), (0, 0));
    for m in spans {
        let bg = if hit.validated_range(&term) == Some(m) { super::hsla(0xf6bd65) }
            else { super::hsla(super::blend(0xf6bd65, PALETTE.background, 0.30)) };
        assert!(snap.bgs.iter().any(|r| r.row as i32 == m.end().line.0 && r.col == 0 && r.cols == 3 && r.color == bg));
    }
    for dynamic in [false, true] {
        if dynamic { feed(&mut term, "\x1b]11;#151d27\x07"); }
        for offset in 0..=9 {
            term.scroll_display(Scroll::Bottom);
            term.scroll_display(Scroll::Delta(offset));
            for selected in [false, true] {
                term.selection = selected.then(|| {
                    let mut s = Selection::new(SelectionType::Block, Point::new(Line(-1), Column(1)), Side::Left);
                    s.update(Point::new(Line(4), Column(8)), Side::Right);
                    s
                });
                for spill in [(0, 0), (2, 0), (0, 3), (7, 7)] {
                    for (primary, others) in [(Some(&hit), Some(&census)), (None, Some(&census)), (Some(&hit), None)] {
                        check(&term, primary, others, spill);
                    }
                }
            }
        }
    }
}

fn find_fixture(kind: &str) -> (Term<VoidListener>, Hit, Census) {
    let mut term = Term::new(Default::default(), &TermSize::new(120, 40), VoidListener);
    feed(&mut term, &"tag in earlier output\r\n".repeat(150));
    let mut stream = String::from("\x1b[?25l\x1b[2J\x1b[H");
    for y in 1..=40 {
        stream.push_str(&format!("\x1b[{y};1H"));
        match kind {
            "dense" => stream.push_str(&"tag item ".repeat(13)),
            "sparse" if y == 5 || y == 34 => stream.push_str("tag ... tag"),
            "offscreen" | "sparse" if y < 12 => stream.push_str("building..."),
            _ => (),
        }
    }
    feed(&mut term, &stream);
    let (hit, census) = selected(&mut term, "tag");
    term.scroll_display(Scroll::Bottom);
    let visible = census.in_lines(Line(0), Line(39)).count();
    assert_eq!(visible, match kind { "dense" => 520, "sparse" => 4, _ => 0 });
    (term, hit, census)
}

#[test]
fn active_find_full_snapshots_agree_for_sparse_dense_and_offscreen_matches() {
    for kind in ["offscreen", "sparse", "dense"] {
        let (term, hit, census) = find_fixture(kind);
        check(&term, Some(&hit), Some(&census), (0, 0));
        // Compare also to the previous *optimized* painter with active find.
        assert_eq!(super::snapshot_cells_with::<_, true, false>(&term, &PALETTE, false, Some(&hit), Some(&census), (0, 0)),
            snapshot_cells::<_, true>(&term, &PALETTE, false, Some(&hit), Some(&census), (0, 0)));
    }
}

#[test]
#[ignore = "opt-in find snapshot CPU timing; excludes search, shaping, drawing and locks"]
fn compare_find_viewport_snapshots() {
    fn per_snapshot<const ROW: bool>(term: &Term<VoidListener>, hit: &Hit, census: &Census) -> f64 {
        let reps = 192;
        let start = Instant::now();
        for _ in 0..reps {
            black_box(super::snapshot_cells_with::<_, true, ROW>(black_box(term), &PALETTE, false,
                Some(black_box(hit)), Some(black_box(census)), (0, 0)));
        }
        start.elapsed().as_secs_f64() * 1e6 / f64::from(reps)
    }
    for kind in ["offscreen", "sparse", "dense"] {
        let (term, hit, census) = find_fixture(kind);
        let mut before = Vec::new();
        let mut after = Vec::new();
        for i in 0..9 {
            if i % 2 == 0 {
                before.push(per_snapshot::<false>(&term, &hit, &census));
                after.push(per_snapshot::<true>(&term, &hit, &census));
            } else {
                after.push(per_snapshot::<true>(&term, &hit, &census));
                before.push(per_snapshot::<false>(&term, &hit, &census));
            }
        }
        before.sort_by(f64::total_cmp);
        after.sort_by(f64::total_cmp);
        println!("find snapshot 120x40 {kind}: previous {:.2} us, row-limited {:.2} us", before[4], after[4]);
    }
}
