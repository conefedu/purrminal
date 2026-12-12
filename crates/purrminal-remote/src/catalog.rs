//! Connection manager model: remote profiles (SSH, serial, telnet) with
//! groups, tags, favorites, recents and a search language.
//!
//! Search syntax (space separated, all terms must match):
//! * free text — fuzzy match on name, address, user, tags and group
//! * `#tag` — has a tag (prefix match)
//! * `type:ssh` / `type:serial` / `type:telnet` (also `ssh:` etc. shorthands)
//! * `is:fav` — favorites only
//! * `@group` — group name contains

use crate::recents::{Outcome, Recents};
use purrminal_config::{Config, Profile, ProfileKind};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Ssh,
    Serial,
    Telnet,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Ssh => "SSH",
            Kind::Serial => "SERIAL",
            Kind::Telnet => "TELNET",
        }
    }
    fn parse(s: &str) -> Option<Kind> {
        match s {
            "ssh" => Some(Kind::Ssh),
            "serial" | "com" => Some(Kind::Serial),
            "telnet" => Some(Kind::Telnet),
            _ => None,
        }
    }
}

/// One remote profile, flattened for display.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    /// `host:port`, `/dev/ttyUSB0 @ 115200`, …
    pub address: String,
    pub user: Option<String>,
    pub group: Option<String>,
    /// `Prod / Databases`
    pub group_path: Option<String>,
    pub tags: Vec<String>,
    pub favorite: bool,
    pub color: Option<String>,
    /// SSH jump host profile name, if any.
    pub via: Option<String>,
    pub forwards: usize,
    /// Read from `~/.ssh/config`, not saved in Purrminal's config yet.
    pub imported: bool,
}

impl Entry {
    pub fn from_profile(p: &Profile, config: &Config) -> Option<Entry> {
        let (kind, address, user, via, forwards) = match &p.kind {
            ProfileKind::Local(_) => return None,
            ProfileKind::Ssh(o) => {
                let host = if o.host.contains(':') { format!("[{}]", o.host) } else { o.host.clone() };
                let via = o.jump_host.as_ref().map(|j| config.profile(j).map(|p| p.name.clone()).unwrap_or_else(|| j.clone()));
                (Kind::Ssh, format!("{host}:{}", o.port), (!o.user.is_empty()).then(|| o.user.clone()), via, o.forwarded_ports.len())
            }
            ProfileKind::Serial(o) => (Kind::Serial, format!("{} @ {}", o.port, o.baudrate), None, None, 0),
            ProfileKind::Telnet(o) => (Kind::Telnet, format!("{}:{}", o.host, o.port), None, None, 0),
        };
        Some(Entry {
            id: p.id.clone(),
            name: p.name.clone(),
            kind,
            address,
            user,
            group: p.group.clone(),
            group_path: p.group.as_deref().map(|g| group_path(config, g)),
            tags: p.tags.clone(),
            favorite: p.favorite,
            color: p.color.clone(),
            via,
            forwards,
            imported: false,
        })
    }

    /// `user@host:port` or the address.
    pub fn target(&self) -> String {
        match &self.user {
            Some(u) => format!("{u}@{}", self.address),
            None => self.address.clone(),
        }
    }
}

/// `Parent / Child` for a group id (cycle-safe).
pub fn group_path(config: &Config, id: &str) -> String {
    let mut parts = vec![];
    let mut seen = HashSet::new();
    let mut cur = Some(id.to_string());
    while let Some(g) = cur {
        if !seen.insert(g.clone()) {
            break;
        }
        match config.groups.iter().find(|x| x.id == g) {
            Some(x) => {
                parts.push(x.name.clone());
                cur = x.parent_group_id.clone();
            }
            None => {
                parts.push(g);
                cur = None;
            }
        }
    }
    parts.reverse();
    parts.join(" / ")
}

/// Parsed search query.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    pub text: Vec<String>,
    pub tags: Vec<String>,
    pub kinds: Vec<Kind>,
    pub favorites: bool,
    pub groups: Vec<String>,
}

impl Filter {
    pub fn parse(q: &str) -> Filter {
        let mut f = Filter::default();
        for w in q.split_whitespace() {
            let lw = w.to_lowercase();
            if let Some(t) = lw.strip_prefix('#') {
                if !t.is_empty() {
                    f.tags.push(t.into());
                }
            } else if let Some(g) = lw.strip_prefix('@') {
                if !g.is_empty() {
                    f.groups.push(g.into());
                }
            } else if lw == "is:fav" || lw == "is:favorite" || lw == "★" {
                f.favorites = true;
            } else if let Some(k) = lw.strip_prefix("type:").and_then(Kind::parse) {
                f.kinds.push(k);
            } else if let Some(k) = lw.strip_suffix(':').and_then(Kind::parse) {
                f.kinds.push(k);
            } else {
                f.text.push(lw);
            }
        }
        f
    }

    pub fn is_empty(&self) -> bool {
        *self == Filter::default()
    }

    /// `None` = no match; otherwise score (higher is better) and the
    /// matched char indices in `entry.name` for highlighting.
    pub fn matches(&self, e: &Entry) -> Option<(i32, Vec<usize>)> {
        if self.favorites && !e.favorite {
            return None;
        }
        if !self.kinds.is_empty() && !self.kinds.contains(&e.kind) {
            return None;
        }
        for t in &self.tags {
            if !e.tags.iter().any(|x| x.to_lowercase().starts_with(t.as_str())) {
                return None;
            }
        }
        for g in &self.groups {
            if !e.group_path.as_deref().is_some_and(|p| p.to_lowercase().contains(g.as_str())) {
                return None;
            }
        }
        let mut score = 0;
        let mut hl = vec![];
        for t in &self.text {
            if let Some((s, idx)) = fuzzy(t, &e.name) {
                score += s + 20;
                hl.extend(idx);
                continue;
            }
            let others = [Some(e.address.as_str()), e.user.as_deref(), e.group_path.as_deref()];
            let best = others
                .iter()
                .flatten()
                .map(|h| *h)
                .chain(e.tags.iter().map(String::as_str))
                // Addresses and labels match as substrings only: a fuzzy
                // "10.0.1" would otherwise hit every host in 10.0.x.
                .filter(|h| h.to_lowercase().contains(t.as_str()))
                .filter_map(|h| fuzzy(t, h).map(|(s, _)| s))
                .max()?;
            score += best;
        }
        if e.favorite {
            score += 3;
        }
        hl.sort_unstable();
        hl.dedup();
        Some((score, hl))
    }
}

/// Case-insensitive subsequence match. Rewards contiguous runs, word starts
/// and a prefix match; returns matched char indices in `hay`.
pub fn fuzzy(needle: &str, hay: &str) -> Option<(i32, Vec<usize>)> {
    if needle.is_empty() {
        return Some((0, vec![]));
    }
    let h: Vec<char> = hay.chars().collect();
    let n: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    // Prefer a contiguous substring if there is one.
    let hl: Vec<char> = h.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
    if let Some(pos) = hl.windows(n.len()).position(|w| w == n.as_slice()) {
        let start_bonus = if pos == 0 { 30 } else if is_boundary(&h, pos) { 15 } else { 0 };
        return Some((60 + n.len() as i32 * 4 + start_bonus - pos as i32 / 4, (pos..pos + n.len()).collect()));
    }
    let mut idx = Vec::with_capacity(n.len());
    let mut score = 0;
    let mut j = 0;
    let mut last: Option<usize> = None;
    for (i, c) in hl.iter().enumerate() {
        if j < n.len() && *c == n[j] {
            score += 2;
            if last == Some(i.wrapping_sub(1)) {
                score += 4;
            }
            if is_boundary(&h, i) {
                score += 6;
            }
            idx.push(i);
            last = Some(i);
            j += 1;
        }
    }
    if j < n.len() {
        return None;
    }
    let spread = (idx.last().unwrap() - idx[0]) as i32;
    Some((score - spread / 3, idx))
}

fn is_boundary(h: &[char], i: usize) -> bool {
    i == 0 || {
        let p = h[i - 1];
        !p.is_alphanumeric() || (p.is_lowercase() && h[i].is_uppercase())
    }
}

/// Collapse state belongs to a built-in section or a configured group.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CatalogSection {
    Results,
    Favorites,
    Recent,
    Ungrouped,
    Imported,
    Named(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CatalogRow {
    Header { key: CatalogSection, title: String, count: usize, collapsed: bool, depth: usize },
    Profile { id: String, depth: usize, highlight: Vec<usize> },
}

impl CatalogRow {
    pub fn profile_id(&self) -> Option<&str> {
        match self {
            CatalogRow::Profile { id, .. } => Some(id),
            _ => None,
        }
    }
}

const RECENT_LIMIT: usize = 5;

#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub entries: Vec<Entry>,
    /// (id, name, parent) in config order.
    groups: Vec<(String, String, Option<String>)>,
}

impl Catalog {
    pub fn new(config: &Config) -> Catalog {
        Catalog {
            entries: config.profiles.iter().filter_map(|p| Entry::from_profile(p, config)).collect(),
            groups: config.groups.iter().map(|g| (g.id.clone(), g.name.clone(), g.parent_group_id.clone())).collect(),
        }
    }

    /// The catalog plus not-yet-saved hosts from `~/.ssh/config`.
    pub fn with_imports(config: &Config, imports: &[Profile]) -> Catalog {
        let mut c = Catalog::new(config);
        c.entries.extend(imports.iter().filter(|p| config.profile(&p.id).is_none()).filter_map(|p| {
            let mut e = Entry::from_profile(p, config)?;
            e.imported = true;
            e.group = None;
            e.group_path = None;
            if let Some(j) = imports.iter().find(|x| Some(&x.id) == match &p.kind { ProfileKind::Ssh(o) => o.jump_host.as_ref(), _ => None }) {
                e.via = Some(j.name.clone());
            }
            Some(e)
        }));
        c
    }

    pub fn imported(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|e| e.imported)
    }

    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    pub fn all_tags(&self) -> Vec<(String, usize)> {
        let mut m: BTreeMap<String, usize> = BTreeMap::new();
        for t in self.entries.iter().flat_map(|e| &e.tags) {
            *m.entry(t.clone()).or_default() += 1;
        }
        m.into_iter().collect()
    }

    pub fn count(&self, kind: Kind) -> usize {
        self.entries.iter().filter(|e| e.kind == kind).count()
    }

    /// The visible rows for a query.
    pub fn rows(&self, query: &str, recents: &Recents, collapsed: &HashSet<CatalogSection>) -> Vec<CatalogRow> {
        let filter = Filter::parse(query);
        let mut rows = vec![];
        if !filter.is_empty() {
            let mut hits: Vec<(i32, u64, &Entry, Vec<usize>)> = self
                .entries
                .iter()
                .filter_map(|e| {
                    filter.matches(e).map(|(s, hl)| (s, recents.get(&e.id).map(|r| r.at).unwrap_or(0), e, hl))
                })
                .collect();
            hits.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.name.cmp(&b.2.name)));
            rows.push(CatalogRow::Header { key: CatalogSection::Results, title: "Results".into(), count: hits.len(), collapsed: false, depth: 0 });
            rows.extend(hits.into_iter().map(|(_, _, e, hl)| CatalogRow::Profile { id: e.id.clone(), depth: 0, highlight: hl }));
            return rows;
        }
        let section = |key: CatalogSection, title: &str, ids: Vec<&str>, depth: usize, rows: &mut Vec<CatalogRow>| {
            if ids.is_empty() {
                return;
            }
            let c = collapsed.contains(&key);
            rows.push(CatalogRow::Header { key, title: title.into(), count: ids.len(), collapsed: c, depth });
            if !c {
                rows.extend(ids.into_iter().map(|id| CatalogRow::Profile { id: id.into(), depth, highlight: vec![] }));
            }
        };
        let mut favs: Vec<&Entry> = self.entries.iter().filter(|e| e.favorite && !e.imported).collect();
        favs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        section(CatalogSection::Favorites, "Favorites", favs.iter().map(|e| e.id.as_str()).collect(), 0, &mut rows);
        let recent: Vec<&str> = recents
            .most_recent(usize::MAX)
            .into_iter()
            // Favorites already sit one section up; Recent lists the rest.
            .filter(|id| self.entry(id).is_some_and(|e| !e.favorite))
            .filter(|id| recents.get(id).is_some_and(|r| r.outcome == Outcome::Connected || r.count > 0))
            .take(RECENT_LIMIT)
            .collect();
        section(CatalogSection::Recent, "Recent", recent, 0, &mut rows);
        // Groups as a tree, in config order; skip unknown parents' cycles.
        let mut visited = HashSet::new();
        let roots: Vec<String> = self
            .groups
            .iter()
            .filter(|(_, _, p)| p.as_ref().is_none_or(|p| !self.groups.iter().any(|g| &g.0 == p)))
            .map(|g| g.0.clone())
            .collect();
        for r in roots {
            self.group_rows(&r, 0, collapsed, &mut visited, &mut rows);
        }
        // Profiles naming a group id that doesn't exist, or none at all.
        let mut loose: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|e| !e.imported && e.group.as_ref().is_none_or(|g| !self.groups.iter().any(|x| &x.0 == g)))
            .collect();
        loose.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        section(CatalogSection::Ungrouped, "Ungrouped", loose.iter().map(|e| e.id.as_str()).collect(), 0, &mut rows);
        let imported: Vec<&str> = self.imported().map(|e| e.id.as_str()).collect();
        section(CatalogSection::Imported, "From ~/.ssh/config", imported, 0, &mut rows);
        rows
    }

    fn subtree_count(&self, id: &str, seen: &mut HashSet<String>) -> usize {
        if !seen.insert(id.to_string()) {
            return 0;
        }
        let own = self.entries.iter().filter(|e| e.group.as_deref() == Some(id)).count();
        let kids: Vec<String> = self.groups.iter().filter(|g| g.2.as_deref() == Some(id)).map(|g| g.0.clone()).collect();
        own + kids.iter().map(|k| self.subtree_count(k, seen)).sum::<usize>()
    }

    fn group_rows(&self, id: &str, depth: usize, collapsed: &HashSet<CatalogSection>, visited: &mut HashSet<String>, rows: &mut Vec<CatalogRow>) {
        if !visited.insert(id.to_string()) {
            return;
        }
        let name = self.groups.iter().find(|g| g.0 == id).map(|g| g.1.clone()).unwrap_or_default();
        let count = self.subtree_count(id, &mut HashSet::new());
        if count == 0 {
            return;
        }
        let key = CatalogSection::Named(id.into());
        let c = collapsed.contains(&key);
        rows.push(CatalogRow::Header { key, title: name, count, collapsed: c, depth });
        if c {
            return;
        }
        let mut own: Vec<&Entry> = self.entries.iter().filter(|e| e.group.as_deref() == Some(id)).collect();
        own.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        rows.extend(own.into_iter().map(|e| CatalogRow::Profile { id: e.id.clone(), depth: depth + 1, highlight: vec![] }));
        let kids: Vec<String> = self.groups.iter().filter(|g| g.2.as_deref() == Some(id)).map(|g| g.0.clone()).collect();
        for k in kids {
            self.group_rows(&k, depth + 1, collapsed, visited, rows);
        }
    }
}

/// Keyboard selection over rows: skips headers, wraps around.
pub fn step_selection(rows: &[CatalogRow], current: Option<usize>, delta: i32) -> Option<usize> {
    let selectable: Vec<usize> = rows.iter().enumerate().filter(|(_, r)| r.profile_id().is_some()).map(|(i, _)| i).collect();
    if selectable.is_empty() {
        return None;
    }
    let pos = current.and_then(|c| selectable.iter().position(|&i| i == c));
    let n = selectable.len() as i32;
    let next = match pos {
        None if delta >= 0 => 0,
        None => n - 1,
        Some(p) => (p as i32 + delta).rem_euclid(n),
    };
    Some(selectable[next as usize])
}

/// Tabby pages stop at the first or last option before wrapping on the next key.
pub fn page_selection(rows: &[CatalogRow], current: Option<usize>, forward: bool) -> Option<usize> {
    const PAGE: usize = 10;
    let selectable = |&i: &usize| rows[i].profile_id().is_some();
    let current = current.filter(|&i| rows.get(i).and_then(CatalogRow::profile_id).is_some());
    if forward {
        current.and_then(|i| (i + 1..rows.len()).filter(selectable).take(PAGE).last())
            .or_else(|| (0..rows.len()).find(selectable))
    } else {
        current.and_then(|i| (0..i).rev().filter(selectable).take(PAGE).last())
            .or_else(|| (0..rows.len()).rfind(selectable))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use purrminal_config::{ProfileGroup, SerialOptions, SshOptions, TelnetOptions};

    fn ssh(id: &str, name: &str, host: &str, group: Option<&str>, tags: &[&str], fav: bool) -> Profile {
        let mut p = Profile::new(id, name, ProfileKind::Ssh(SshOptions { host: host.into(), user: "ops".into(), ..Default::default() }));
        p.group = group.map(Into::into);
        p.tags = tags.iter().map(|t| t.to_string()).collect();
        p.favorite = fav;
        p
    }

    fn config() -> Config {
        let mut c = Config::default();
        c.groups = vec![
            ProfileGroup { id: "prod".into(), name: "Production".into(), ..Default::default() },
            ProfileGroup { id: "db".into(), name: "Databases".into(), parent_group_id: Some("prod".into()), ..Default::default() },
            ProfileGroup { id: "lab".into(), name: "Lab".into(), ..Default::default() },
            ProfileGroup { id: "empty".into(), name: "Empty".into(), ..Default::default() },
        ];
        c.profiles.extend([
            ssh("ssh:web1", "web-01", "10.0.0.11", Some("prod"), &["web", "nginx"], true),
            ssh("ssh:pg", "pg-primary", "10.0.1.5", Some("db"), &["db", "postgres"], false),
            ssh("ssh:bastion", "Bastion", "jump.example", None, &[], false),
            Profile::new("serial:uart", "Bench UART", ProfileKind::Serial(SerialOptions { port: "/dev/ttyUSB0".into(), ..Default::default() })),
            Profile::new("telnet:sw", "Core switch", ProfileKind::Telnet(TelnetOptions { host: "sw1".into(), ..Default::default() })),
        ]);
        c.profiles[4].group = Some("lab".into());
        c.profiles[5].group = Some("lab".into());
        c
    }

    fn ids(rows: &[CatalogRow]) -> Vec<String> {
        rows.iter()
            .map(|r| match r {
                CatalogRow::Header { title, count, depth, .. } => format!("{}#{title}({count})", "  ".repeat(*depth)),
                CatalogRow::Profile { id, depth, .. } => format!("{}{id}", "  ".repeat(*depth)),
            })
            .collect()
    }

    #[test]
    fn excludes_local_and_flattens() {
        let c = config();
        let cat = Catalog::new(&c);
        assert_eq!(cat.entries.len(), 5);
        let pg = cat.entry("ssh:pg").unwrap();
        assert_eq!(pg.group_path.as_deref(), Some("Production / Databases"));
        assert_eq!(pg.target(), "ops@10.0.1.5:22");
        assert_eq!(cat.entry("serial:uart").unwrap().address, "/dev/ttyUSB0 @ 115200");
        assert_eq!(cat.count(Kind::Ssh), 3);
        assert_eq!(cat.all_tags().len(), 4);
    }

    #[test]
    fn grouped_tree_with_sections() {
        let c = config();
        let cat = Catalog::new(&c);
        let mut r = Recents::default();
        r.record("ssh:bastion", 50, Outcome::Connected, None);
        r.record("ssh:pg", 10, Outcome::Failed("x".into()), None);
        r.record("ssh:web1", 60, Outcome::Connected, None);
        let rows = cat.rows("", &r, &HashSet::new());
        // web1 is a favorite: it is not repeated under Recent.
        assert_eq!(
            ids(&rows),
            vec![
                "#Favorites(1)", "ssh:web1",
                "#Recent(1)", "ssh:bastion",
                "#Production(2)", "  ssh:web1", "  #Databases(1)", "    ssh:pg",
                "#Lab(2)", "  serial:uart", "  telnet:sw",
                "#Ungrouped(1)", "ssh:bastion",
            ]
        );
        let collapsed = [CatalogSection::Named("prod".into()), CatalogSection::Favorites].into();
        let rows = cat.rows("", &r, &collapsed);
        assert_eq!(ids(&rows)[..4], ["#Favorites(1)", "#Recent(1)", "ssh:bastion", "#Production(2)"]);
        assert_eq!(ids(&rows)[4], "#Lab(2)");
    }

    #[test]
    fn named_and_generated_sections_fold_independently_even_with_the_same_legacy_key() {
        use CatalogSection::{Named, Results, Ungrouped};

        let group_id = "§ungrouped";
        let mut cfg = Config::default();
        cfg.groups = vec![ProfileGroup { id: group_id.into(), name: "Ungrouped".into(), ..Default::default() }];
        let mut named = Profile::new("serial:named", "Named fixture", ProfileKind::Serial(SerialOptions::default()));
        named.group = Some(group_id.into());
        let loose = Profile::new("serial:loose", "Loose fixture", ProfileKind::Serial(SerialOptions::default()));
        cfg.profiles.extend([named, loose]);

        let catalog = Catalog::new(&cfg);
        let recents = Recents::default();
        let keys = [(Named(group_id.into()), "serial:named", 1), (Ungrouped, "serial:loose", 0)];
        for mask in 0..4 {
            let collapsed: HashSet<_> = keys.iter().enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, (key, _, _))| key.clone()).collect();
            let expected: Vec<_> = keys.iter().flat_map(|(key, id, depth)| {
                let folded = collapsed.contains(key);
                let header = CatalogRow::Header { key: key.clone(), title: "Ungrouped".into(), count: 1, collapsed: folded, depth: 0 };
                let profile = (!folded).then(|| CatalogRow::Profile { id: (*id).into(), depth: *depth, highlight: vec![] });
                std::iter::once(header).chain(profile)
            }).collect();
            assert_eq!(catalog.rows("", &recents, &collapsed), expected, "mask {mask}");
            let filtered = catalog.rows("@ungrouped", &recents, &collapsed);
            assert!(matches!(filtered.first(), Some(CatalogRow::Header { key: Results, count: 1, collapsed: false, .. })));
            assert_eq!(filtered.iter().filter_map(CatalogRow::profile_id).collect::<Vec<_>>(), ["serial:named"]);
        }
    }

    #[test]
    fn ssh_config_imports_get_their_own_section() {
        let c = config();
        let imports = crate::sshconfig::to_profiles(&crate::sshconfig::parse("Host jump\n HostName j.example\nHost app\n HostName 10.9.9.9\n ProxyJump jump\n"), &c, None);
        let cat = Catalog::with_imports(&c, &imports);
        let rows = cat.rows("", &Recents::default(), &HashSet::new());
        let ids = ids(&rows);
        let at = ids.iter().position(|r| r.starts_with("#From ~/.ssh/config")).unwrap();
        assert_eq!(ids[at..], ["#From ~/.ssh/config(2)", "ssh:cfg-jump", "ssh:cfg-app"]);
        assert!(!ids[..at].iter().any(|r| r.contains("cfg-")), "not listed as ungrouped");
        assert_eq!(cat.entry("ssh:cfg-app").unwrap().via.as_deref(), Some("jump"));
        let hits = cat.rows("10.9", &Recents::default(), &HashSet::new());
        assert_eq!(hits.len(), 2, "imports are searchable");
    }

    #[test]
    fn search_language() {
        let c = config();
        let cat = Catalog::new(&c);
        let r = Recents::default();
        let none = HashSet::new();
        let hits = |q: &str| ids(&cat.rows(q, &r, &none)[1..]);
        assert_eq!(hits("pg"), vec!["ssh:pg"]);
        assert_eq!(hits("#post"), vec!["ssh:pg"]);
        assert_eq!(hits("type:serial"), vec!["serial:uart"]);
        assert_eq!(hits("telnet:"), vec!["telnet:sw"]);
        assert_eq!(hits("is:fav"), vec!["ssh:web1"]);
        assert_eq!(hits("@databases"), vec!["ssh:pg"]);
        let mut prod = hits("@prod");
        prod.sort();
        assert_eq!(prod, vec!["ssh:pg", "ssh:web1"]);
        assert_eq!(hits("10.0.1"), vec!["ssh:pg"]);
        assert_eq!(hits("jump"), vec!["ssh:bastion"]);
        assert!(hits("zzzz").is_empty());
        // Name matches outrank address matches and carry highlights.
        let rows = cat.rows("web", &r, &none);
        assert_eq!(rows[1], CatalogRow::Profile { id: "ssh:web1".into(), depth: 0, highlight: vec![0, 1, 2] });
        assert_eq!(rows[0], CatalogRow::Header { key: CatalogSection::Results, title: "Results".into(), count: 1, collapsed: false, depth: 0 });
    }

    #[test]
    fn fuzzy_scoring() {
        assert_eq!(fuzzy("pp", "pg-primary").unwrap().1, vec![0, 3]);
        assert!(fuzzy("pgp", "pg-primary").unwrap().0 > fuzzy("pgp", "xpxgxp").unwrap().0);
        assert!(fuzzy("bas", "Bastion").unwrap().0 > fuzzy("bas", "a-bastion").unwrap().0);
        assert!(fuzzy("xyz", "Bastion").is_none());
        assert_eq!(fuzzy("", "abc"), Some((0, vec![])));
        assert_eq!(fuzzy("PG", "pg").unwrap().1, vec![0, 1]);
    }

    #[test]
    fn selection_skips_headers_and_wraps() {
        let rows = vec![
            CatalogRow::Header { key: CatalogSection::Named("a".into()), title: "A".into(), count: 2, collapsed: false, depth: 0 },
            CatalogRow::Profile { id: "1".into(), depth: 0, highlight: vec![] },
            CatalogRow::Header { key: CatalogSection::Named("b".into()), title: "B".into(), count: 1, collapsed: false, depth: 0 },
            CatalogRow::Profile { id: "2".into(), depth: 0, highlight: vec![] },
        ];
        assert_eq!(step_selection(&rows, None, 1), Some(1));
        assert_eq!(step_selection(&rows, None, -1), Some(3));
        assert_eq!(step_selection(&rows, Some(1), 1), Some(3));
        assert_eq!(step_selection(&rows, Some(3), 1), Some(1));
        assert_eq!(step_selection(&rows, Some(1), -1), Some(3));
        assert_eq!(step_selection(&rows[..1], None, 1), None);
    }

    #[test]
    fn paging_clamps_before_wrapping() {
        let mut rows = Vec::new();
        for i in 0..13 {
            rows.push(CatalogRow::Header {
                key: CatalogSection::Named(i.to_string()), title: i.to_string(),
                count: 1, collapsed: false, depth: 0,
            });
            rows.push(CatalogRow::Profile { id: "repeated".into(), depth: 1, highlight: vec![] });
        }
        let eight = &rows[..16];
        assert_eq!(page_selection(eight, Some(5), true), Some(15));
        assert_eq!(page_selection(eight, Some(15), true), Some(1));
        assert_eq!(page_selection(eight, Some(5), false), Some(1));
        assert_eq!(page_selection(eight, Some(1), false), Some(15));
        assert_eq!(page_selection(&rows, Some(1), true), Some(21));
        assert_eq!(page_selection(&rows, Some(25), false), Some(5));
        for stale in [None, Some(4), Some(usize::MAX)] {
            assert_eq!(page_selection(&rows, stale, true), Some(1));
            assert_eq!(page_selection(&rows, stale, false), Some(25));
        }
        assert_eq!(page_selection(&[], None, true), None);
        assert_eq!(page_selection(&rows[..1], Some(0), false), None);
        assert_eq!(page_selection(&rows[..2], Some(1), true), Some(1));
    }

    #[test]
    fn group_cycles_do_not_hang() {
        let mut c = config();
        c.groups.push(ProfileGroup { id: "x".into(), name: "X".into(), parent_group_id: Some("y".into()), ..Default::default() });
        c.groups.push(ProfileGroup { id: "y".into(), name: "Y".into(), parent_group_id: Some("x".into()), ..Default::default() });
        c.profiles[1].group = Some("x".into());
        assert_eq!(group_path(&c, "x"), "Y / X");
        let _ = Catalog::new(&c).rows("", &Recents::default(), &HashSet::new());
    }
}
