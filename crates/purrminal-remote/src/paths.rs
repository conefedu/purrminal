//! Remote path helpers for the SFTP panel: breadcrumbs, cwd detection from
//! terminal titles / OSC 7, sorting.

/// One clickable breadcrumb segment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crumb {
    pub label: String,
    /// Absolute path this crumb navigates to; `None` for the ellipsis.
    pub path: Option<String>,
}

/// Breadcrumbs for an absolute remote path. Keeps the root and the last
/// `keep_tail` segments; collapses the middle into `…` beyond `max`.
pub fn breadcrumbs(path: &str, max: usize, home: Option<&str>) -> Vec<Crumb> {
    let mut crumbs = vec![];
    let (root_label, root_path, rest) = match home {
        Some(h) if h != "/" && (path == h || path.starts_with(&format!("{}/", h.trim_end_matches('/')))) => {
            ("~".to_string(), h.trim_end_matches('/').to_string(), path[h.trim_end_matches('/').len()..].to_string())
        }
        _ => ("/".to_string(), String::new(), path.to_string()),
    };
    crumbs.push(Crumb { label: root_label, path: Some(if root_path.is_empty() { "/".into() } else { root_path.clone() }) });
    let segs: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
    let mut acc = root_path;
    let mut all = vec![];
    for s in &segs {
        acc = format!("{acc}/{s}");
        all.push(Crumb { label: s.to_string(), path: Some(acc.clone()) });
    }
    let max = max.max(3);
    if all.len() + 1 > max {
        let tail = max - 2;
        crumbs.push(Crumb { label: "…".into(), path: None });
        crumbs.extend(all.split_off(all.len() - tail));
    } else {
        crumbs.extend(all);
    }
    crumbs
}

/// Extracts a directory from an OSC 7 payload (`file://host/path`), percent-decoded.
pub fn cwd_from_osc7(payload: &str) -> Option<String> {
    let rest = payload.strip_prefix("file://")?;
    let path = &rest[rest.find('/')?..];
    Some(percent_decode(path))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Best-effort cwd from a shell-set window title. Common defaults:
/// bash/zsh on Debian/Ubuntu `user@host: ~/dir`, `user@host:/etc`,
/// fish `~/dir`, and `[user@host dir]$` (RHEL prompt-as-title).
/// `~` is expanded with `home`. Returns `None` when unsure.
pub fn cwd_from_title(title: &str, home: Option<&str>) -> Option<String> {
    let t = title.trim();
    let expand = |p: &str| -> Option<String> {
        let p = p.trim().trim_end_matches(['$', '#', '%', '>']).trim();
        if p == "~" {
            return home.map(Into::into);
        }
        if let Some(rest) = p.strip_prefix("~/") {
            return home.map(|h| format!("{}/{rest}", h.trim_end_matches('/')));
        }
        (p.starts_with('/') && !p.contains(char::is_whitespace)).then(|| p.to_string())
    };
    if let Some((who, path)) = t.split_once(':') {
        if who.contains('@') && !who.contains(' ') {
            return expand(path);
        }
    }
    if t.starts_with('/') || t.starts_with('~') {
        return expand(t);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(c: &[Crumb]) -> Vec<&str> {
        c.iter().map(|c| c.label.as_str()).collect()
    }

    #[test]
    fn crumbs() {
        let c = breadcrumbs("/var/log/nginx", 8, None);
        assert_eq!(labels(&c), vec!["/", "var", "log", "nginx"]);
        assert_eq!(c[2].path.as_deref(), Some("/var/log"));
        assert_eq!(c[0].path.as_deref(), Some("/"));
        let c = breadcrumbs("/home/ops/src/app", 8, Some("/home/ops"));
        assert_eq!(labels(&c), vec!["~", "src", "app"]);
        assert_eq!(c[0].path.as_deref(), Some("/home/ops"));
        assert_eq!(c[2].path.as_deref(), Some("/home/ops/src/app"));
        let c = breadcrumbs("/home/opsx", 8, Some("/home/ops"));
        assert_eq!(labels(&c), vec!["/", "home", "opsx"]);
        let c = breadcrumbs("/a/b/c/d/e/f", 5, None);
        assert_eq!(labels(&c), vec!["/", "…", "d", "e", "f"]);
        assert_eq!(c[1].path, None);
        assert_eq!(c[4].path.as_deref(), Some("/a/b/c/d/e/f"));
        assert_eq!(labels(&breadcrumbs("/", 5, None)), vec!["/"]);
    }

    #[test]
    fn osc7() {
        assert_eq!(cwd_from_osc7("file://box/home/u/My%20Docs"), Some("/home/u/My Docs".into()));
        assert_eq!(cwd_from_osc7("file:///tmp"), Some("/tmp".into()));
        assert_eq!(cwd_from_osc7("http://x/y"), None);
        assert_eq!(cwd_from_osc7("file://bad%2"), None);
        assert_eq!(cwd_from_osc7("file://h/100%"), Some("/100%".into()));
    }

    #[test]
    fn titles() {
        let h = Some("/home/ops");
        assert_eq!(cwd_from_title("ops@web-01: ~/app", h), Some("/home/ops/app".into()));
        assert_eq!(cwd_from_title("ops@web-01:/etc/nginx", h), Some("/etc/nginx".into()));
        assert_eq!(cwd_from_title("ops@web-01: ~", h), Some("/home/ops".into()));
        assert_eq!(cwd_from_title("~/src", h), Some("/home/ops/src".into()));
        assert_eq!(cwd_from_title("/var/log$", h), Some("/var/log".into()));
        assert_eq!(cwd_from_title("vim notes.txt", h), None);
        assert_eq!(cwd_from_title("htop: 3 tasks", h), None);
        assert_eq!(cwd_from_title("ops@web-01: ~/app", None), None);
    }
}
