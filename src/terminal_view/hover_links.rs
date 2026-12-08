//! Only the last pointer row is indexed. Snapshot it under the PTY lock, but
//! scan the text after unlocking. Clicks and paints validate against the same
//! grid identity/content revision as Find, plus the viewport's scroll offset.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::{Term, cell::Flags};
use crate::links::{Link, detect};
use crate::terminal_stamp::ContentStamp;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct RowKey {
    content: ContentStamp,
    offset: usize,
    row: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Mark {
    key: RowKey,
    pub(super) start: usize,
    pub(super) end: usize,
}

impl Mark {
    pub(super) fn row(self) -> usize { self.key.row }

    pub(super) fn current(self, content: ContentStamp, offset: usize) -> bool {
        self.key.content == content && self.key.offset == offset
    }
}

pub(super) struct Hit<'a> {
    pub(super) mark: Mark,
    pub(super) target: &'a str,
}

struct RowText {
    text: String,
    // Scalar starts, plus the exclusive column just after the last cell.
    columns: Vec<usize>,
    // A rare, over-budget combining cluster is a barrier, not a safe place
    // to crop a target. Unrelated tokens on the row remain available.
    omitted: Vec<usize>,
}

enum Source {
    Miss,
    Cached(RowKey),
    Fresh(RowKey, RowText),
}

pub(super) struct Lookup {
    col: usize,
    source: Source,
}

#[derive(Default)]
pub(super) struct RowCache {
    index: Option<(RowKey, Vec<Link>)>,
}

impl RowCache {
    /// The caller holds the grid lock while sampling a row. No scanner, full
    /// row copy or link-target allocation on a cache hit (including a miss).
    pub(super) fn sample<T>(&self, term: &Term<T>, content: ContentStamp, row: usize, col: usize) -> Lookup {
        let grid = term.grid();
        if row >= grid.screen_lines() || col >= grid.columns() {
            return Lookup { col, source: Source::Miss };
        }
        let key = RowKey { content, offset: grid.display_offset(), row };
        if self.index.as_ref().is_some_and(|(k, _)| *k == key) {
            return Lookup { col, source: Source::Cached(key) };
        }
        let line = &grid[Line(row as i32 - key.offset as i32)];
        let pointed = &line[Column(col)];
        let spacer = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
        if pointed.flags.intersects(Flags::HIDDEN | Flags::LEADING_WIDE_CHAR_SPACER)
            || (!pointed.flags.contains(Flags::WIDE_CHAR_SPACER)
                && (pointed.c == '\0' || pointed.c.is_whitespace()))
        {
            return Lookup { col, source: Source::Miss };
        }
        let mut text = String::with_capacity(grid.columns());
        let mut columns = Vec::with_capacity(grid.columns() + 1);
        let mut omitted = Vec::new();
        for column in 0..grid.columns() {
            let cell = &line[Column(column)];
            // Only a real trailing half belongs to the preceding glyph. A
            // wrap placeholder or an orphan spacer is a separator, not a
            // bridge between tokens. The final sentinel includes a wide
            // glyph that ends flush with the right edge.
            if column != 0 && cell.flags.contains(Flags::WIDE_CHAR_SPACER)
                && !cell.flags.intersects(Flags::LEADING_WIDE_CHAR_SPACER | Flags::HIDDEN)
                && line[Column(column - 1)].flags.contains(Flags::WIDE_CHAR)
            {
                continue;
            }
            columns.push(column);
            if cell.flags.intersects(Flags::HIDDEN | spacer) || cell.c == '\0' {
                text.push(' ');
            } else {
                text.push(cell.c);
                if let Some(extras) = cell.zerowidth() {
                    // Bound work per cell while holding the PTY lock.
                    // Reject targets touching omitted text rather than
                    // copying an unbounded cluster or opening a fragment.
                    if extras.len() > 32 {
                        text.pop();
                        text.push(' ');
                        omitted.push(columns.len() - 1);
                    } else {
                        text.extend(extras.iter().copied());
                        columns.extend(std::iter::repeat_n(column, extras.len()));
                    }
                }
            }
        }
        columns.push(grid.columns());
        Lookup { col, source: Source::Fresh(key, RowText { text, columns, omitted }) }
    }

    /// Scan a fresh row outside the lock, then locate the first possible span.
    /// Mouse moves only borrow the target; actual open/copy actions own it.
    pub(super) fn resolve(&mut self, lookup: Lookup) -> Option<Hit<'_>> {
        let key = match lookup.source {
            Source::Miss => {
                self.index = None;
                return None;
            }
            Source::Cached(key) => key,
            Source::Fresh(key, RowText { text, columns, omitted }) => {
                let mut links = detect(&text);
                links.retain_mut(|link| {
                    // A path that ends halfway through a combining cluster
                    // is not the path drawn on screen. Never open a fragment.
                    if (link.start > 0 && columns[link.start - 1] == columns[link.start])
                        || columns[link.end - 1] == columns[link.end]
                        || omitted.binary_search(&link.end).is_ok()
                        || link.start.checked_sub(1).is_some_and(|i| omitted.binary_search(&i).is_ok())
                    { return false; }
                    link.start = columns[link.start];
                    link.end = columns[link.end];
                    true
                });
                self.index = Some((key, links));
                key
            }
        };
        let (current, links) = self.index.as_ref()?;
        if *current != key { return None; }
        let pos = links.partition_point(|link| link.end <= lookup.col);
        links.get(pos).filter(|link| link.start <= lookup.col).map(|link| Hit {
            mark: Mark { key, start: link.start, end: link.end },
            target: &link.target,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal_stamp::GridId;
    use alacritty_terminal::{
        event::VoidListener, grid::Scroll, term::test::TermSize, vte::ansi::Processor,
    };

    fn grid(cols: usize, rows: usize, bytes: &str) -> Term<VoidListener> {
        let mut term = Term::new(Default::default(), &TermSize::new(cols, rows), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, bytes.as_bytes());
        term
    }

    fn lookup<'a>(cache: &'a mut RowCache, term: &Term<VoidListener>, stamp: ContentStamp,
        row: usize, col: usize) -> Option<Hit<'a>>
    {
        let sample = cache.sample(term, stamp, row, col);
        cache.resolve(sample)
    }

    #[test]
    fn concealed_cells_are_neither_hit_targets_nor_part_of_target_text() {
        let term = grid(48, 2, "ok \x1b[8mhttps://hidden.test/秘\x1b[28m ./visible ");
        let mut cache = RowCache::default();
        let stamp = GridId::fresh().at(1);
        assert!(lookup(&mut cache, &term, stamp, 0, 5).is_none());
        assert!(cache.index.is_none());
        let hits: Vec<_> = (0..48).filter_map(|c| lookup(&mut cache, &term, stamp, 0, c)
            .map(|hit| (c, hit.target.to_owned()))).collect();
        assert_eq!(hits.len(), "./visible".len());
        assert!(hits.iter().all(|(_, t)| t == "./visible"));
        assert_eq!(cache.index.unwrap().1.len(), 1);
    }

    #[test]
    fn spans_include_final_wide_half_and_exact_visible_combining_text() {
        let stamp = GridId::fresh().at(1);
        let mut cache = RowCache::default();
        let term = grid(8, 2, " ./目录猫");
        for col in 1..7 {
            let hit = lookup(&mut cache, &term, stamp, 0, col).unwrap();
            assert_eq!((hit.mark.start, hit.mark.end, hit.target), (1, 7, "./目录"));
        }
        assert!(lookup(&mut cache, &term, stamp, 0, 0).is_none());
        // The leading wide placeholder on line 0 is not clickable.
        assert!(lookup(&mut cache, &term, stamp, 0, 7).is_none());
        for (text, cols) in [("./目录猫", 8), ("https://e\u{301}.io", 12)] {
            let term = grid(cols, 1, text);
            let stamp = GridId::fresh().at(1);
            for col in 0..cols {
                let hit = lookup(&mut cache, &term, stamp, 0, col).unwrap();
                assert_eq!((hit.mark.start, hit.mark.end, hit.target), (0, cols, text));
            }
            assert!(lookup(&mut cache, &term, stamp, 0, cols).is_none());
        }
        let term = grid(20, 1, "./e\u{301} /other");
        let stamp = GridId::fresh().at(1);
        assert!(lookup(&mut cache, &term, stamp, 0, 1).is_none(), "not a partial path");
        assert_eq!(lookup(&mut cache, &term, stamp, 0, 5).unwrap().target, "/other");
        let large = grid(80, 1, &format!("https://example.test/e{}x ./other", "\u{301}".repeat(33)));
        let stamp = GridId::fresh().at(1);
        assert!(lookup(&mut cache, &large, stamp, 0, 3).is_none());
        assert_eq!(lookup(&mut cache, &large, stamp, 0, 27).unwrap().target, "./other");
    }

    #[test]
    fn row_cache_and_paint_mark_require_exact_revision_grid_and_viewport() {
        let id = GridId::fresh();
        let mut term = grid(16, 2, "./old\r\n./middle\r\n./last");
        let mut cache = RowCache::default();
        let hit = lookup(&mut cache, &term, id.at(1), 0, 2).unwrap();
        assert_eq!(hit.target, "./middle");
        let mark = hit.mark;
        assert_eq!(mark.row(), 0);
        assert!(mark.current(id.at(1), 0));
        assert!(matches!(cache.sample(&term, id.at(1), 0, 4).source, Source::Cached(_)));
        assert!(lookup(&mut cache, &term, id.at(1), 2, 2).is_none());
        term.scroll_display(Scroll::Delta(1));
        assert!(!mark.current(id.at(1), term.grid().display_offset()));
        assert_eq!(lookup(&mut cache, &term, id.at(1), 0, 2).unwrap().target, "./old");
        assert_eq!(lookup(&mut cache, &term, id.at(1), 1, 2).unwrap().target, "./middle");
        term.scroll_display(Scroll::Bottom);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, b"\x1b[1;1H\x1b[2Kempty");
        assert!(!mark.current(id.at(2), 0));
        assert!(lookup(&mut cache, &term, id.at(2), 0, 2).is_none());
        let other = grid(16, 2, "./other");
        let other_stamp = GridId::fresh().at(2);
        assert!(!mark.current(other_stamp, 0));
        assert_eq!(lookup(&mut cache, &other, other_stamp, 0, 2).unwrap().target, "./other");
    }

    // Baseline projection/scanner for ordinary visible rows, not an oracle
    // for the corrected concealed, combining-cluster or final-wide cases.
    fn prior(term: &Term<VoidListener>, row: usize, col: usize) -> Option<(usize, usize, String)> {
        let g = term.grid();
        let mut text = String::new();
        let mut cols = Vec::new();
        let line = &g[Line(row as i32 - g.display_offset() as i32)];
        for c in 0..g.columns() {
            let cell = &line[Column(c)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) { continue; }
            text.push(if cell.c == '\0' { ' ' } else { cell.c });
            cols.push(c);
        }
        detect(&text).into_iter().find_map(|link| {
            let start = cols[link.start];
            let end = cols.get(link.end).copied().unwrap_or_else(|| cols.last().unwrap() + 1);
            (start..end).contains(&col).then_some((start, end, link.target))
        })
    }

    fn workload() -> Term<VoidListener> {
        grid(120, 6, &[
            "ordinary output with no links",
            "see https://example.test/search?q=alpha and (../target/notes:10:3).",
            "文档 https://例.test/甲 plus /tmp/报告:12 and ./beta",
            "(sftp://alice@host/one) ~/project/one.md (mailto:alias@test) https://example.test/z",
            "42.0 ratio 3/4 and/or a::b join / --",
            "references: ./left ./middle ./right, all visible",
        ].join("\r\n"))
    }

    #[test]
    fn every_ordinary_cell_matches_uncached_hit_testing_even_after_row_eviction() {
        let term = workload();
        let stamp = GridId::fresh().at(1);
        let mut cache = RowCache::default();
        for row in [0, 1, 2, 3, 4, 5, 3, 2, 0] {
            for col in (0..120).rev() {
                let expected = prior(&term, row, col);
                let seen = lookup(&mut cache, &term, stamp, row, col)
                    .map(|hit| (hit.mark.start, hit.mark.end, hit.target.to_owned()));
                assert_eq!(seen, expected, "row {row}, col {col}");
            }
        }
    }

    #[test]
    #[ignore = "timing workload; run optimized and with --nocapture"]
    fn compare_pointer_sweeps() {
        use std::hint::black_box;
        use std::time::Instant;
        let term = workload();
        let stamp = GridId::fresh().at(1);
        fn samples_cached(term: &Term<VoidListener>, stamp: ContentStamp, n: usize) -> usize {
            let mut sum = 0;
            let mut cache = RowCache::default();
            for _ in 0..n {
                for row in 0..6 { for col in 0..120 {
                    if let Some(hit) = lookup(&mut cache, black_box(term), stamp, row, black_box(col)) {
                        sum += black_box(hit.target).len() + hit.mark.end - hit.mark.start;
                    }
                }}
            }
            sum
        }
        fn samples_prior(term: &Term<VoidListener>, n: usize) -> usize {
            let mut sum = 0;
            for _ in 0..n {
                for row in 0..6 { for col in 0..120 {
                    if let Some((start, end, target)) = prior(black_box(term), row, black_box(col)) {
                        sum += black_box(target).len() + end - start;
                    }
                }}
            }
            sum
        }
        assert_eq!(samples_prior(&term, 1), samples_cached(&term, stamp, 1));
        const N: usize = 50;
        let mut times = [Vec::new(), Vec::new()];
        for round in 0..7 {
            for mode in [round % 2, (round + 1) % 2] {
                let start = Instant::now();
                let sum = if mode == 0 { samples_prior(&term, N) } else { samples_cached(&term, stamp, N) };
                black_box(sum);
                times[mode].push(start.elapsed().as_nanos() as f64 / (N * 6 * 120) as f64);
            }
        }
        for t in &mut times { t.sort_by(f64::total_cmp); }
        eprintln!("six 120-column Alacritty rows, pointer sweeps; median ns/lookup prior={:.1} row_cache={:.1}", times[0][3], times[1][3]);
    }
}
