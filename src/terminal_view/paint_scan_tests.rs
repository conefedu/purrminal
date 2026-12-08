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
