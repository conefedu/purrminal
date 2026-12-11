//! Subsequence fuzzy matching for the command palette.
//!
//! Scores reward consecutive runs, word starts (after separators or a camelCase
//! hump) and an early first hit, and penalize gaps. The best alignment is found by
//! dynamic programming so `"sr"` in `"Split right"` lands on the two word starts
//! instead of the first `r` it meets. Positions are char indices for highlighting.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuzzyMatch {
    pub score: i32,
    /// Char indices of the matched characters in the candidate, ascending.
    pub positions: Vec<usize>,
}

const MATCH: i32 = 16;
const CONSECUTIVE: i32 = 24;
const WORD_START: i32 = 20;
const FIRST_CHAR: i32 = 12;
const GAP_OPEN: i32 = 3;
const GAP_EXTEND: i32 = 1;
const GAP_CAP: i32 = 20;
const LEADING_MAX: i32 = 9;
/// Candidates longer than this are matched on their prefix only.
const MAX_CANDIDATE: usize = 256;
// Traceback stores candidate indices in one byte.
const _: () = assert!(MAX_CANDIDATE <= u8::MAX as usize + 1);

fn is_separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '-' | '_' | '.' | '/' | '\\' | ':' | '@' | '(' | ')' | '[' | ']' | ',' | '·')
}

fn fold(c: char) -> char {
    if c.is_ascii() { c.to_ascii_lowercase() } else { c.to_lowercase().next().unwrap_or(c) }
}

fn word_start(prev: Option<char>, c: char) -> bool {
    let Some(prev) = prev else { return true };
    is_separator(prev)
        || (prev.is_lowercase() && c.is_uppercase())
        || (!prev.is_alphanumeric() && c.is_alphanumeric())
        // CJK ideographs: every glyph is a word.
        || (c as u32) >= 0x2E80
}

/// Word-start bonus for every candidate position.
fn boundaries(chars: &[char]) -> Vec<bool> {
    chars.iter().enumerate().map(|(i, &c)| {
        word_start(i.checked_sub(1).map(|k| chars[k]), c)
    }).collect()
}

/// The first row of the alignment has no predecessor or gap cost.
fn initial_score(i: usize, word: bool) -> i32 {
    let boundary = if word { WORD_START } else { 0 };
    let leading = if i == 0 { FIRST_CHAR } else { -(i as i32).min(LEADING_MAX) };
    MATCH + boundary + leading
}

fn length_penalty(candidate_len: usize, query_len: usize) -> i32 {
    (candidate_len - query_len).min(24) as i32 / 4
}

/// For one query scalar the best terminal column is the entire alignment.
/// Score only matching cells, retaining the earliest tie; no DP or traceback.
fn single_scalar(q: char, candidate: &str) -> Option<FuzzyMatch> {
    let mut best = None;
    let mut prev = None;
    let mut len = 0;
    for c in candidate.chars().take(MAX_CANDIDATE) {
        if fold(c) == q {
            let score = initial_score(len, word_start(prev, c));
            if best.is_none_or(|(old, _)| score > old) {
                best = Some((score, len));
            }
        }
        prev = Some(c);
        len += 1;
    }
    best.map(|(score, i)| FuzzyMatch {
        score: score - length_penalty(len, 1),
        positions: vec![i],
    })
}

fn is_subsequence(query: &str, candidate: impl Iterator<Item = char>) -> bool {
    let mut chars = candidate.take(MAX_CANDIDATE);
    query.chars().map(fold).all(|qc| chars.any(|cc| fold(cc) == qc))
}

/// Test the same capped, case-folded subsequences as `fuzzy_match_terms`
/// without scoring or collecting highlights. Each term starts at the beginning.
pub(crate) fn matches_terms(query: &str, candidate: impl Iterator<Item = char> + Clone) -> bool {
    query.split_whitespace().all(|term| is_subsequence(term, candidate.clone()))
}

/// Match one whitespace-free `query` against `candidate`.
pub fn fuzzy_match(query: &str, candidate: &str) -> Option<FuzzyMatch> {
    if query.is_empty() {
        return Some(FuzzyMatch { score: 0, positions: Vec::new() });
    }
    // Reject a nonmatch without allocating either input. Success also proves
    // the query fits the candidate cap, including for a very long pasted query.
    if !is_subsequence(query, candidate.chars()) {
        return None;
    }
    if let Some(first) = query.chars().next().filter(|ch| ch.len_utf8() == query.len()) {
        return single_scalar(fold(first), candidate);
    }
    let q: Vec<char> = query.chars().map(fold).collect();
    let raw: Vec<char> = candidate.chars().take(MAX_CANDIDATE).collect();
    let c: Vec<char> = raw.iter().copied().map(fold).collect();
    let (n, m) = (q.len(), c.len());
    let word = boundaries(&raw);
    const NONE: i32 = i32::MIN / 2;
    // Only adjacent score rows are needed. Keep one byte per predecessor for
    // traceback; the first row has no predecessors.
    let mut prev = vec![NONE; m];
    let mut from = vec![0_u8; (n - 1) * m];
    for j in 0..m {
        if c[j] == q[0] {
            prev[j] = initial_score(j, word[j]);
        }
    }
    let mut next = if n > 1 { vec![NONE; m] } else { Vec::new() };
    for i in 1..n {
        // A nonadjacent link k -> j has two possible scores. Before adding
        // MATCH/word bonuses they are:
        //   prev[k] + k*EXTEND - (j-2)*EXTEND - OPEN   (growing gap)
        //   prev[k] - CAP*EXTEND - OPEN                (capped gap)
        // The real score is their maximum. The j-dependent terms are constant
        // across predecessors, so prefix maxima replace rescanning k for each j.
        // Reverse(k) preserves the original leftmost-predecessor tie break.
        use std::cmp::Reverse;
        let mut growing = None;
        let mut capped = None;
        next.fill(NONE);
        for j in i..m {
            if j >= 2 {
                let k = j - 2;
                if prev[k] != NONE {
                    growing = growing.max(Some((prev[k] + k as i32 * GAP_EXTEND, Reverse(k))));
                    capped = capped.max(Some((prev[k], Reverse(k))));
                }
            }
            if c[j] != q[i] { continue; }
            let consecutive = (prev[j - 1] != NONE)
                .then(|| (prev[j - 1] + CONSECUTIVE, Reverse(j - 1)));
            let linear = growing.map(|(s, k)| (s - (j as i32 - 2) * GAP_EXTEND - GAP_OPEN, k));
            let flat = capped.map(|(s, k)| (s - GAP_CAP * GAP_EXTEND - GAP_OPEN, k));
            if let Some((top, Reverse(k))) = consecutive.max(linear).max(flat) {
                next[j] = top + MATCH + if word[j] { WORD_START } else { 0 };
                from[(i - 1) * m + j] = k as u8;
            }
        }
        std::mem::swap(&mut prev, &mut next);
    }
    let (end, &score) = prev.iter().enumerate().max_by_key(|&(j, s)| (*s, std::cmp::Reverse(j)))?;
    if score == NONE {
        return None;
    }
    let mut positions = vec![0; n];
    let mut j = end;
    for i in (0..n).rev() {
        positions[i] = j;
        if i > 0 {
            j = usize::from(from[(i - 1) * m + j]);
        }
    }
    // Shorter candidates win ties: "Copy" over "Copy current path" for "copy".
    let score = score - length_penalty(m, n);
    Some(FuzzyMatch { score, positions })
}

/// Match a multi-word query: every whitespace-separated term must match.
/// Positions are merged and deduplicated.
pub fn fuzzy_match_terms(query: &str, candidate: &str) -> Option<FuzzyMatch> {
    let mut total = 0;
    let mut positions = Vec::new();
    let mut any = false;
    for term in query.split_whitespace() {
        any = true;
        let m = fuzzy_match(term, candidate)?;
        total += m.score;
        positions.extend(m.positions);
    }
    if !any {
        return Some(FuzzyMatch { score: 0, positions });
    }
    positions.sort_unstable();
    positions.dedup();
    Some(FuzzyMatch { score: total, positions })
}

/// Split `text` into (segment, highlighted) runs for rendering.
pub fn highlight_runs(text: &str, positions: &[usize]) -> Vec<(String, bool)> {
    let mut runs: Vec<(String, bool)> = Vec::new();
    let mut p = positions.iter().peekable();
    for (i, ch) in text.chars().enumerate() {
        let hit = p.peek().is_some_and(|&&x| x == i);
        if hit {
            p.next();
        }
        match runs.last_mut() {
            Some((s, h)) if *h == hit => s.push(ch),
            _ => runs.push((ch.to_string(), hit)),
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(q: &str, c: &str) -> i32 {
        fuzzy_match(q, c).map(|m| m.score).unwrap_or(i32::MIN)
    }

    #[test]
    fn empty_query_matches_everything() {
        assert_eq!(fuzzy_match("", "anything").unwrap().score, 0);
        assert_eq!(fuzzy_match_terms("   ", "x").unwrap().positions, Vec::<usize>::new());
    }

    #[test]
    fn non_subsequences_are_rejected() {
        assert!(fuzzy_match("xyz", "Split right").is_none());
        assert!(fuzzy_match("rs", "rs").is_some());
        assert!(fuzzy_match("sr", "rs").is_none());
        assert!(fuzzy_match("longer", "long").is_none());
    }

    #[test]
    fn case_insensitive() {
        assert!(fuzzy_match("SPLIT", "split right").is_some());
        assert!(fuzzy_match("split", "SPLIT RIGHT").is_some());
        // The ASCII fast path must not change the existing Unicode fold.
        assert_eq!(fuzzy_match("ki", "Kİ").unwrap().positions, vec![0, 1]);
    }

    #[test]
    fn prefers_word_starts() {
        let m = fuzzy_match("sr", "Split right").unwrap();
        assert_eq!(m.positions, vec![0, 6]);
        let m = fuzzy_match("nt", "New tab").unwrap();
        assert_eq!(m.positions, vec![0, 4]);
        // camelCase humps count as word starts.
        let m = fuzzy_match("pf", "paneFocusAll").unwrap();
        assert_eq!(m.positions, vec![0, 4]);
    }

    #[test]
    fn consecutive_beats_scattered() {
        assert!(score("tab", "New tab") > score("tab", "Toggle a bell"));
        assert!(score("copy", "Copy") > score("copy", "Close other panes yet"));
    }

    #[test]
    fn prefix_and_short_candidates_rank_higher() {
        assert!(score("set", "Settings") > score("set", "Reset zoom"));
        assert!(score("copy", "Copy") > score("copy", "Copy current path"));
    }

    #[test]
    fn multi_term_requires_all_terms() {
        assert!(fuzzy_match_terms("split rig", "Split right").is_some());
        assert!(fuzzy_match_terms("split left", "Split right").is_none());
        let m = fuzzy_match_terms("ri sp", "Split right").unwrap();
        assert_eq!(m.positions, vec![0, 1, 6, 7]);
    }

    #[test]
    fn cjk_characters_match_and_are_word_starts() {
        let m = fuzzy_match("分屏", "向右分屏").unwrap();
        assert_eq!(m.positions, vec![2, 3]);
        assert!(fuzzy_match("标签", "新建标签页").is_some());
    }

    #[test]
    fn highlight_runs_group_contiguous_segments() {
        let runs = highlight_runs("Split right", &[0, 6, 7]);
        assert_eq!(
            runs,
            vec![
                ("S".to_string(), true),
                ("plit ".to_string(), false),
                ("ri".to_string(), true),
                ("ght".to_string(), false),
            ]
        );
        assert_eq!(highlight_runs("ab", &[]), vec![("ab".to_string(), false)]);
    }

    /// Enumerate complete alignments without using the prefix maximum algorithm.
    /// Equal totals prefer the earliest end, then its earliest predecessor, etc.
    fn exhaustive(query: &str, candidate: &str) -> Option<FuzzyMatch> {
        let raw: Vec<_> = candidate.chars().take(MAX_CANDIDATE).collect();
        let words = boundaries(&raw);
        let mut paths = vec![FuzzyMatch { score: 0, positions: Vec::new() }];
        for ch in query.chars().map(fold) {
            let mut next = Vec::new();
            for path in &paths {
                let last = path.positions.last().copied();
                for j in last.map_or(0, |k| k + 1)..raw.len() {
                    if fold(raw[j]) != ch { continue; }
                    let link = match last {
                        None => if j == 0 { FIRST_CHAR } else { -(j as i32).min(LEADING_MAX) },
                        Some(k) if j == k + 1 => CONSECUTIVE,
                        Some(k) => -GAP_OPEN - GAP_EXTEND * ((j - k - 2) as i32).min(GAP_CAP),
                    };
                    let mut positions = path.positions.clone();
                    positions.push(j);
                    next.push(FuzzyMatch {
                        score: path.score + link + MATCH + if words[j] { WORD_START } else { 0 },
                        positions,
                    });
                }
            }
            paths = next;
        }
        let mut best = paths.into_iter().max_by(|a, b| a.score.cmp(&b.score)
            .then_with(|| b.positions.iter().rev().cmp(a.positions.iter().rev())))?;
        if !best.positions.is_empty() {
            best.score -= ((raw.len() - best.positions.len()) as i32).min(24) / 4;
        }
        Some(best)
    }

    #[test]
    fn exact_scores_and_tie_positions_match_exhaustive_alignment() {
        for mask in 0..(1 << 8) {
            let candidate: String = (0..8).map(|bit| {
                if mask & (1 << bit) == 0 { 'a' } else { 'B' }
            }).collect();
            for query in ["a", "ab", "BA", "aba", "bbab", "aaaa"] {
                assert_eq!(fuzzy_match(query, &candidate), exhaustive(query, &candidate),
                    "{query:?} against {candidate:?}");
            }
        }
        // Just below, exactly at and beyond the capped gap cost; exercise
        // distant ties, mixed case and Unicode character (not byte) offsets.
        for gap in [0, 1, 19, 20, 21, 22, 23, 80, 248] {
            let candidate = format!("aA-界{}abA界", ".".repeat(gap));
            for query in ["Aa", "aab", "a界", "界a界", "aA界", "xyz"] {
                assert_eq!(fuzzy_match(query, &candidate), exhaustive(query, &candidate),
                    "{query:?} against gap {gap}");
            }
        }
    }

    #[test]
    fn single_scalar_matches_exhaustive_across_unicode_ties_and_cap() {
        for candidate in [
            "late Alpha beta-A / aA Kİ ß 中国 中国 🧭",
            &format!("{}界a界", ".".repeat(MAX_CANDIDATE - 2)),
            &format!("{}界", ".".repeat(MAX_CANDIDATE)),
        ] {
            for q in ["a", "A", "b", "k", "i", "ß", "界", "ü", "🧭", "中", "."] {
                assert_eq!(fuzzy_match(q, candidate), exhaustive(q, candidate),
                    "{q:?} in {candidate:?}");
            }
        }
    }

    #[test]
    fn very_long_candidates_do_not_panic() {
        let long = "a".repeat(10_000);
        assert!(fuzzy_match("aaa", &long).is_some());
        let exact = "a".repeat(MAX_CANDIDATE);
        assert_eq!(fuzzy_match(&exact, &long).unwrap().positions, (0..MAX_CANDIDATE).collect::<Vec<_>>());
        assert!(fuzzy_match(&long, &long).is_none());
    }
}
