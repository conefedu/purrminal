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
const LEADING_MAX: i32 = 9;
/// Candidates longer than this are matched on their prefix only.
const MAX_CANDIDATE: usize = 256;

fn is_separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '-' | '_' | '.' | '/' | '\\' | ':' | '@' | '(' | ')' | '[' | ']' | ',' | '·')
}

fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Word-start bonus for every candidate position.
fn boundaries(chars: &[char]) -> Vec<bool> {
    chars
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            if i == 0 {
                return true;
            }
            let prev = chars[i - 1];
            is_separator(prev)
                || (prev.is_lowercase() && c.is_uppercase())
                || (!prev.is_alphanumeric() && c.is_alphanumeric())
                // CJK ideographs: every glyph is a word.
                || (c as u32) >= 0x2E80
        })
        .collect()
}

/// Match one whitespace-free `query` against `candidate`.
pub fn fuzzy_match(query: &str, candidate: &str) -> Option<FuzzyMatch> {
    let q: Vec<char> = query.chars().map(fold).collect();
    if q.is_empty() {
        return Some(FuzzyMatch { score: 0, positions: Vec::new() });
    }
    let raw: Vec<char> = candidate.chars().take(MAX_CANDIDATE).collect();
    let c: Vec<char> = raw.iter().copied().map(fold).collect();
    let (n, m) = (q.len(), c.len());
    if n > m {
        return None;
    }
    // Quick reject: is it a subsequence at all?
    {
        let mut it = c.iter();
        if !q.iter().all(|qc| it.any(|cc| cc == qc)) {
            return None;
        }
    }
    let word = boundaries(&raw);
    const NONE: i32 = i32::MIN / 2;
    // best[i][j]: best score with q[i] matched at c[j]; from[i][j]: previous j.
    let mut best = vec![vec![NONE; m]; n];
    let mut from = vec![vec![usize::MAX; m]; n];
    for j in 0..m {
        if c[j] != q[0] {
            continue;
        }
        let mut s = MATCH;
        if word[j] { s += WORD_START; }
        if j == 0 { s += FIRST_CHAR; }
        s -= (j as i32).min(LEADING_MAX);
        best[0][j] = s;
    }
    for i in 1..n {
        for j in i..m {
            if c[j] != q[i] {
                continue;
            }
            let base = MATCH + if word[j] { WORD_START } else { 0 };
            let mut top = NONE;
            let mut arg = usize::MAX;
            for k in (i - 1)..j {
                let prev = best[i - 1][k];
                if prev == NONE {
                    continue;
                }
                let gap = j - k - 1;
                let link = if gap == 0 {
                    CONSECUTIVE
                } else {
                    -(GAP_OPEN + GAP_EXTEND * (gap as i32 - 1).min(20))
                };
                if prev + link > top {
                    top = prev + link;
                    arg = k;
                }
            }
            if arg != usize::MAX {
                best[i][j] = top + base;
                from[i][j] = arg;
            }
        }
    }
    let (end, &score) = best[n - 1].iter().enumerate().max_by_key(|&(j, s)| (*s, std::cmp::Reverse(j)))?;
    if score == NONE {
        return None;
    }
    let mut positions = vec![0; n];
    let mut j = end;
    for i in (0..n).rev() {
        positions[i] = j;
        if i > 0 {
            j = from[i][j];
        }
    }
    // Shorter candidates win ties: "Copy" over "Copy current path" for "copy".
    let score = score - (m as i32 - n as i32).min(24) / 4;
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

    #[test]
    fn very_long_candidates_do_not_panic() {
        let long = "a".repeat(10_000);
        assert!(fuzzy_match("aaa", &long).is_some());
    }
}
