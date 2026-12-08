//! Detect clickable URLs and file paths in one rendered terminal line.
//!
//! Columns are char indices into the line text the caller built from the grid
//! (one char per cell, wide-glyph spacers removed by the caller's mapping).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    Url,
    Path,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub start: usize,
    /// Exclusive.
    pub end: usize,
    pub kind: LinkKind,
    pub target: String,
}

impl Link {
    pub fn contains(&self, col: usize) -> bool {
        (self.start..self.end).contains(&col)
    }
}

fn url_char(c: char) -> bool {
    !c.is_whitespace() && !c.is_control() && !matches!(c, '<' | '>' | '"' | '`' | '{' | '}' | '|' | '\\' | '^')
}

fn path_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '~' | '+' | '@' | ':' | ',' | '%' | '=')
}

fn punctuation(b: u8) -> bool {
    matches!(b, b'.' | b',' | b';' | b':' | b'!' | b'?' | b'\'' | b'"')
}

/// Only ASCII punctuation can be discarded. When the tail includes closing
/// brackets, count their excess once instead of rescanning for each removal.
fn trim_tail(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut end = bytes.len();
    while end > 0 && punctuation(bytes[end - 1]) { end -= 1; }
    if matches!(bytes[..end].last(), Some(b')' | b']')) {
        let mut parens = 0isize;
        let mut squares = 0isize;
        for &b in &bytes[..end] {
            match b {
                b'(' => parens -= 1,
                b')' => parens += 1,
                b'[' => squares -= 1,
                b']' => squares += 1,
                _ => {}
            }
        }
        while end > 0 {
            match bytes[end - 1] {
                b')' if parens > 0 => parens -= 1,
                b']' if squares > 0 => squares -= 1,
                b if punctuation(b) => {}
                _ => break,
            }
            end -= 1;
        }
    }
    &s[..end]
}

/// All scheme prefixes are ASCII. Targets themselves may be arbitrary Unicode.
fn scheme_len(rest: &str) -> Option<usize> {
    let prefixes: &[&[u8]] = match rest.as_bytes()[0].to_ascii_lowercase() {
        b'h' => &[b"https://", b"http://"],
        b'f' => &[b"ftp://", b"file://"],
        b's' => &[b"ssh://", b"sftp://"],
        b'm' => &[b"mailto:"],
        _ => return None,
    };
    prefixes.iter().find_map(|p| {
        rest.as_bytes().get(..p.len())?.eq_ignore_ascii_case(p).then_some(p.len())
    })
}

/// Parse a marker at a word boundary. Return slices of the original line, not
/// a char buffer; only accepted targets need to be copied into owned Links.
fn link_prefix(rest: &str) -> Option<(&str, usize, LinkKind)> {
    if let Some(scheme) = scheme_len(rest) {
        let body = &rest[scheme..];
        let end = scheme + body.find(|c| !url_char(c)).unwrap_or(body.len());
        let target = trim_tail(&rest[..end]);
        let columns = target.chars().count();
        return (columns > scheme + 1).then_some((target, columns, LinkKind::Url));
    }

    let path = rest.starts_with("~/") || rest.starts_with("./") || rest.starts_with("../")
        || rest.strip_prefix('/').and_then(|s| s.chars().next()).is_some_and(|c| c != '/' && path_char(c));
    if !path { return None; }
    let end = rest.find(|c| !path_char(c)).unwrap_or(rest.len());
    let target = trim_tail(&rest[..end]);
    // None of the leading markers ('.', '~', '/') are alphanumeric.
    target.chars().any(char::is_alphanumeric).then(|| (target, target.chars().count(), LinkKind::Path))
}

pub fn detect(line: &str) -> Vec<Link> {
    let mut links = Vec::new();
    // Every supported path or URL contains '/' or ':'. Ordinary output is
    // common in hover hit-testing; reject it without allocating a character map.
    if !line.as_bytes().contains(&b'/') && !line.as_bytes().contains(&b':') { return links; }
    // Trailing terminal padding cannot belong to a URL or path.
    let mut rest = line.trim_ascii_end();
    let mut column = 0;
    let mut previous = None;
    while let Some(ch) = rest.chars().next() {
        if !previous.is_some_and(|p: char| p.is_alphanumeric() || matches!(p, '/' | '.' | '_' | '-' | '~'))
            && let Some((target, width, kind)) = link_prefix(rest)
        {
            links.push(Link { start: column, end: column + width, kind, target: target.to_owned() });
            column += width;
            previous = target.chars().next_back();
            rest = &rest[target.len()..];
        } else {
            column += 1;
            previous = Some(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    links
}

/// Split `path:line:col` into the filesystem part and an optional location.
pub fn split_location(target: &str) -> (&str, Option<(u32, Option<u32>)>) {
    let mut parts = target.rsplitn(3, ':');
    let last = parts.next();
    let mid = parts.next();
    let rest = parts.next();
    match (rest, mid, last) {
        (Some(p), Some(l), Some(c)) if l.parse::<u32>().is_ok() && c.parse::<u32>().is_ok() => {
            (p, Some((l.parse().unwrap(), Some(c.parse().unwrap()))))
        }
        (_, Some(_), Some(l)) if l.parse::<u32>().is_ok() => {
            let cut = target.len() - l.len() - 1;
            (&target[..cut], Some((l.parse().unwrap(), None)))
        }
        _ => (target, None),
    }
}

/// Expand `~/` against `home` and resolve relative paths against `cwd`.
pub fn resolve_path(path: &str, home: Option<&std::path::Path>, cwd: Option<&std::path::Path>) -> std::path::PathBuf {
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = home
    {
        return home.join(rest);
    }
    let p = std::path::Path::new(path);
    if p.is_relative() && let Some(cwd) = cwd {
        return cwd.join(p);
    }
    p.to_path_buf()
}

/// The command that opens a link with the desktop's default handler.
pub fn opener_command() -> &'static str {
    if cfg!(target_os = "macos") { "open" } else if cfg!(windows) { "explorer" } else { "xdg-open" }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn targets(line: &str) -> Vec<(String, LinkKind)> {
        detect(line).into_iter().map(|l| (l.target, l.kind)).collect()
    }

    #[test]
    fn finds_urls_with_columns() {
        let line = "see https://example.com/a?b=c#d now";
        let links = detect(line);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].start, 4);
        assert_eq!(links[0].end, 4 + "https://example.com/a?b=c#d".len());
        assert_eq!(links[0].kind, LinkKind::Url);
        assert!(links[0].contains(4) && !links[0].contains(links[0].end));
    }

    #[test]
    fn trims_sentence_punctuation_and_unbalanced_parens() {
        assert_eq!(targets("go to http://a.io/x."), vec![("http://a.io/x".into(), LinkKind::Url)]);
        assert_eq!(targets("(see https://a.io/x)"), vec![("https://a.io/x".into(), LinkKind::Url)]);
        assert_eq!(
            targets("https://en.wiki.org/Foo_(bar), ok"),
            vec![("https://en.wiki.org/Foo_(bar)".into(), LinkKind::Url)]
        );
        assert_eq!(targets("'https://q.io/p'"), vec![("https://q.io/p".into(), LinkKind::Url)]);
    }

    #[test]
    fn finds_paths_with_locations() {
        assert_eq!(
            targets("error at src/main.rs? no: ./src/main.rs:12:5 and ~/notes.txt"),
            vec![("./src/main.rs:12:5".into(), LinkKind::Path), ("~/notes.txt".into(), LinkKind::Path)]
        );
        assert_eq!(targets("cat /etc/hosts"), vec![("/etc/hosts".into(), LinkKind::Path)]);
        assert_eq!(targets("cd ../up/dir"), vec![("../up/dir".into(), LinkKind::Path)]);
    }

    #[test]
    fn ignores_bare_slashes_and_mid_word_markers() {
        assert!(detect("a / b // c").is_empty());
        assert!(detect("ratio 3/4 and and/or").is_empty());
        assert!(detect("./ ~/").is_empty());
        assert!(detect("nothttps://x.io").is_empty());
    }

    #[test]
    fn multiple_links_and_unicode_columns() {
        let line = "链接 https://a.io 和 /tmp/x";
        let links = detect(line);
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].start, 3);
        assert_eq!(links[1].target, "/tmp/x");
        assert_eq!(links[1].start, 18);
    }

    #[test]
    fn all_prefixes_keep_their_spelling_and_unicode_column_offsets() {
        for (kind, target) in [
            (LinkKind::Url, "hTtPs://[::1]/Foo_(文)"),
            (LinkKind::Url, "HTTP://例.test/🙂"),
            (LinkKind::Url, "fTp://例.test/a"),
            (LinkKind::Url, "FiLe:///tmp/文"),
            (LinkKind::Url, "SsH://user@host"),
            (LinkKind::Url, "sFtP://host/a"),
            (LinkKind::Url, "MAilTo:猫é"),
            (LinkKind::Path, "/tmp/猫:12:7"),
            (LinkKind::Path, "~/目录/é"),
            (LinkKind::Path, "./文"),
            (LinkKind::Path, "../文"),
        ] {
            let prefix = "日志😀 (";
            let sep = "), ";
            let next = "./next";
            let line = format!("{prefix}{target}{sep}{next}   ");
            let start = prefix.chars().count();
            let end = start + target.chars().count();
            let later = end + sep.len();
            assert_eq!(detect(&line), [
                Link { start, end, kind, target: target.into() },
                Link { start: later, end: later + next.len(), kind: LinkKind::Path, target: next.into() },
            ]);
        }
        // Colon-only URLs don't need a slash, but still need two body scalars.
        assert_eq!(targets("MAilTo:猫é"), [("MAilTo:猫é".into(), LinkKind::Url)]);
        for line in ["MAILTO:猫", "前hTTp://ab", "甲./文", "A.MAILTO:xy", "/--/:"] {
            assert!(detect(line).is_empty(), "{line}");
        }
    }

    #[test]
    fn suffix_balance_matches_the_counting_rule_for_mixed_closers() {
        fn reference(mut s: &str) -> &str {
            while let Some(b) = s.bytes().next_back() {
                let count = |needle| s.bytes().filter(|&c| c == needle).count();
                let discard = match b {
                    b')' => count(b')') > count(b'('),
                    b']' => count(b']') > count(b'['),
                    _ => matches!(b, b'.' | b',' | b';' | b':' | b'!' | b'?' | b'\'' | b'"'),
                };
                if !discard { break; }
                s = &s[..s.len() - 1];
            }
            s
        }
        // All 6^5 combinations include interrupted excess closers and balanced
        // outer brackets. In particular, don't blindly trim every final ')'.
        let alphabet = ['(', ')', '[', ']', '!', '猫'];
        for mut pattern in 0..6_usize.pow(5) {
            let mut text = String::from("https://例.test/🙂");
            for _ in 0..5 {
                text.push(alphabet[pattern % 6]);
                pattern /= 6;
            }
            assert_eq!(trim_tail(&text), reference(&text), "{text}");
        }
        let target = "https://example.test/Foo_(bar)";
        let text = format!("{target}{}", "])".repeat(512));
        assert_eq!(trim_tail(&text), target);
    }

    #[test]
    #[ignore = "manual link-scanner microbenchmark; use an optimized build and --nocapture"]
    fn time_hover_link_scan() {
        use std::{hint::black_box, time::Instant};

        // The grid supplies a whole row, including its blank columns.
        let rows: Vec<String> = [
            "   Compiling terminal-model v0.1.0",
            "test grid_reflow_handles_wide_characters ... ok",
            "12:09:15 INFO processed 128 frames; mean: 2.4ms",
            "note: retry https://example.test/docs/Foo_(bar).",
            "诊断：请见 ./src/终端.rs:12:4 和 ~/notes.txt",
            "shell$ cd ../purrminal && cat /tmp/report.txt",
            "Unicode 画面 進度 51% ✔  memory usage: 786 MiB",
            "index (sha256 e51203450fdc) 42.1 KiB, 2 warnings",
        ].iter().map(|s| format!("{s:<120}")).collect();
        let closers = [format!("Read https://example.test/Foo_(bar){}", "])".repeat(128))];
        for (label, corpus, repeats) in [
            ("mixed rows", rows.as_slice(), 12_000),
            ("link-bearing rows", &rows[3..6], 12_000),
            ("256 closing brackets", closers.as_slice(), 512),
        ] {
            let mut samples = [0.; 9];
            for sample in &mut samples {
                let t = Instant::now();
                for _ in 0..repeats {
                    for row in corpus { black_box(detect(black_box(row))); }
                }
                *sample = t.elapsed().as_secs_f64() * 1e9 / (repeats * corpus.len()) as f64;
            }
            samples.sort_by(f64::total_cmp);
            eprintln!("{label}: {:.1} ns/row (median of 9)", samples[4]);
        }
    }

    #[test]
    fn split_location_parses_line_and_column() {
        assert_eq!(split_location("src/a.rs:12:5"), ("src/a.rs", Some((12, Some(5)))));
        assert_eq!(split_location("src/a.rs:7"), ("src/a.rs", Some((7, None))));
        assert_eq!(split_location("src/a.rs"), ("src/a.rs", None));
        assert_eq!(split_location("/x/y:z"), ("/x/y:z", None));
    }

    #[test]
    fn resolve_expands_home_and_cwd() {
        use std::path::Path;
        let home = Path::new("/home/u");
        let cwd = Path::new("/work");
        assert_eq!(resolve_path("~/a", Some(home), Some(cwd)), Path::new("/home/u/a"));
        assert_eq!(resolve_path("./b", Some(home), Some(cwd)), Path::new("/work/./b"));
        assert_eq!(resolve_path("/abs", Some(home), Some(cwd)), Path::new("/abs"));
    }
}
