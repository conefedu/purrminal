//! OpenSSH client config (`~/.ssh/config`) import.
//!
//! Supports the subset that maps onto a Purrminal SSH profile: `Host`
//! (several aliases, wildcard defaults such as `Host *`), `HostName`,
//! `User`, `Port`, `IdentityFile`, `ProxyJump`, `ForwardAgent`,
//! `LocalForward`, `RemoteForward`, `DynamicForward` and `Include`.
//! OpenSSH's "first value wins" rule applies; `Match` blocks are skipped.

use purrminal_config::{Config, ForwardedPort, PortForwardType, Profile, ProfileKind, SshAuth, SshOptions};
use std::path::{Path, PathBuf};

/// The settings resolved for one concrete `Host` alias.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostEntry {
    pub alias: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_files: Vec<String>,
    pub proxy_jump: Option<String>,
    pub forward_agent: bool,
    pub forwards: Vec<ForwardedPort>,
    /// Keywords we read but cannot represent (for an import note).
    pub ignored: Vec<String>,
}

#[derive(Debug, Clone)]
struct Block {
    patterns: Vec<String>,
    /// `(lower-case keyword, value)` in file order.
    lines: Vec<(String, String)>,
}

/// Parses config text; `include` loads `Include` targets (already expanded paths).
pub fn parse_with(text: &str, home: Option<&Path>, include: &mut dyn FnMut(&Path) -> Option<String>) -> Vec<HostEntry> {
    let mut blocks = vec![Block { patterns: vec!["*".into()], lines: vec![] }];
    collect(text, home, include, &mut blocks, 0);
    resolve(&blocks)
}

/// Parses config text without following `Include`.
pub fn parse(text: &str) -> Vec<HostEntry> {
    parse_with(text, None, &mut |_| None)
}

/// Reads `~/.ssh/config` (and its includes) from disk.
pub fn load_user_config(home: &Path) -> Vec<HostEntry> {
    let path = home.join(".ssh").join("config");
    let Ok(text) = std::fs::read_to_string(&path) else { return vec![] };
    parse_with(&text, Some(home), &mut |p| std::fs::read_to_string(p).ok())
}

fn split_kv(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let idx = line.find(|c: char| c.is_whitespace() || c == '=')?;
    let key = line[..idx].to_ascii_lowercase();
    let rest = line[idx..].trim_start_matches(|c: char| c.is_whitespace() || c == '=').trim();
    let value = rest.strip_prefix('"').and_then(|r| r.strip_suffix('"')).unwrap_or(rest);
    Some((key, value.to_string()))
}

fn collect(text: &str, home: Option<&Path>, include: &mut dyn FnMut(&Path) -> Option<String>, blocks: &mut Vec<Block>, depth: usize) {
    for raw in text.lines() {
        let Some((k, v)) = split_kv(raw) else { continue };
        match k.as_str() {
            "host" => blocks.push(Block { patterns: v.split_whitespace().map(str::to_string).collect(), lines: vec![] }),
            // Conditional blocks need runtime facts; never match them.
            "match" => blocks.push(Block { patterns: vec![], lines: vec![] }),
            "include" if depth < 8 => {
                for target in v.split_whitespace() {
                    for path in include_paths(target, home) {
                        if let Some(t) = include(&path) {
                            collect(&t, home, include, blocks, depth + 1);
                        }
                    }
                }
            }
            _ => blocks.last_mut().unwrap().lines.push((k, v)),
        }
    }
}

fn include_paths(target: &str, home: Option<&Path>) -> Vec<PathBuf> {
    let expanded = expand_home(target, home);
    let path = if Path::new(&expanded).is_absolute() {
        PathBuf::from(&expanded)
    } else {
        match home {
            Some(h) => h.join(".ssh").join(&expanded),
            None => PathBuf::from(&expanded),
        }
    };
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    if !name.contains('*') && !name.contains('?') {
        return vec![path];
    }
    let Some(dir) = path.parent() else { return vec![] };
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| glob(&name, &n.to_string_lossy()))).collect())
        .unwrap_or_default();
    out.sort();
    out
}

fn expand_home(s: &str, home: Option<&Path>) -> String {
    match (s.strip_prefix("~/"), home) {
        (Some(rest), Some(h)) => h.join(rest).to_string_lossy().into_owned(),
        _ => s.to_string(),
    }
}

/// OpenSSH-style pattern match (`*`, `?`), case-insensitive.
pub fn glob(pattern: &str, text: &str) -> bool {
    fn go(p: &[char], t: &[char]) -> bool {
        match (p.first(), t.first()) {
            (None, None) => true,
            (Some('*'), _) => go(&p[1..], t) || (!t.is_empty() && go(p, &t[1..])),
            (Some('?'), Some(_)) => go(&p[1..], &t[1..]),
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b) && go(&p[1..], &t[1..]),
            _ => false,
        }
    }
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    go(&p, &t)
}

fn block_matches(patterns: &[String], alias: &str) -> bool {
    let mut hit = false;
    for p in patterns {
        if let Some(neg) = p.strip_prefix('!') {
            if glob(neg, alias) {
                return false;
            }
        } else if glob(p, alias) {
            hit = true;
        }
    }
    hit
}

fn is_concrete(p: &str) -> bool {
    !p.contains(['*', '?', '!'])
}

fn resolve(blocks: &[Block]) -> Vec<HostEntry> {
    let mut aliases: Vec<String> = vec![];
    for b in blocks {
        for p in &b.patterns {
            if is_concrete(p) && !aliases.iter().any(|a| a == p) {
                aliases.push(p.clone());
            }
        }
    }
    aliases
        .into_iter()
        .map(|alias| {
            let mut e = HostEntry { alias: alias.clone(), ..Default::default() };
            let mut seen_forward_agent = false;
            for b in blocks.iter().filter(|b| block_matches(&b.patterns, &alias)) {
                for (k, v) in &b.lines {
                    match k.as_str() {
                        "hostname" => {
                            e.hostname.get_or_insert_with(|| v.replace("%h", &alias));
                        }
                        "user" => {
                            e.user.get_or_insert_with(|| v.clone());
                        }
                        "port" => {
                            if e.port.is_none() {
                                e.port = v.parse().ok();
                            }
                        }
                        // IdentityFile accumulates (all are tried).
                        "identityfile" => {
                            if !e.identity_files.contains(v) {
                                e.identity_files.push(v.clone());
                            }
                        }
                        "proxyjump" => {
                            e.proxy_jump.get_or_insert_with(|| v.clone());
                        }
                        "forwardagent" if !seen_forward_agent => {
                            seen_forward_agent = true;
                            e.forward_agent = v.eq_ignore_ascii_case("yes");
                        }
                        "localforward" | "remoteforward" | "dynamicforward" => {
                            if let Some(f) = forward(k, v) {
                                e.forwards.push(f);
                            }
                        }
                        "proxycommand" | "certificatefile" | "localcommand" | "remotecommand" => {
                            if !e.ignored.contains(k) {
                                e.ignored.push(k.clone());
                            }
                        }
                        _ => {}
                    }
                }
            }
            e
        })
        .collect()
}

fn bind(s: &str) -> Option<(String, u16)> {
    match s.rsplit_once(':') {
        Some((h, p)) => Some((h.trim_matches(['[', ']']).to_string(), p.parse().ok()?)),
        None => Some(("127.0.0.1".into(), s.parse().ok()?)),
    }
}

fn forward(kind: &str, v: &str) -> Option<ForwardedPort> {
    let mut parts = v.split_whitespace();
    let (host, port) = bind(parts.next()?)?;
    let (kind, target_address, target_port) = match kind {
        "dynamicforward" => (PortForwardType::Dynamic, String::new(), 0),
        k => {
            let (th, tp) = parts.next()?.rsplit_once(':')?;
            (if k == "localforward" { PortForwardType::Local } else { PortForwardType::Remote }, th.trim_matches(['[', ']']).to_string(), tp.parse().ok()?)
        }
    };
    Some(ForwardedPort { kind, host, port, target_address, target_port, description: "ssh_config".into() })
}

/// Profile id used for an imported alias.
pub fn profile_id(alias: &str) -> String {
    let slug: String = alias.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c.to_ascii_lowercase() } else { '-' }).collect();
    format!("ssh:cfg-{slug}")
}

/// Turns entries into profiles, skipping aliases the config already covers
/// (same id, or same host + port + user). Jump aliases become `jump_host`
/// links when the target is imported too (or already a profile).
pub fn to_profiles(entries: &[HostEntry], config: &Config, home: Option<&Path>) -> Vec<Profile> {
    // Which saved profile (if any) already covers an alias.
    let covered = |e: &HostEntry| -> Option<String> {
        let id = profile_id(&e.alias);
        if config.profile(&id).is_some() {
            return Some(id);
        }
        let host = e.hostname.clone().unwrap_or_else(|| e.alias.clone());
        let port = e.port.unwrap_or(22);
        let user = e.user.clone().unwrap_or_default();
        config.profiles.iter().find(|p| match &p.kind {
            ProfileKind::Ssh(o) => o.host.eq_ignore_ascii_case(&host) && o.port == port && (o.user == user || user.is_empty()),
            _ => false,
        }).map(|p| p.id.clone())
    };
    let mut out = vec![];
    for e in entries {
        if covered(e).is_some() {
            continue;
        }
        let id = profile_id(&e.alias);
        let host = e.hostname.clone().unwrap_or_else(|| e.alias.clone());
        let port = e.port.unwrap_or(22);
        let user = e.user.clone().unwrap_or_default();
        let jump_host = e.proxy_jump.as_deref().filter(|j| !j.eq_ignore_ascii_case("none")).and_then(|j| {
            let first = j.split(',').next()?.trim();
            let target = entries.iter().find(|x| x.alias == first)?;
            Some(covered(target).unwrap_or_else(|| profile_id(first)))
        });
        let opts = SshOptions {
            host,
            port,
            user,
            auth: if e.identity_files.is_empty() { None } else { Some(SshAuth::PublicKey) },
            private_keys: e.identity_files.iter().map(|f| expand_home(f, home)).collect(),
            agent_forward: e.forward_agent,
            jump_host,
            forwarded_ports: e.forwards.clone(),
            ..Default::default()
        };
        let mut p = Profile::new(&id, &e.alias, ProfileKind::Ssh(opts));
        p.tags = vec!["ssh_config".into()];
        out.push(p);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
# global defaults come last in practice; first value wins
Host bastion
    HostName bastion.example.net
    User ops
    Port 2222
    IdentityFile ~/.ssh/id_ops

Host db-* web1 !web9
    User deploy
    ProxyJump bastion
    LocalForward 15432 db.internal:5432

Host web1
    HostName 10.0.0.11
    User ignored-because-first-wins
    ForwardAgent yes
    DynamicForward 1080
    RemoteForward 0.0.0.0:9000 localhost:3000

Match host foo
    User nope

Host *.corp
    User corp

Host *
    User fallback
    IdentityFile ~/.ssh/id_ed25519
    ProxyCommand nc %h %p
"#;

    #[test]
    fn resolves_first_value_wins_and_wildcards() {
        let e = parse(SAMPLE);
        let names: Vec<&str> = e.iter().map(|x| x.alias.as_str()).collect();
        assert_eq!(names, ["bastion", "web1"], "wildcards and negations are not hosts");
        let b = &e[0];
        assert_eq!(b.hostname.as_deref(), Some("bastion.example.net"));
        assert_eq!((b.user.as_deref(), b.port), (Some("ops"), Some(2222)));
        assert_eq!(b.identity_files, ["~/.ssh/id_ops", "~/.ssh/id_ed25519"]);
        assert_eq!(b.ignored, ["proxycommand"]);
        let w = &e[1];
        assert_eq!(w.user.as_deref(), Some("deploy"));
        assert_eq!(w.hostname.as_deref(), Some("10.0.0.11"));
        assert_eq!(w.proxy_jump.as_deref(), Some("bastion"));
        assert!(w.forward_agent);
        assert_eq!(w.forwards.len(), 3);
        assert_eq!(w.forwards[0].kind, PortForwardType::Local);
        assert_eq!((w.forwards[0].port, w.forwards[0].target_address.as_str(), w.forwards[0].target_port), (15432, "db.internal", 5432));
        assert_eq!(w.forwards[1].kind, PortForwardType::Dynamic);
        assert_eq!((w.forwards[2].host.as_str(), w.forwards[2].port), ("0.0.0.0", 9000));
    }

    #[test]
    fn key_equals_value_quotes_and_globs() {
        let e = parse("Host=a\n  HostName = \"h a\"\n  Port=2200\n");
        assert_eq!(e[0].hostname.as_deref(), Some("h a"));
        assert_eq!(e[0].port, Some(2200));
        assert!(glob("db-*", "DB-1") && glob("w?b", "web") && !glob("w?b", "weeb"));
    }

    #[test]
    fn includes_are_followed() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("fixture home");
        let ssh = home.join(".ssh");
        std::fs::create_dir_all(&ssh).unwrap();
        std::fs::write(ssh.join("config"), "Include extra\nHost top\n").unwrap();
        std::fs::write(ssh.join("extra"), "Host inner\n HostName 1.2.3.4\n").unwrap();
        let e = load_user_config(&home);
        assert_eq!(e.iter().map(|x| x.alias.as_str()).collect::<Vec<_>>(), ["inner", "top"]);
        assert_eq!(e[0].hostname.as_deref(), Some("1.2.3.4"));
    }

    #[test]
    fn profiles_link_jumps_and_skip_existing() {
        let mut cfg = Config::default();
        cfg.profiles.push(Profile::new("ssh:mine", "mine", ProfileKind::Ssh(SshOptions { host: "bastion.example.net".into(), port: 2222, user: "ops".into(), ..Default::default() })));
        let home = tempfile::tempdir().unwrap();
        let ps = to_profiles(&parse(SAMPLE), &cfg, Some(home.path()));
        assert_eq!(ps.len(), 1, "bastion already exists as ssh:mine");
        let ProfileKind::Ssh(o) = &ps[0].kind else { panic!() };
        assert_eq!(ps[0].id, "ssh:cfg-web1");
        assert_eq!(o.jump_host.as_deref(), Some("ssh:mine"), "jump alias links to the profile that covers it");
        let keys: Vec<_> = o.private_keys.iter().map(PathBuf::from).collect();
        assert_eq!(keys, [home.path().join(".ssh").join("id_ed25519")]);
        assert!(o.agent_forward);
        assert_eq!(ps[0].tags, ["ssh_config"]);
        let all = to_profiles(&parse(SAMPLE), &Config::default(), None);
        assert_eq!(all.len(), 2);
        let ProfileKind::Ssh(o) = &all[1].kind else { panic!() };
        assert_eq!(o.jump_host.as_deref(), Some("ssh:cfg-bastion"), "imported together: links by id");
    }
}
