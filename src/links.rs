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

const SCHEMES: &[&str] = &["https://", "http://", "ftp://", "file://", "ssh://", "sftp://", "mailto:"];

fn url_char(c: char) -> bool {
    !c.is_whitespace() && !c.is_control() && !matches!(c, '<' | '>' | '"' | '`' | '{' | '}' | '|' | '\\' | '^')
}

fn path_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '~' | '+' | '@' | ':' | ',' | '%' | '=')
}

/// Strip trailing punctuation that is almost always sentence text, and an unbalanced `)`/`]`.
fn trim_tail(chars: &[char], start: usize, mut end: usize) -> usize {
    loop {
        if end <= start {
            return end;
        }
        let last = chars[end - 1];
        let unbalanced = |open: char, close: char| {
            let seg = &chars[start..end];
            seg.iter().filter(|&&c| c == close).count() > seg.iter().filter(|&&c| c == open).count()
        };
        let drop = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' => true,
            ')' => unbalanced('(', ')'),
            ']' => unbalanced('[', ']'),
            _ => false,
        };
        if drop { end -= 1 } else { return end }
    }
}

fn starts_with_at(chars: &[char], i: usize, pat: &str) -> bool {
    let mut k = i;
    for p in pat.chars() {
        match chars.get(k) {
            Some(c) if c.to_ascii_lowercase() == p => k += 1,
            _ => return false,
        }
    }
    true
}

fn boundary_before(chars: &[char], i: usize) -> bool {
    i == 0 || !(chars[i - 1].is_alphanumeric() || matches!(chars[i - 1], '/' | '.' | '_' | '-' | '~'))
}

pub fn detect(line: &str) -> Vec<Link> {
    let chars: Vec<char> = line.chars().collect();
    let mut links = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if let Some(scheme) = SCHEMES.iter().find(|s| starts_with_at(&chars, i, s)) {
            if boundary_before(&chars, i) || chars[i - 1] == '(' || chars[i - 1] == '[' {
                let body_start = i + scheme.chars().count();
                let mut end = body_start;
                while end < chars.len() && url_char(chars[end]) {
                    end += 1;
                }
                let end = trim_tail(&chars, i, end);
                if end > body_start + 1 {
                    links.push(Link {
                        start: i,
                        end,
                        kind: LinkKind::Url,
                        target: chars[i..end].iter().collect(),
                    });
                    i = end;
                    continue;
                }
            }
        }
        let path_start = (chars[i] == '/' && chars.get(i + 1).is_some_and(|c| path_char(*c) && *c != '/'))
            || (chars[i] == '~' && chars.get(i + 1) == Some(&'/'))
            || (chars[i] == '.' && chars.get(i + 1) == Some(&'/'))
            || (chars[i] == '.' && chars.get(i + 1) == Some(&'.') && chars.get(i + 2) == Some(&'/'));
        if path_start && boundary_before(&chars, i) {
            let mut end = i;
            while end < chars.len() && path_char(chars[end]) {
                end += 1;
            }
            let end = trim_tail(&chars, i, end);
            let text: String = chars[i..end].iter().collect();
            // Require something after the leading marker (not just "/" or "./").
            let meaningful = text.trim_start_matches(['.', '~', '/']).chars().any(char::is_alphanumeric);
            if meaningful {
                links.push(Link { start: i, end, kind: LinkKind::Path, target: text });
                i = end;
                continue;
            }
        }
        i += 1;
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
