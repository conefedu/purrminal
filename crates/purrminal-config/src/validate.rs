use crate::*;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// The app falls back to a default for this value.
    Warning,
    /// The item is unusable (e.g. an SSH profile without a host).
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub severity: Severity,
    /// Dotted path such as `profiles[2].options.port`.
    pub path: String,
    pub message: String,
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self.severity {
            Severity::Warning => "warning",
            Severity::Error => "error",
        };
        write!(f, "{s}: {}: {}", self.path, self.message)
    }
}

const BAUD_RATES: &[u32] = &[
    110, 150, 300, 1200, 2400, 4800, 9600, 19200, 38400, 57600, 115200, 230400, 460800, 500000,
    921600, 1000000, 1500000, 2000000, 3000000,
];

struct ProfileId {
    first: usize,
    unique: bool,
}

fn profile_ids(profiles: &[Profile]) -> HashMap<&str, ProfileId> {
    let mut ids = HashMap::<&str, ProfileId>::with_capacity(profiles.len());
    for (first, profile) in profiles.iter().enumerate() {
        ids.entry(profile.id.as_str())
            .and_modify(|id| id.unique = false)
            .or_insert(ProfileId { first, unique: true });
    }
    ids
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RouteState {
    Unseen,
    Visiting,
    Clear,
    LeadsToCycle,
}

fn route_states(profiles: &[Profile], ids: &HashMap<&str, ProfileId>) -> Vec<RouteState> {
    use RouteState::*;

    let next = |i: usize| -> Option<usize> {
        let profile = &profiles[i];
        if !ids[profile.id.as_str()].unique {
            return None;
        }
        let ProfileKind::Ssh(o) = &profile.kind else {
            return None;
        };
        let target = ids.get(o.jump_host.as_deref()?)?;
        target.unique.then_some(target.first)
    };

    let mut states = vec![Unseen; profiles.len()];
    let mut path = Vec::new();
    for root in 0..profiles.len() {
        if states[root] != Unseen {
            continue;
        }
        let mut cur = Some(root);
        let terminal = loop {
            let Some(i) = cur else { break Clear };
            match states[i] {
                Unseen => {
                    states[i] = Visiting;
                    path.push(i);
                    cur = next(i);
                }
                Visiting | LeadsToCycle => break LeadsToCycle,
                Clear => break Clear,
            }
        };
        // Only this traversal contains Visiting nodes. Prefixes must inherit
        // cycle reachability too: the diagnostic applies to the whole route.
        for i in path.drain(..) {
            states[i] = terminal;
        }
    }
    states
}

// Group lookup uses the last row for each exact ID, but a diagnostic starts at
// each declaration's own parent. Only last rows can have incoming edges.
fn group_parent_cycles(groups: &[ProfileGroup], ids: &HashMap<&str, usize>) -> Vec<bool> {
    let root = groups.len();
    let mut first_child = vec![root; root + 1];
    let mut next_sibling = vec![root; root];
    for (i, group) in groups.iter().enumerate() {
        let parent = group
            .parent_group_id
            .as_deref()
            .and_then(|id| ids.get(id))
            .copied()
            .unwrap_or(root);
        next_sibling[i] = std::mem::replace(&mut first_child[parent], i);
    }

    // Reverse traversal from missing/no parent only reaches nodes that can
    // terminate. Unvisited rows lead to a parent cycle.
    let mut cycles = vec![true; root];
    let mut active = vec![false; root];
    let mut stack = vec![(root, false)];
    while let Some((i, leaving)) = stack.pop() {
        if leaving {
            active[i] = false;
            continue;
        }
        if i != root {
            let canonical = ids[groups[i].id.as_str()];
            // An earlier duplicate can hit its own ID even in a terminating
            // chain. Its canonical row will then be on this reverse path.
            cycles[i] = active[canonical];
            if canonical == i {
                active[i] = true;
                stack.push((i, true));
            }
        }
        let mut child = first_child[i];
        while child != root {
            stack.push((child, false));
            child = next_sibling[child];
        }
    }
    cycles
}

impl Config {
    pub fn validate(&self) -> Vec<Issue> {
        let mut out = vec![];
        let mut push = |severity, path: String, message: String| {
            out.push(Issue {
                severity,
                path,
                message,
            })
        };
        use Severity::*;

        let a = &self.appearance;
        if !(0.0..=1.0).contains(&a.opacity) {
            push(
                Warning,
                "appearance.opacity".into(),
                format!("{} is outside 0.0..=1.0", a.opacity),
            );
        }
        if a.font_size != a.effective_font_size() {
            push(
                Warning,
                "appearance.font_size".into(),
                format!(
                    "{} is not a finite size in {FONT_SIZE_MIN}..={FONT_SIZE_MAX}; using {}",
                    a.font_size,
                    a.effective_font_size(),
                ),
            );
        }
        for (k, w) in [
            ("font_weight", a.font_weight),
            ("font_weight_bold", a.font_weight_bold),
        ] {
            if !valid_font_weight(f64::from(w)) {
                push(
                    Warning,
                    format!("appearance.{k}"),
                    format!("{w} is outside 100..=900"),
                );
            }
        }
        if a.font.trim().is_empty() {
            push(Warning, "appearance.font".into(), "empty font name".into());
        }
        let mut custom_names = HashSet::new();
        for (i, c) in a.custom_color_schemes.iter().enumerate() {
            if let Err(e) = c.to_scheme() {
                push(Error, format!("appearance.custom_color_schemes[{i}]"), e);
            }
            if !custom_names.insert(c.name.to_lowercase()) {
                push(
                    Warning,
                    format!("appearance.custom_color_schemes[{i}].name"),
                    format!("duplicate scheme {:?}", c.name),
                );
            }
        }
        for (k, n) in [
            ("color_scheme", &a.color_scheme),
            ("light_color_scheme", &a.light_color_scheme),
        ] {
            if self.find_color_scheme(n).is_none() {
                push(
                    Warning,
                    format!("appearance.{k}"),
                    format!("unknown color scheme {n:?}"),
                );
            }
        }

        let t = &self.terminal;
        if t.use_word_separator == Some(true) && t.configured_word_separator().is_none() {
            push(
                Warning,
                "terminal.word_separator".into(),
                "exceeds 256 UTF-8 bytes; using default selection boundaries".into(),
            );
        }
        if t.scrollback_lines != t.effective_scrollback_lines() {
            push(
                Warning,
                "terminal.scrollback_lines".into(),
                format!("{} lines requested; using {MAX_SCROLLBACK_LINES}", t.scrollback_lines),
            );
        }
        if !(1.0..=21.0).contains(&t.minimum_contrast_ratio) {
            push(
                Warning,
                "terminal.minimum_contrast_ratio".into(),
                "must be within 1..=21".into(),
            );
        }

        for (action, items) in &self.hotkeys {
            if !purrminal_keymap::ACTIONS.iter().any(|(id, _)| id == action)
                && !action.starts_with("profile.")
            {
                push(
                    Warning,
                    format!("hotkeys.{action}"),
                    "unknown action".into(),
                );
            }
            for (i, h) in items.iter().enumerate() {
                if let Err(e) = purrminal_keymap::KeySequence::from_strokes(h.strokes()) {
                    push(Error, format!("hotkeys.{action}[{i}]"), e.to_string());
                }
            }
        }

        let group_ids: HashMap<_, _> = self
            .groups
            .iter()
            .enumerate()
            .map(|(i, g)| (g.id.as_str(), i))
            .collect();
        let group_cycles = group_parent_cycles(&self.groups, &group_ids);
        let mut seen = HashSet::new();
        for (i, g) in self.groups.iter().enumerate() {
            if g.id.is_empty() {
                push(Error, format!("groups[{i}].id"), "empty id".into());
            } else if !seen.insert(g.id.as_str()) {
                push(
                    Error,
                    format!("groups[{i}].id"),
                    format!("duplicate group id {:?}", g.id),
                );
            }
            if let Some(p) = &g.parent_group_id {
                if !group_ids.contains_key(p.as_str()) {
                    push(
                        Warning,
                        format!("groups[{i}].parent_group_id"),
                        format!("unknown group {p:?}"),
                    );
                }
            }
            if group_cycles[i] {
                push(
                    Error,
                    format!("groups[{i}].parent_group_id"),
                    "group parent cycle".into(),
                );
            }
        }

        let profile_ids = profile_ids(&self.profiles);
        let route_states = route_states(&self.profiles, &profile_ids);
        for (i, p) in self.profiles.iter().enumerate() {
            let at = |f: &str| format!("profiles[{i}].{f}");
            if p.id.is_empty() {
                push(Error, at("id"), "empty id".into());
            } else if profile_ids[p.id.as_str()].first != i {
                push(Error, at("id"), format!("duplicate profile id {:?}", p.id));
            }
            if p.name.trim().is_empty() {
                push(Warning, at("name"), "empty name".into());
            }
            if let Some(g) = &p.group {
                if !group_ids.contains_key(g.as_str()) {
                    push(Warning, at("group"), format!("unknown group {g:?}"));
                }
            }
            if let Some(cs) = &p.color_scheme {
                if self.find_color_scheme(cs).is_none() {
                    push(
                        Warning,
                        at("color_scheme"),
                        format!("unknown color scheme {cs:?}"),
                    );
                }
            }
            match &p.kind {
                ProfileKind::Local(_) => {}
                ProfileKind::Ssh(o) => {
                    if o.host.trim().is_empty() {
                        push(Error, at("options.host"), "SSH profile without host".into());
                    }
                    if o.port == 0 {
                        push(Error, at("options.port"), "port 0".into());
                    }
                    if o.user.trim().is_empty() {
                        push(Warning, at("options.user"), "empty user".into());
                    }
                    if o.auth == Some(SshAuth::PublicKey) && o.private_keys.is_empty() {
                        push(
                            Warning,
                            at("options.private_keys"),
                            "public-key auth without keys; ~/.ssh defaults will be tried".into(),
                        );
                    }
                    if let Some(j) = &o.jump_host {
                        let message = match profile_ids.get(j.as_str()) {
                            Some(id) if !id.unique => Some(AmbiguousProfileId(j.clone()).to_string()),
                            None => Some(format!("unknown profile {j:?}")),
                            Some(_) if j == &p.id => Some("profile jumps through itself".into()),
                            Some(_) if route_states[i] == RouteState::LeadsToCycle =>
                                Some("jump host chain forms a cycle".into()),
                            Some(_) => None,
                        };
                        if let Some(message) = message {
                            push(Error, at("options.jump_host"), message);
                        }
                    }
                    let transports = [
                        o.jump_host.is_some(),
                        o.socks_proxy_host.is_some(),
                        o.http_proxy_host.is_some(),
                        o.proxy_command.is_some(),
                    ];
                    if transports.iter().filter(|x| **x).count() > 1 {
                        push(
                            Warning,
                            at("options"),
                            "several of jump host / SOCKS proxy / HTTP proxy / proxy command are set; only the first is used (in that order)".into(),
                        );
                    }
                    for (n, f) in o.forwarded_ports.iter().enumerate() {
                        // A zero listen port explicitly requests an ephemeral port.
                        // Only a fixed destination cannot use zero.
                        if f.kind != PortForwardType::Dynamic && f.target_port == 0 {
                            push(
                                Error,
                                at(&format!("options.forwarded_ports[{n}]")),
                                "port 0".into(),
                            );
                        }
                    }
                }
                ProfileKind::Serial(o) => {
                    if o.port.trim().is_empty() {
                        push(
                            Error,
                            at("options.port"),
                            "serial profile without device".into(),
                        );
                    }
                    if !BAUD_RATES.contains(&o.baudrate) {
                        push(
                            Warning,
                            at("options.baudrate"),
                            format!("non-standard baud rate {}", o.baudrate),
                        );
                    }
                    if !(5..=8).contains(&o.databits) {
                        push(
                            Error,
                            at("options.databits"),
                            format!("{} data bits", o.databits),
                        );
                    }
                }
                ProfileKind::Telnet(o) => {
                    if o.host.trim().is_empty() {
                        push(
                            Error,
                            at("options.host"),
                            "telnet profile without host".into(),
                        );
                    }
                    if o.port == 0 {
                        push(Error, at("options.port"), "port 0".into());
                    }
                }
            }
        }
        if let Some(d) = &self.default_profile {
            match profile_ids.get(d.as_str()) {
                Some(id) if !id.unique =>
                    push(Error, "default_profile".into(), AmbiguousProfileId(d.clone()).to_string()),
                None => push(Warning, "default_profile".into(), format!("unknown profile {d:?}")),
                Some(_) => {}
            }
        }
        out
    }

    pub fn has_errors(&self) -> bool {
        self.validate()
            .iter()
            .any(|i| i.severity == Severity::Error)
    }
}

#[cfg(test)]
mod group_parent_tests {
    use super::*;

    fn group(id: &str, parent: Option<&str>) -> ProfileGroup {
        ProfileGroup {
            id: id.into(),
            parent_group_id: parent.map(str::to_owned),
            ..ProfileGroup::default()
        }
    }

    fn legacy_group_issues(groups: &[ProfileGroup]) -> Vec<Issue> {
        let mut out = Vec::new();
        let mut emit = |severity, row, field, message| {
            out.push(Issue {
                severity,
                path: format!("groups[{row}].{field}"),
                message,
            });
        };
        let ids: HashMap<_, _> = groups.iter().map(|g| (g.id.as_str(), g)).collect();
        let mut seen = HashSet::new();
        for (i, g) in groups.iter().enumerate() {
            if g.id.is_empty() {
                emit(Severity::Error, i, "id", "empty id".into());
            } else if !seen.insert(g.id.as_str()) {
                emit(
                    Severity::Error,
                    i,
                    "id",
                    format!("duplicate group id {:?}", g.id),
                );
            }
            if let Some(p) = &g.parent_group_id {
                if !ids.contains_key(p.as_str()) {
                    emit(
                        Severity::Warning,
                        i,
                        "parent_group_id",
                        format!("unknown group {p:?}"),
                    );
                }
            }
            let mut cur = g.parent_group_id.as_deref();
            let mut steps = 0;
            while let Some(id) = cur {
                if id == g.id || steps > groups.len() {
                    emit(
                        Severity::Error,
                        i,
                        "parent_group_id",
                        "group parent cycle".into(),
                    );
                    break;
                }
                cur = ids.get(id).and_then(|g| g.parent_group_id.as_deref());
                steps += 1;
            }
        }
        out
    }

    fn group_issues(config: &Config) -> Vec<Issue> {
        config
            .validate()
            .into_iter()
            .filter(|issue| issue.path.starts_with("groups["))
            .collect()
    }

    fn assert_legacy_issues(config: &Config) {
        assert_eq!(
            group_issues(config),
            legacy_group_issues(&config.groups),
            "groups = {:?}",
            config.groups
        );
    }

    #[test]
    fn group_parent_paths_preserve_duplicate_and_dangling_diagnostics() {
        let mut config = Config {
            groups: vec![
                group("dup", Some("hop")),
                group("hop", Some("dup")),
                group("dup", None),
                group("", Some("empty-hop")),
                group("empty-hop", Some("")),
                group("", None),
                group("feed-cycle", Some("cycle")),
                group("cycle", Some("cycle")),
                group("feed-missing", Some("missing-parent")),
                group("missing-parent", Some("DANGLING")),
                group("case", Some("Case")),
                group("Case", None),
            ],
            ..Config::default()
        };
        let rows = |config: &Config| {
            group_issues(config)
                .into_iter()
                .map(|issue| (issue.path, issue.message))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            rows(&config),
            [
                ("groups[0].parent_group_id", "group parent cycle"),
                ("groups[2].id", "duplicate group id \"dup\""),
                ("groups[3].id", "empty id"),
                ("groups[3].parent_group_id", "group parent cycle"),
                ("groups[5].id", "empty id"),
                ("groups[6].parent_group_id", "group parent cycle"),
                ("groups[7].parent_group_id", "group parent cycle"),
                ("groups[9].parent_group_id", "unknown group \"DANGLING\""),
            ]
            .map(|(path, message)| (path.to_owned(), message.to_owned()))
        );
        assert_legacy_issues(&config);

        // Swapping which duplicate is canonical changes the graph, but on
        // each row the diagnostic still starts from that row's own parent.
        config.groups.swap(0, 2);
        assert_legacy_issues(&config);
        config.groups.swap(3, 5);
        assert_legacy_issues(&config);

        let mut local = Profile::default_local();
        local.group = Some("DANGLING".into());
        config.profiles = vec![local];
        assert!(config.validate().iter().any(|issue| {
            issue.severity == Severity::Warning
                && issue.path == "profiles[0].group"
                && issue.message == "unknown group \"DANGLING\""
        }));
    }

    #[test]
    fn group_parent_diagnostics_match_legacy_small_graphs() {
        // All 3,616 arrays of length 0..=3, including duplicate and empty
        // IDs, direct self references, cycles, forks and missing references.
        const IDS: [&str; 3] = ["", "x", "X"];
        const PARENTS: [Option<&str>; 5] = [None, Some(""), Some("x"), Some("X"), Some("missing")];
        let radix = IDS.len() * PARENTS.len();
        let mut config = Config::default();
        for len in 0..=3 {
            for mut code in 0..radix.pow(len) {
                config.groups.clear();
                for _ in 0..len {
                    let row = code % radix;
                    code /= radix;
                    config.groups.push(group(
                        IDS[row / PARENTS.len()],
                        PARENTS[row % PARENTS.len()],
                    ));
                }
                assert_legacy_issues(&config);
            }
        }
    }

    #[test]
    fn group_parent_diagnostics_match_legacy_sampled_graphs() {
        const IDS: [&str; 7] = ["", "a", "A", "-", "é", "e\u{301}", " "];
        const PARENTS: [Option<&str>; 9] = [
            None,
            Some(""),
            Some("a"),
            Some("A"),
            Some("-"),
            Some("é"),
            Some("e\u{301}"),
            Some(" "),
            Some("missing"),
        ];
        let mut state = 239872398u32;
        let mut draw = |max| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 16) as usize % max
        };
        let mut config = Config::default();
        for _ in 0..2500 {
            config.groups.clear();
            for _ in 0..draw(100) {
                config
                    .groups
                    .push(group(IDS[draw(IDS.len())], PARENTS[draw(PARENTS.len())]));
            }
            assert_legacy_issues(&config);
        }
    }

    #[test]
    fn group_parent_traversal_keeps_deep_paths_iterative() {
        let mut config = Config::default();
        for row in 0usize..25_000 {
            config.groups.push(ProfileGroup {
                id: format!("group-{row}"),
                parent_group_id: row.checked_sub(1).map(|parent| format!("group-{parent}")),
                ..ProfileGroup::default()
            });
        }
        assert!(group_issues(&config).is_empty());
        config.groups[0].parent_group_id = Some("group-10000".into());
        let issues = group_issues(&config);
        assert_eq!(issues.len(), config.groups.len());
        assert_eq!(issues[0].path, "groups[0].parent_group_id");
        assert_eq!(issues.last().unwrap().path, "groups[24999].parent_group_id");
        assert!(issues.iter().all(|issue| {
            issue.severity == Severity::Error && issue.message == "group parent cycle"
        }));
    }
}
