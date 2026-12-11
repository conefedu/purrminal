//! Literal find over one terminal grid, never over another tab or external state.
use std::sync::Arc;

use alacritty_terminal::{
    grid::{Dimensions, Scroll},
    index::{Boundary, Column, Direction, Line, Point},
    term::{Term, cell::Flags, search::{Match, RegexIter, RegexSearch}},
    event::EventListener,
};

use crate::terminal_stamp::ContentStamp;

#[cfg(test)]
use crate::terminal_stamp::GridId;

const MAX_QUERY_BYTES: usize = 256;

#[derive(Clone, Debug, Default)]
pub(crate) enum ResultState {
    #[default]
    Idle,
    NoMatch,
    Updated,
    TooLong,
    Unavailable,
    Match(Hit),
}

impl ResultState {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Idle => "Type to search",
            Self::NoMatch => "No matches",
            Self::Updated => "Output changed · Enter to refresh",
            Self::TooLong => "Limit: 256 bytes",
            Self::Unavailable => "Search unavailable · Try another query",
            Self::Match(_) => "Match found",
        }
    }

    pub fn hit(&self) -> Option<&Hit> {
        match self { Self::Match(hit) => Some(hit), _ => None }
    }

    pub fn invalidate(&mut self) -> bool {
        self.invalidate_if(|| true)
    }

    pub fn invalidate_if(&mut self, changed: impl FnOnce() -> bool) -> bool {
        if matches!(self, Self::Match(_) | Self::NoMatch) && changed() {
            *self = Self::Updated;
            true
        } else { false }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Hit {
    span: Match,
    text: String,
    geometry: (usize, usize),
}

impl Hit {
    /// This guard is only for painting. Navigation still needs the retained
    /// anchor, and a partially visible hit needs validation of its whole span.
    pub fn validated_paint_range<'a, T>(
        &'a self, term: &Term<T>, first: Line, last: Line,
    ) -> Option<&'a Match> {
        if self.span.end().line < first || self.span.start().line > last {
            return None;
        }
        self.validated_range(term)
    }

    pub fn validated_range<'a, T>(&'a self, term: &Term<T>) -> Option<&'a Match> {
        if self.geometry != (term.columns(), term.screen_lines())
            || self.span.start().line < term.topmost_line()
            || self.span.end().line > term.bottommost_line()
            || !visible_match(term, &self.span)
            || self.text != term.bounds_to_string(*self.span.start(), *self.span.end())
        {
            return None;
        }
        Some(&self.span)
    }
}

fn literal_expression(query: &str) -> String {
    let mut pattern = String::from("(?i)");
    for ch in query.chars() {
        if "\\.^$|?*+()[]{}".contains(ch) {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    pattern
}

fn visible_match<T>(term: &Term<T>, hit: &Match) -> bool {
    let (start, end) = (*hit.start(), *hit.end());
    let cols = term.columns();
    if hit.is_empty() || start.line < term.topmost_line() || end.line > term.bottommost_line()
        || start.column.0 >= cols || end.column.0 >= cols
    { return false; }

    // A one-cell hit is common while the first search character is typed.
    if start == end { return !term.grid()[start.line][start.column].flags.contains(Flags::HIDDEN); }

    // A wrapped hit is contiguous within each physical grid row. Look up
    // each row once instead of normalizing a circular Point after every cell.
    (start.line.0..=end.line.0).all(|line| {
        let from = if line == start.line.0 { start.column.0 } else { 0 };
        let until = if line == end.line.0 { end.column.0 + 1 } else { cols };
        term.grid()[Line(line)][Column(from)..Column(until)]
            .iter().all(|cell| !cell.flags.contains(Flags::HIDDEN))
    })
}

fn search_visible<T>(term: &Term<T>, re: &mut RegexSearch, origin: Point, dir: Direction) -> Option<Match> {
    let side = dir.opposite();
    let hit = if term.expand_wide(origin, dir) == origin {
        term.search_next(re, origin, dir, side, None)?
    } else {
        // search_next expands its cursor to the far edge of a wide glyph.
        // Compare that edge first, without admitting a hit that straddles
        // the requested inclusive boundary (it may overlap the prior hit).
        let hit = term.search_next(re, origin, dir, dir, None)?;
        if (dir == Direction::Right && *hit.start() < origin && *hit.end() >= origin)
            || (dir == Direction::Left && *hit.end() > origin && *hit.start() <= origin)
        {
            term.search_next(re, origin, dir, side, None)?
        } else {
            hit
        }
    };
    if visible_match(term, &hit) { return Some(hit); }

    // Skip concealed cells without repeatedly scanning the whole buffer for
    // each hidden match. This rare fallback uses a single bounded sweep.
    let top = Point::new(term.topmost_line(), Column(0));
    let bottom = Point::new(term.bottommost_line(), term.last_column());
    let (start, end) = if dir == Direction::Right { (top, bottom) } else { (bottom, top) };
    let mut wrap = None;
    for hit in RegexIter::new(start, end, dir, term, re) {
        // The pinned iterator steps from the wide-expanded match end. At the
        // physical edge this can skip its exact endpoint and circle the grid.
        // Process this match first, then stop before any such circular step.
        let last = *hit.end();
        if visible_match(term, &hit) {
            let beyond = if dir == Direction::Right { *hit.start() >= origin } else { last <= origin };
            if beyond { return Some(hit); }
            if wrap.is_none() { wrap = Some(hit); }
        }
        if last == end { break; }
        if last.line >= top.line && last.line <= bottom.line && last.column <= bottom.column {
            let cursor = term.expand_wide(last, dir);
            if (dir == Direction::Right && cursor >= end) || (dir == Direction::Left && cursor <= end) {
                break;
            }
        }
    }
    wrap
}

/// One prepared literal for the open, pane-bound find bar. No cell content
/// is cached. A miss is tied to its origin; the highlight census only contains
/// absolute coordinates and can be shared across viewport/navigation changes.
#[derive(Default)]
pub(crate) struct Query {
    text: String,
    prepared: Prepared,
    last_miss: Option<MissKey>,
    last_census: Option<StampedCensus>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct MissKey {
    stamp: ContentStamp,
    offset: usize,
    direction: Direction,
}

#[derive(Default)]
enum Prepared {
    #[default]
    Idle,
    Invalid,
    Uncompiled,
    Ready(Box<RegexSearch>),
}

impl Query {
    /// Compile before taking the terminal lock, so the PTY can keep applying output.
    pub fn update(&mut self, text: &str) {
        if self.text == text { return; }
        self.last_miss = None;
        self.last_census = None;
        self.text.clear();
        self.text.push_str(text);
        self.prepared = if text.is_empty() {
            Prepared::Idle
        } else if text.len() > MAX_QUERY_BYTES || text.chars().any(char::is_control) {
            Prepared::Invalid
        } else {
            match RegexSearch::new(&literal_expression(text)) {
                Ok(search) => Prepared::Ready(Box::new(search)),
                Err(_) => Prepared::Uncompiled,
            }
        };
    }

    /// These outcomes need neither terminal contents nor a grid revision.
    pub fn without_grid(&self) -> Option<ResultState> {
        match self.prepared {
            Prepared::Idle => Some(ResultState::Idle),
            Prepared::Invalid => Some(ResultState::TooLong),
            Prepared::Uncompiled => Some(ResultState::Unavailable),
            Prepared::Ready(_) => None,
        }
    }

    /// Read the stamp and search the grid under the same lock. A pane can
    /// retain this query across session replacement; the grid ID cannot.
    /// Navigation from a previous hit never reuses the viewport-based cache.
    pub fn find_for_stamp<T: EventListener>(
        &mut self, term: &mut Term<T>, previous: Option<&Hit>, direction: Direction, stamp: ContentStamp,
    ) -> ResultState {
        if let Some(result) = self.without_grid() { return result; }
        let key = previous.is_none().then(|| MissKey {
            stamp, offset: term.grid().display_offset(), direction,
        });
        if key.is_some() && self.last_miss == key {
            return ResultState::NoMatch;
        }
        let result = self.find(term, previous, direction);
        self.last_miss = if matches!(result, ResultState::NoMatch) { key } else { None };
        result
    }

    fn find<T: EventListener>(
        &mut self, term: &mut Term<T>, previous: Option<&Hit>, direction: Direction,
    ) -> ResultState {
        let Prepared::Ready(pattern) = &mut self.prepared else {
            return self.without_grid().expect("non-ready query has a status");
        };
        find_prepared(term, pattern, previous, direction)
    }
}

fn find_prepared<T: EventListener>(
    term: &mut Term<T>, pattern: &mut RegexSearch, previous: Option<&Hit>, direction: Direction,
) -> ResultState {
    let top = Line(-(term.grid().display_offset() as i32));
    let origin = match (previous.and_then(|p| p.validated_range(term)), direction) {
        (Some(hit), Direction::Right) => hit.end().add(term, Boundary::None, 1),
        (Some(hit), Direction::Left) => hit.start().sub(term, Boundary::None, 1),
        (None, Direction::Right) => Point::new(top, Column(0)),
        (None, Direction::Left) => Point::new(top + (term.screen_lines() - 1), term.last_column()),
    };
    let Some(span) = search_visible(term, pattern, origin, direction) else {
        return ResultState::NoMatch;
    };
    // Bring history results into view, away from the floating find bar.
    let margin = (term.screen_lines() / 3) as i32;
    let offset = term.grid().display_offset() as i32;
    term.scroll_display(Scroll::Delta(margin - span.start().line.0 - offset));
    term.scroll_to_point(*span.start());
    ResultState::Match(Hit {
        text: term.bounds_to_string(*span.start(), *span.end()),
        geometry: (term.columns(), term.screen_lines()),
        span,
    })
}

/// Every visible match of the prepared query across the whole buffer, for the
/// "n / total" counter and the faint all-match highlights. Bounded so a huge
/// scrollback can never stall a keystroke.
pub(crate) const CENSUS_KEEP: usize = 4096;
const CENSUS_SCAN: usize = 20_000;

#[derive(Clone, Debug)]
pub(crate) struct Census {
    /// Up to [`CENSUS_KEEP`] matches in buffer order (absolute lines). A query
    /// and its paint snapshot share this allocation, not the selected index.
    matches: Arc<[Match]>,
    pub total: usize,
    /// The scan stopped early; `total` is a lower bound.
    pub capped: bool,
    /// Ordinal in the scanned visible matches, possibly beyond the retained prefix.
    pub index: Option<usize>,
}

/// Match coordinates belong to the exact grid contents scanned, not to a
/// particular viewport or to the delivery of the next UI wakeup.
#[derive(Clone)]
pub(crate) struct StampedCensus {
    stamp: ContentStamp,
    census: Census,
}

impl StampedCensus {
    pub fn for_stamp(&self, stamp: ContentStamp) -> Option<&Census> {
        (self.stamp == stamp).then_some(&self.census)
    }

    pub fn label(&self) -> String { self.census.label() }
}

impl Census {
    /// Reuse the same forward census even when navigating backwards. Reverse
    /// search can select an overlapping span not present in the forward scan.
    fn retarget(&mut self, hit: &Match) -> bool {
        let index = self.matches.binary_search_by(|m| m.start().cmp(hit.start()))
            .ok().filter(|&i| self.matches[i] == *hit);
        if index.is_none() && self.total > self.matches.len() {
            // Some counted spans were not retained. Never guess their ordinal.
            return false;
        }
        self.index = index;
        true
    }

    /// Matches overlapping the absolute line range, for painting.
    pub fn in_lines(&self, first: Line, last: Line) -> impl Iterator<Item = &Match> {
        let start = self.matches.partition_point(|m| m.end().line < first);
        self.matches[start..].iter().take_while(move |m| m.start().line <= last)
    }

    pub fn label(&self) -> String {
        let plus = if self.capped { "+" } else { "" };
        match self.index {
            Some(i) => format!("{} / {}{plus}", i + 1, self.total),
            None => format!("{}{plus}", self.total),
        }
    }
}

fn census<T>(
    term: &Term<T>, re: &mut RegexSearch, current: Option<&Match>, ascii: Option<&[u8]>,
) -> Census {
    let top = Point::new(term.topmost_line(), Column(0));
    let end = Point::new(term.bottommost_line(), term.last_column());
    let mut matches = Vec::new();
    let mut total = 0;
    let mut index = None;
    let mut capped = false;
    let mut scanned = 0;
    let mut record = |hit: Match, visible: bool| {
        if visible {
            if current == Some(&hit) {
                index = Some(total);
            }
            if matches.len() < CENSUS_KEEP {
                matches.push(hit);
            }
            total += 1;
        }
        scanned += 1;
        capped = scanned >= CENSUS_SCAN;
        capped
    };

    // Only simple ASCII cells can be matched byte-for-byte. Everything else
    // goes through the pinned DFA, including Unicode folds and wide spans.
    let regex_start = 'prefix: {
        let Some(needle) = ascii else { break 'prefix Some(top) };
        let wide = Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
        if needle.len() > 1 {
            // A short literal fits into one rolling ASCII-folded word. Only
            // inspect whole hard-ended, plain rows here: the first wrapped or
            // complex row may join a neighbour or fold Unicode, so start the
            // original DFA at its boundary before emitting any match from it.
            // Very narrow grids also stay entirely with the pinned iterator.
            if needle.len() > 8 || term.columns() < 3 { break 'prefix Some(top); }
            let key = needle.iter().fold(0u64, |n, b| (n << 8) | u64::from(b.to_ascii_lowercase()));
            let mask = u64::MAX >> (8 * (8 - needle.len()));
            for line in top.line.0..=end.line.0 {
                let row = &term.grid()[Line(line)][..];
                if row[term.last_column().0].flags.contains(Flags::WRAPLINE)
                    || row.iter().any(|c| !c.c.is_ascii() || c.flags.intersects(wide))
                {
                    break 'prefix Some(Point::new(Line(line), Column(0)));
                }
                let mut word = 0u64;
                for (col, cell) in row.iter().enumerate() {
                    word = (word << 8) | u64::from((cell.c as u8).to_ascii_lowercase());
                    // The query cannot contain NUL: a partial window cannot
                    // compare equal. Reset after every match, even if hidden,
                    // to consume the same non-overlapping spans as RegexIter.
                    if word & mask == key {
                        let lo = col + 1 - needle.len();
                        let visible = row[lo..=col].iter().all(|c| !c.flags.contains(Flags::HIDDEN));
                        let span = Point::new(Line(line), Column(lo))..=Point::new(Line(line), Column(col));
                        if record(span, visible) { break 'prefix None; }
                        word = 0;
                    }
                }
            }
            break 'prefix None;
        }
        // A one-byte needle cannot straddle cells, even on soft wraps.
        let needle = needle[0];
        for line in top.line.0..=end.line.0 {
            for (col, cell) in term.grid()[Line(line)][..].iter().enumerate() {
                if !cell.c.is_ascii() || cell.flags.intersects(wide) {
                    break 'prefix Some(Point::new(Line(line), Column(col)));
                }
                if (cell.c as u8).eq_ignore_ascii_case(&needle) {
                    let point = Point::new(Line(line), Column(col));
                    if record(point..=point, !cell.flags.contains(Flags::HIDDEN)) {
                        break 'prefix None;
                    }
                }
            }
        }
        None
    };
    if let Some(start) = regex_start {
        for hit in RegexIter::new(start, end, Direction::Right, term, re) {
            let last = *hit.end();
            let visible = visible_match(term, &hit);
            // Same circular-step guard as `search_visible`.
            if record(hit, visible) || last >= end || term.expand_wide(last, Direction::Right) >= end {
                break;
            }
        }
    }
    Census { matches: matches.into(), total, index, capped }
}

impl Query {
    /// Navigate and compute the counter/highlights in a single grid borrow.
    /// A positive result has just passed span validation in `search_visible`.
    /// Only viewport changes intervene before the hit is captured. Reuse that
    /// exact span here, never a hit retained across a grid mutation or paint.
    pub fn find_and_census_for_stamp<T: EventListener>(
        &mut self, term: &mut Term<T>, previous: Option<&Hit>, direction: Direction, stamp: ContentStamp,
    ) -> (ResultState, Option<StampedCensus>) {
        let result = self.find_for_stamp(term, previous, direction, stamp);
        let census = result.hit().and_then(|hit| {
            if let Some(mut cached) = self.last_census.take()
                && cached.stamp == stamp && cached.census.retarget(&hit.span)
            {
                return Some(cached);
            }
            self.census(term, Some(&hit.span)).map(|census| StampedCensus { stamp, census })
        });
        self.last_census = census.clone();
        (result, census)
    }

    fn census<T>(&mut self, term: &Term<T>, current: Option<&Match>) -> Option<Census> {
        let Prepared::Ready(pattern) = &mut self.prepared else { return None };
        let bytes = self.text.as_bytes();
        let ascii = (bytes.len() <= 8 && bytes.is_ascii()).then_some(bytes);
        Some(census(term, pattern, current, ascii))
    }
}

#[cfg(test)]
mod census_tests {
    use super::*;
    use alacritty_terminal::{event::VoidListener, term::test::TermSize, vte::ansi::Processor};

    fn term_with(text: &str, cols: usize, rows: usize) -> Term<VoidListener> {
        let mut term = Term::new(Default::default(), &TermSize::new(cols, rows), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, text.as_bytes());
        term
    }

    #[test]
    fn counts_every_match_and_locates_the_current_one() {
        let term = term_with("err one\r\nok\r\nERR two err\r\n", 20, 6);
        let mut q = Query::default();
        q.update("err");
        let all = q.census(&term, None).unwrap();
        assert_eq!(all.total, 3);
        assert_eq!(all.index, None);
        assert_eq!(all.label(), "3");
        let second = all.matches[1].clone();
        let c = q.census(&term, Some(&second)).unwrap();
        assert_eq!(c.index, Some(1));
        assert_eq!(c.label(), "2 / 3");
        // Line filter for painting.
        assert_eq!(c.in_lines(Line(2), Line(2)).count(), 2);
        assert_eq!(c.in_lines(Line(1), Line(1)).count(), 0);
    }

    #[test]
    fn concealed_text_is_not_counted_and_bad_queries_have_no_census() {
        let term = term_with("key \x1b[8msecret\x1b[0m secret\r\n", 30, 4);
        let mut q = Query::default();
        q.update("secret");
        assert_eq!(q.census(&term, None).unwrap().total, 1);
        q.update("");
        assert!(q.census(&term, None).is_none());
        q.update(&"x".repeat(300));
        assert!(q.census(&term, None).is_none());
    }

    #[test]
    fn census_is_only_created_for_matches_and_keeps_the_current_index() {
        let mut term = term_with("err one\r\nok\r\nERR two err\r\n", 20, 6);
        let mut q = Query::default();
        let stamp = GridId::fresh().at(1);
        for (text, label) in [
            ("", "Type to search"),
            ("\n", "Limit: 256 bytes"),
            ("missing", "No matches"),
            ("missing", "No matches"),
        ] {
            q.update(text);
            let (result, counted) = q.find_and_census_for_stamp(&mut term, None, Direction::Right, stamp);
            assert_eq!(result.label(), label);
            assert!(counted.is_none());
        }

        q.update("err");
        let (first, counted) = q.find_and_census_for_stamp(&mut term, None, Direction::Right, stamp);
        let counted = counted.as_ref().unwrap().for_stamp(stamp).unwrap();
        assert_eq!(counted.total, 3);
        assert_eq!(counted.matches.len(), 3);
        let first_index = counted.index.unwrap();

        let (next, counted) = q.find_and_census_for_stamp(&mut term, first.hit(), Direction::Right, stamp);
        let counted = counted.as_ref().unwrap().for_stamp(stamp).unwrap();
        assert_eq!(counted.total, 3);
        assert_eq!(counted.index, Some((first_index + 1) % 3));
        assert_eq!(counted.matches[counted.index.unwrap()], next.hit().unwrap().span);
        assert_eq!(next.hit().unwrap().validated_range(&term), Some(&counted.matches[counted.index.unwrap()]));
    }

    #[test]
    fn navigation_shares_only_coordinates_and_agrees_with_a_fresh_forward_census() {
        let mut term = term_with("aaa\r\naa\r\n\x1b[8maa\x1b[0m\r\nAA", 12, 3);
        let mut q = Query::default();
        q.update("aa");
        let stamp = GridId::fresh().at(1);
        term.scroll_display(Scroll::Top);
        let (mut result, first) = q.find_and_census_for_stamp(&mut term, None, Direction::Right, stamp);
        let first = first.unwrap().census;
        assert_eq!(first.index, Some(0));
        assert_eq!(first.total, 3);
        for direction in [Direction::Right, Direction::Right, Direction::Left, Direction::Left] {
            let (next, counted) = q.find_and_census_for_stamp(&mut term, result.hit(), direction, stamp);
            let counted = counted.unwrap().census;
            let fresh = q.census(&term, Some(&next.hit().unwrap().span)).unwrap();
            assert!(Arc::ptr_eq(&counted.matches, &first.matches));
            assert_eq!(counted.matches, fresh.matches);
            assert_eq!(counted.label(), fresh.label());
            result = next;
        }
        // A reverse search can select an overlapping span absent from the
        // non-overlapping forward census, e.g. the later "aa" in "aaa".
        let line = first.matches[0].start().line;
        let mut copy = first.clone();
        assert!(copy.retarget(&(Point::new(line, Column(1))..=Point::new(line, Column(2)))));
        assert_eq!(copy.index, None);
        assert_eq!(first.index, Some(0)); // the older paint snapshot did not move
    }

    #[test]
    fn grid_revision_grid_identity_and_edited_query_never_reuse_stale_coordinates() {
        let mut term = term_with("err err ok", 24, 3);
        let mut q = Query::default();
        q.update("err");
        let grid = GridId::fresh();
        let counted = |q: &mut Query, term: &mut Term<VoidListener>, stamp| {
            q.find_and_census_for_stamp(term, None, Direction::Right, stamp).1.unwrap().census
        };
        let first = counted(&mut q, &mut term, grid.at(1));
        assert_eq!(first.total, 2);
        q.update("err");
        assert!(Arc::ptr_eq(&first.matches, &counted(&mut q, &mut term, grid.at(1)).matches));

        term.grid_mut()[Line(0)][Column(0)].flags.insert(Flags::HIDDEN);
        let changed = counted(&mut q, &mut term, grid.at(2));
        assert_eq!(changed.total, 1);
        assert!(!Arc::ptr_eq(&first.matches, &changed.matches));
        q.update("ok");
        let edited = counted(&mut q, &mut term, grid.at(2));
        assert_ne!(changed.matches, edited.matches);
        let mut other = term_with("ok ok ok", 24, 3);
        let replaced = counted(&mut q, &mut other, GridId::fresh().at(2));
        assert_eq!(replaced.total, 3);
        q.update("");
        assert!(q.last_census.is_none());
    }

    #[test]
    fn navigating_outside_the_retained_prefix_still_reports_the_actual_ordinal() {
        let n = CENSUS_KEEP + 7;
        let mut term = term_with(&"x ".repeat(n), 80, 4);
        let mut q = Query::default();
        q.update("x");
        let stamp = GridId::fresh().at(1);
        term.scroll_display(Scroll::Top);
        let (_, first) = q.find_and_census_for_stamp(&mut term, None, Direction::Right, stamp);
        let first = first.unwrap().census;
        assert_eq!((first.total, first.matches.len()), (n, CENSUS_KEEP));
        assert_eq!(first.index, Some(0));
        term.scroll_display(Scroll::Bottom);
        let (_, last) = q.find_and_census_for_stamp(&mut term, None, Direction::Left, stamp);
        let last = last.unwrap().census;
        assert_eq!(last.index, Some(n - 1));
        assert_eq!(last.total, n);
    }

    // cargo test --release --locked --bin purrminal compare_census_navigation -- --ignored --nocapture
    #[test]
    #[ignore = "timing experiment, not a correctness threshold"]
    fn compare_census_navigation() {
        use std::{hint::black_box, time::Instant};
        let mut term = term_with("", 80, 24);
        let mut parser: Processor = Processor::new();
        for i in 0..2048 {
            let row = if i % 4 == 0 { "request finished · OK" } else { "other synthetic output" };
            parser.advance(&mut term, format!("{i:04} {row}\r\n").as_bytes());
        }
        let stamp = GridId::fresh().at(1);
        let mut trial = |reuse: bool| {
            term.scroll_display(Scroll::Top);
            let mut q = Query::default();
            q.update("OK");
            let (mut result, counts) = q.find_and_census_for_stamp(&mut term, None, Direction::Right, stamp);
            assert_eq!(counts.unwrap().census.total, 512);
            let start = Instant::now();
            for i in 1..=32 {
                // Only the census differs: same compiled query, grid, scroll
                // origin, selected spans and complete counter on both paths.
                if !reuse { q.last_census = None; }
                let (next, counts) = q.find_and_census_for_stamp(&mut term, result.hit(), Direction::Right, stamp);
                assert_eq!(black_box(counts.unwrap().census.index), Some(i));
                result = next;
            }
            start.elapsed().as_secs_f64() * 1e6 / 32.
        };
        let (mut fresh, mut reused) = (Vec::new(), Vec::new());
        for n in 0..7 {
            if n % 2 == 0 { fresh.push(trial(false)); reused.push(trial(true)); }
            else { reused.push(trial(true)); fresh.push(trial(false)); }
        }
        fresh.sort_by(f64::total_cmp);
        reused.sort_by(f64::total_cmp);
        println!("search + counter, 2048 rows / 512 hits: fresh {:.3} µs/nav, reused {:.3} µs/nav",
            fresh[3], reused[3]);
    }

    #[test]
    fn last_cell_match_terminates() {
        let term = term_with("abcdefgh", 8, 2);
        let mut q = Query::default();
        q.update("h");
        assert_eq!(q.census(&term, None).unwrap().total, 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find<T: EventListener>(term: &mut Term<T>, text: &str, previous: Option<&Hit>,
        direction: Direction) -> ResultState {
        let mut query = Query::default();
        query.update(text);
        query.find(term, previous, direction)
    }
    use alacritty_terminal::{event::VoidListener, term::test::TermSize, vte::ansi::Processor};

    #[test]
    fn literal_expression_escapes_meta_characters() {
        assert_eq!(literal_expression("A[.]?"), "(?i)A\\[\\.\\]\\?");
    }

    #[test]
    fn unchanged_query_reuses_compiled_state_but_not_terminal_results() {
        let mut query = Query::default();
        let mut term = Term::new(Default::default(), &TermSize::new(16, 5), VoidListener);
        let mut parser: Processor = Processor::new();
        query.update("日志[A]");
        let ptr = match &query.prepared {
            Prepared::Ready(pattern) => std::ptr::from_ref(pattern.as_ref()),
            _ => panic!("expected a compiled literal"),
        };
        assert!(matches!(query.find(&mut term, None, Direction::Right), ResultState::NoMatch));
        parser.advance(&mut term, "日志[a]\r\n日志[A]\r\n".as_bytes());
        query.update("日志[A]");
        assert!(matches!(&query.prepared, Prepared::Ready(pattern) if std::ptr::from_ref(pattern.as_ref()) == ptr));
        let mut baseline = Term::new(Default::default(), &TermSize::new(16, 5), VoidListener);
        let mut replay: Processor = Processor::new();
        replay.advance(&mut baseline, "日志[a]\r\n日志[A]\r\n".as_bytes());
        let mut expected = ResultState::Idle;
        let mut actual = ResultState::Idle;
        for direction in [Direction::Right, Direction::Right, Direction::Left, Direction::Right] {
            expected = find(&mut baseline, "日志[A]", expected.hit(), direction);
            actual = query.find(&mut term, actual.hit(), direction);
            assert_eq!(actual.hit().unwrap().span, expected.hit().unwrap().span);
            assert_eq!(actual.hit().unwrap().text, expected.hit().unwrap().text);
        }

        query.update("not found");
        assert!(matches!(query.find(&mut term, None, Direction::Right), ResultState::NoMatch));
        query.update(&"a".repeat(257));
        assert!(matches!(query.find(&mut term, None, Direction::Right), ResultState::TooLong));
        query.update("");
        assert!(matches!(query.find(&mut term, None, Direction::Right), ResultState::Idle));
    }

    #[test]
    fn unavailable_literal_is_not_a_cached_miss_and_recovers_on_edit() {
        use crate::i18n::Locale;
        let mut term = Term::new(Default::default(), &TermSize::new(24, 5), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, b"needle\r\n");
        parser.advance(&mut term, b"background\r\n".repeat(40).as_slice());
        let mut query = Query::default();
        query.update("needle");
        // Exercise the explicit compilation-error state without manufacturing
        // a platform-specific failure in the regex engine.
        query.prepared = Prepared::Uncompiled;
        let offset = term.grid().display_offset();
        let stamp = GridId::fresh().at(1);
        for _ in 0..2 {
            query.update("needle");
            assert!(matches!(query.without_grid(), Some(ResultState::Unavailable)));
            let mut result = query.find_for_stamp(&mut term, None, Direction::Right, stamp);
            assert!(matches!(result, ResultState::Unavailable));
            assert_eq!(Locale::English.text(result.label()), "Search unavailable · Try another query");
            assert_eq!(Locale::SimplifiedChinese.text(result.label()), "暂时无法查找 · 请换一个关键词");
            assert!(result.hit().is_none() && query.last_miss.is_none());
            assert_eq!(term.grid().display_offset(), offset);
            assert!(!result.invalidate_if(|| panic!("unavailable does not read the grid revision")));
            assert!(!result.invalidate());
            assert!(matches!(result, ResultState::Unavailable));
        }
        query.update("NEEDLE");
        assert!(query.without_grid().is_none());
        let result = query.find_for_stamp(&mut term, None, Direction::Right, stamp);
        assert_eq!(result.hit().unwrap().text, "needle");
    }

    #[test]
    fn idle_and_overlong_queries_do_not_depend_on_the_grid_revision() {
        let mut query = Query::default();
        for text in [String::new(), "x".repeat(257)] {
            query.update(&text);
            let mut result = query.without_grid().unwrap();
            assert_eq!(result.label(), if text.is_empty() { "Type to search" } else { "Limit: 256 bytes" });
            assert!(!result.invalidate_if(|| panic!("no grid revision needed")));
            assert!(!result.invalidate());
        }
        query.update(&"x".repeat(256));
        assert!(query.without_grid().is_none());
    }

    #[test]
    fn only_reuses_a_miss_for_the_same_query_origin_and_content() {
        let mut term = Term::new(Default::default(), &TermSize::new(24, 5), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, b"fixture row\r\n".repeat(40).as_slice());
        let mut query = Query::default();
        query.update("Missing [42]");
        let grid = GridId::fresh();
        let run = |q: &mut Query, t: &mut Term<VoidListener>, dir, revision|
            q.find_for_stamp(t, None, dir, grid.at(revision));

        for _ in 0..2 {
            assert!(matches!(run(&mut query, &mut term, Direction::Right, 1), ResultState::NoMatch));
            assert!(query.last_miss.is_some_and(|m| m.stamp == grid.at(1) && m.offset == 0
                && m.direction == Direction::Right));
        }
        term.scroll_display(Scroll::Top);
        assert!(matches!(run(&mut query, &mut term, Direction::Right, 1), ResultState::NoMatch));
        assert!(query.last_miss.is_some_and(|m| m.offset > 0));
        assert!(matches!(run(&mut query, &mut term, Direction::Left, 1), ResultState::NoMatch));
        assert!(query.last_miss.is_some_and(|m| m.direction == Direction::Left));

        query.update("fixture row");
        assert!(query.last_miss.is_none());
        assert!(matches!(run(&mut query, &mut term, Direction::Right, 1), ResultState::Match(_)));
        assert!(query.last_miss.is_none());

        query.update("Missing [42]");
        term.scroll_display(Scroll::Bottom);
        assert!(matches!(run(&mut query, &mut term, Direction::Right, 1), ResultState::NoMatch));
        parser.advance(&mut term, b"Missing [42]\r\n");
        assert_eq!(term.grid().display_offset(), 0);
        let hit = run(&mut query, &mut term, Direction::Right, 2);
        assert_eq!(hit.hit().unwrap().text, "Missing [42]");
        assert!(query.last_miss.is_none());
    }

    #[test]
    fn only_paint_skips_offscreen_hits_and_partial_hits_validate_the_whole_span() {
        let mut term = Term::new(Default::default(), &TermSize::new(6, 3), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, b"abcdNEED\r\none\r\ntwo\r\nthree\r\nfour\r\nfive\r\n");
        term.scroll_display(Scroll::Top);
        let result = find(&mut term, "NEED", None, Direction::Right);
        let hit = result.hit().unwrap();
        let (start, end) = (*hit.span.start(), *hit.span.end());
        assert_eq!(end.line.0, start.line.0 + 1);
        assert!(hit.validated_range(&term).is_some());
        assert!(hit.validated_paint_range(&term, end.line + 1, end.line + 3).is_none());
        assert!(hit.validated_paint_range(&term, start.line - 3, start.line - 1).is_none());
        assert!(hit.validated_paint_range(&term, end.line, end.line + 2).is_some());
        assert!(hit.validated_paint_range(&term, start.line - 2, start.line).is_some());

        // The first half is outside the viewport; the visible tail must still
        // lose its highlight if the original span becomes hidden or changes.
        term.grid_mut()[start.line][start.column].flags.insert(Flags::HIDDEN);
        assert!(hit.validated_paint_range(&term, end.line, end.line + 2).is_none());
        term.grid_mut()[start.line][start.column].flags.remove(Flags::HIDDEN);
        term.grid_mut()[start.line][start.column].c = 'X';
        assert!(hit.validated_paint_range(&term, end.line, end.line + 2).is_none());
        term.grid_mut()[start.line][start.column].c = 'N';
        assert!(hit.validated_paint_range(&term, end.line, end.line + 2).is_some());
        term.resize(TermSize::new(7, 3));
        assert!(hit.validated_paint_range(&term, end.line, end.line + 2).is_none());
    }

    // cargo test --locked --bin purrminal compare_find_navigation_cpu -- --ignored --nocapture
    #[test]
    #[ignore = "timing experiment, not a correctness threshold"]
    fn compare_find_navigation_cpu() {
        use std::{hint::black_box, time::Instant};

        for (label, iterations, history_rows) in [("nearby hit", 1_000, 0), ("full-history miss", 20, 10_000)] {
            let mut term = Term::new(Default::default(), &TermSize::new(80, 24), VoidListener);
            let mut parser: Processor = Processor::new();
            for _ in 0..history_rows {
                parser.advance(&mut term, b"Background synthetic output for a terminal history scan.\r\n");
            }
            parser.advance(&mut term, "Next 日志[a]\r\n".as_bytes());
            let text = if history_rows == 0 { "日志[A]" } else { "Absent needle 日志[A]" };
            let mut cached = Query::default();
            cached.update(text);
            let mut trial = |reuse| {
                let start = Instant::now();
                for _ in 0..iterations {
                    let result = if reuse {
                        cached.update(black_box(text));
                        cached.find(&mut term, None, Direction::Right)
                    } else {
                        let mut pattern = RegexSearch::new(&literal_expression(black_box(text))).unwrap();
                        find_prepared(&mut term, &mut pattern, None, Direction::Right)
                    };
                    assert_eq!(result.hit().is_some(), history_rows == 0);
                    black_box(result);
                }
                start.elapsed().as_nanos() as f64 / f64::from(iterations) / 1_000.0
            };
            let mut cold = Vec::new();
            let mut warm = Vec::new();
            for n in 0..7 {
                if n % 2 == 0 { cold.push(trial(false)); warm.push(trial(true)); }
                else { warm.push(trial(true)); cold.push(trial(false)); }
            }
            cold.sort_by(f64::total_cmp);
            warm.sort_by(f64::total_cmp);
            println!("{label}: cold median {:.3} µs, warm median {:.3} µs, {:.2}×", cold[3], warm[3], cold[3] / warm[3]);
        }
    }

    #[test]
    fn wide_literal_navigation_keeps_the_inclusive_edge_in_both_directions() {
        let cases = [
            (8, "界界界", "界", [(0, 0), (0, 2), (0, 4), (0, 0)], [(0, 4), (0, 2), (0, 0), (0, 4)]),
            // A leading wide spacer at the right margin belongs to the first hit.
            (4, "abc界界", "界", [(0, 3), (1, 2), (0, 3), (1, 2)], [(1, 2), (0, 3), (1, 2), (0, 3)]),
            (8, "\x1b[8m界\x1b[0m界界", "界", [(0, 2), (0, 4), (0, 2), (0, 4)], [(0, 4), (0, 2), (0, 4), (0, 2)]),
            // Do not admit a longer match straddling the previous hit's edge.
            (8, "界界界", "界界", [(0, 0); 4], [(0, 2); 4]),
        ];
        for (width, input, needle, forward, backward) in cases {
            for (direction, expected) in [(Direction::Right, forward), (Direction::Left, backward)] {
                let mut term = Term::new(Default::default(), &TermSize::new(width, 3), VoidListener);
                let mut parser: Processor = Processor::new();
                parser.advance(&mut term, input.as_bytes());
                let mut query = Query::default();
                query.update(needle);
                let stamp = GridId::fresh().at(0);
                let mut result = ResultState::Idle;
                for (line, column) in expected {
                    result = query.find_for_stamp(&mut term, result.hit(), direction, stamp);
                    let span = result.hit().and_then(|hit| hit.validated_range(&term)).unwrap();
                    assert_eq!(*span.start(), Point::new(Line(line), Column(column)), "{input:?} {direction:?}");
                }
            }
        }
    }

    #[test]
    fn literal_navigation_wraps_and_never_matches_hidden_cells() {
        let mut t = Term::new(Default::default(), &TermSize::new(40, 5), VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, b"ONE A[.]?\r\nTWO a[.]?\r\nTHREE \x1b[8mprivate\x1b[0m\r\n");
        let a = find(&mut t, "A[.]?", None, Direction::Right);
        assert_eq!(a.hit().unwrap().text, "A[.]?");
        let b = find(&mut t, "A[.]?", a.hit(), Direction::Right);
        assert_eq!(b.hit().unwrap().text, "a[.]?");
        let wrapped = find(&mut t, "A[.]?", b.hit(), Direction::Right);
        assert_eq!(wrapped.hit().unwrap().span, a.hit().unwrap().span);
        let prior = find(&mut t, "a[.]?", a.hit(), Direction::Left);
        assert_eq!(prior.hit().unwrap().span, b.hit().unwrap().span);
        assert!(matches!(find(&mut t, "private", None, Direction::Right), ResultState::NoMatch));
        assert!(matches!(find(&mut t, &"x".repeat(257), None, Direction::Right), ResultState::TooLong));
    }

    #[test]
    fn backward_hidden_wide_at_oldest_edge_terminates_with_or_without_visible_wrap() {
        let mut term = Term::new(Default::default(), &TermSize::new(8, 4), VoidListener);
        let oldest = term.topmost_line();
        let latest = term.bottommost_line();
        let mut pattern = RegexSearch::new(&literal_expression("界")).unwrap();
        let dir = Direction::Left;
        let origin = Point::new(oldest, Column(4));

        // Directly arrange wide-cell state; no tty or network is involved.
        let grid = term.grid_mut();
        grid[oldest][Column(0)].c = '界';
        grid[oldest][Column(0)].flags = Flags::WIDE_CHAR | Flags::HIDDEN;
        grid[oldest][Column(1)].flags = Flags::WIDE_CHAR_SPACER | Flags::HIDDEN;
        let raw = term.search_next(&mut pattern, origin, dir, dir.opposite(), None).unwrap();
        assert_eq!(raw, Point::new(oldest, Column(0))..=Point::new(oldest, Column(1)));
        assert!(!visible_match(&term, &raw));
        assert_eq!(search_visible(&term, &mut pattern, origin, dir), None);

        let grid = term.grid_mut();
        grid[latest][Column(2)].c = '界';
        grid[latest][Column(2)].flags = Flags::WIDE_CHAR;
        grid[latest][Column(3)].flags = Flags::WIDE_CHAR_SPACER;
        let expected = Point::new(latest, Column(2))..=Point::new(latest, Column(3));
        assert_eq!(search_visible(&term, &mut pattern, origin, dir), Some(expected));
    }

}

#[cfg(test)]
mod visibility_tests;

#[cfg(test)]
mod cold_tests;
