//! Review-only saved references; no sessions, credential lookup or networking.
#[path = "mixed/slots.rs"]
mod slots;

use super::{Config, LocalOptions, Node, Profile, ProfileKind, Record, saved};
use purrminal_config::{SshAuth, SshOptions};
use sha2::{Digest, Sha256};

pub(super) const UNSUPPORTED: &str = "A mixed recipe needs plain local shells and direct saved SSH profiles without custom keys, routes, forwards or startup options.";
pub(super) const CHANGED: &str = "A mixed recipe profile is missing, duplicated, or changed. Nothing was opened.";
#[cfg(target_os = "linux")]
const PROGRAM_UNAVAILABLE: &str = "A saved local program is unavailable or not executable. No panes were opened.";
pub(super) const REVIEW: &str = "Review mixed split recipe (no launch)";
pub(super) const REVIEWED: &str = "Mixed recipe reviewed. No panes opened.";

fn framed(h: &mut Sha256, s: &str) {
    h.update((s.len() as u64).to_le_bytes());
    h.update(s.as_bytes());
}

// Capture and review must agree on which saved IDs can be referenced.
fn profile_ref(id: &str) -> Option<String> {
    if id.len() > 1024 || id.trim().is_empty() || id.chars().any(char::is_control) {
        return None;
    }
    let mut h = Sha256::new();
    h.update(b"purrminal:mixed-ssh-id:v1\0");
    framed(&mut h, id);
    Some(format!("{:x}", h.finalize()))
}

pub(super) fn plain_local(o: &LocalOptions) -> bool {
    // Mixed records never inspect argument or environment values.
    o.args.is_empty() && o.env.is_empty()
}

/// Keep the v1 executable witness for plain shells but never clone, serialize
/// or fingerprint environment, argument, start-directory or display metadata.
fn witnessed_program(o: &LocalOptions) -> Option<(String, String)> {
    if !plain_local(o) { return None; }
    let program = if o.command.trim().is_empty() { crate::local_shell::default_shell() } else { o.command.clone() };
    // This bounded mixed design supports literal path selectors only. A
    // pasted shell line or URI is never fed to the digest as an executable.
    if program.len() > 4096 || !std::path::Path::new(&program).is_absolute()
        || !program.chars().all(|c| c.is_alphanumeric() || "/\\:._-+".contains(c))
    { return None; }
    let options = LocalOptions { command: program, pause_after_exit: o.pause_after_exit, ..Default::default() };
    let digest = saved::fingerprint(&options);
    Some((options.command, digest))
}

pub(super) fn local_witness(o: &LocalOptions) -> Option<String> {
    witnessed_program(o).map(|(_, digest)| digest)
}

pub(super) fn verified_local_program(config: &Config, id: Option<&str>, expected: Option<&str>) -> Result<String, &'static str> {
    let (program, digest) = match id {
        Some(id) => {
            let p = config.profile(id).ok_or(CHANGED)?;
            let ProfileKind::Local(o) = &p.kind else { return Err(CHANGED) };
            witnessed_program(o)
        }
        None => witnessed_program(&LocalOptions::default()),
    }.ok_or(CHANGED)?;
    if expected != Some(digest.as_str()) { return Err(CHANGED); }
    Ok(program)
}

/// Only destination selectors and simple terminal options can enter this
/// digest. Never serialize a whole profile or examine the contents of keys,
/// proxy commands, startup strings or forwarded port entries.
fn ssh_witness(o: &SshOptions) -> Option<String> {
    let SshOptions { host, port, user, auth, private_keys, keepalive_interval, keepalive_count_max,
        ready_timeout, agent_forward, x11, jump_host, proxy_command, socks_proxy_host,
        socks_proxy_port, http_proxy_host, http_proxy_port, forwarded_ports, term, cwd, skip_banner } = o;
    if !private_keys.is_empty() || *agent_forward || *x11 || jump_host.is_some()
        || proxy_command.is_some() || socks_proxy_host.is_some() || socks_proxy_port.is_some()
        || http_proxy_host.is_some() || http_proxy_port.is_some() || !forwarded_ports.is_empty()
        || cwd.is_some()
    { return None; }
    fn simple(s: &str, max: usize) -> bool {
        !s.is_empty() && s.len() <= max
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    }
    // Refuse URI/user-info syntax or shell text. A direct IPv6 literal is
    // also allowed. These are config selectors, not credentials or key IDs.
    if *port == 0 || !(simple(host, 253) || host.parse::<std::net::Ipv6Addr>().is_ok())
        || !simple(user, 128) || !simple(term, 128)
    { return None; }
    let mut h = Sha256::new();
    h.update(b"purrminal:mixed-direct-ssh:v1\0");
    framed(&mut h, host);
    h.update(port.to_le_bytes());
    framed(&mut h, user);
    h.update([match auth { None => 0, Some(SshAuth::Agent) => 1, Some(SshAuth::Password) => 2,
        Some(SshAuth::PublicKey) => 3, Some(SshAuth::KeyboardInteractive) => 4 }]);
    framed(&mut h, term);
    h.update(keepalive_interval.to_le_bytes());
    h.update(keepalive_count_max.to_le_bytes());
    h.update([u8::from(ready_timeout.is_some())]);
    if let Some(ms) = ready_timeout { h.update(ms.to_le_bytes()); }
    h.update([u8::from(*skip_banner)]);
    Some(format!("{:x}", h.finalize()))
}

pub(super) fn capture_ssh(config: &Config, captured: &Profile) -> Result<Node, &'static str> {
    let ProfileKind::Ssh(current) = &captured.kind else { return Err(UNSUPPORTED) };
    let witness = ssh_witness(current).ok_or(UNSUPPORTED)?;
    let key = profile_ref(&captured.id).ok_or(UNSUPPORTED)?;
    let saved = config.profile(&captured.id).ok_or(CHANGED)?;
    let ProfileKind::Ssh(opts) = &saved.kind else { return Err(CHANGED) };
    if ssh_witness(opts).as_ref() != Some(&witness) { return Err(CHANGED); }
    Ok(Node::SshRef { profile_ref: key, fingerprint: witness })
}

struct Prepared<R, L>(slots::Batch<R, L, ()>);

#[derive(Debug, Default, PartialEq, Eq)]
struct PaneCounts {
    local: usize,
    ssh: usize,
}

impl<R: PartialEq, L> Prepared<R, L> {
    fn confirm(self, current: &R) -> Result<PaneCounts, &'static str> {
        let mut counts = PaneCounts::default();
        for pane in self.0.finish(current).map_err(|_| CHANGED)? {
            match pane {
                slots::Leaf::Local(_) => counts.local += 1,
                slots::Leaf::Ssh(()) => counts.ssh += 1,
            }
        }
        Ok(counts)
    }
}

fn prepare_references<R: PartialEq, L>(config: &Config, declared: bool, record: &Record,
    revision: R, mut check_local: impl FnMut(&str, &str) -> Result<L, &'static str>,
) -> Result<Prepared<R, L>, &'static str> {
    use slots::Leaf;
    use std::collections::BTreeMap;
    type Request<'a> = Leaf<(String, &'a str), (&'a str, &'a str)>;
    fn collect<'a>(config: &Config, node: &'a Node, out: &mut Vec<Request<'a>>) -> Result<(), &'static str> {
        match node {
            Node::Leaf { profile, fingerprint, cwd } => {
                let program = verified_local_program(config, profile.as_deref(), fingerprint.as_deref())?;
                out.push(Leaf::Local((program, cwd)));
            }
            Node::SshRef { profile_ref, fingerprint } => out.push(Leaf::Ssh((profile_ref, fingerprint))),
            Node::Split { first, second, .. } => { collect(config, first, out)?; collect(config, second, out)?; }
        }
        Ok(())
    }

    record.validate().map_err(|_| CHANGED)?;
    if !declared || !record.is_mixed_recipe() { return Err(CHANGED); }
    let mut leaves = Vec::new();
    collect(config, &record.root, &mut leaves)?;
    let (mut batch, tickets) = slots::Batch::new(revision, leaves.iter().map(Leaf::kind));
    let mut locals = Vec::new();
    let mut wanted = BTreeMap::new();
    for (leaf, ticket) in leaves.into_iter().zip(tickets) {
        match leaf {
            Leaf::Local(selector) => locals.push((ticket, selector)),
            Leaf::Ssh((key, witness)) => {
                let (first_witness, occurrences) = wanted.entry(key).or_insert_with(|| (witness, Vec::new()));
                if *first_witness != witness { return Err(CHANGED); }
                occurrences.push(ticket);
            }
        }
    }
    // Resolve every identity before inspecting any filesystem path. A repeated
    // SSH reference is matched once, then fills each distinct saved occurrence.
    for p in &config.profiles {
        let ProfileKind::Ssh(o) = &p.kind else { continue };
        let Some(key) = profile_ref(&p.id) else { continue };
        if let Some((witness, occurrences)) = wanted.remove(key.as_str()) {
            if config.profile(&p.id).is_none() || ssh_witness(o).as_deref() != Some(witness) { return Err(CHANGED); }
            for ticket in occurrences {
                batch.deliver(&ticket, Leaf::Ssh(())).map_err(|_| CHANGED)?;
            }
            if wanted.is_empty() { break; }
        }
    }
    if !wanted.is_empty() { return Err(CHANGED); }
    for (ticket, (program, cwd)) in locals {
        let local = check_local(&program, cwd)?;
        batch.deliver(&ticket, Leaf::Local(local)).map_err(|_| CHANGED)?;
    }
    Ok(Prepared(batch))
}

pub(super) fn review(config: &Config, declared: bool, record: &Record) -> Result<(), &'static str> {
    prepare_references(config, declared, record, (), |_, _| Ok(()))?.confirm(&()).map(|_| ())
}

#[cfg(target_os = "linux")]
const POLICY_CHANGED: &str = "The workspace and saved SSH host-key settings differ. No panes were opened.";

#[cfg(target_os = "linux")]
enum HostKeySetting {
    Disabled,
    Required(Option<String>),
}

#[cfg(target_os = "linux")]
pub(super) struct DiskReview<R> {
    record: Record,
    references: Prepared<R, crate::session::StrictCwd>,
    host_keys: HostKeySetting,
}

#[cfg(target_os = "linux")]
pub(super) struct ReviewNotice {
    pub(super) title: &'static str,
    pub(super) detail: String,
    pub(super) warning: bool,
}

#[cfg(target_os = "linux")]
impl<R: PartialEq> DiskReview<R> {
    // This is a snapshot of a setting, not evidence that a server is trusted.
    pub(super) fn notice(self, revision: &R, workspace_ssh: &purrminal_config::SshGlobal,
        locale: crate::i18n::Locale) -> Result<ReviewNotice, &'static str> {
        let PaneCounts { local, ssh } = self.references.confirm(revision)?;
        let warning = match self.host_keys {
            HostKeySetting::Disabled if !workspace_ssh.verify_host_keys => true,
            HostKeySetting::Required(file) if workspace_ssh.verify_host_keys
                && file == workspace_ssh.known_hosts_file => false,
            _ => return Err(POLICY_CHANGED),
        };
        let (title, other) = if warning {
            ("Host-key verification disabled in saved settings", REVIEWED)
        } else {
            (REVIEWED, "Host-key verification required at connection")
        };
        let label = locale.text("Local");
        let total = local + ssh;
        let summary = if total > 2 {
            format!("{total} {} · {label} {local} · SSH {ssh}\n", locale.text("panes"))
        } else {
            String::new()
        };
        Ok(ReviewNotice {
            warning,
            title: locale.text(title),
            detail: format!("{}\n{}\n{summary}{}", locale.text(other), locale.text("Reachability and host trust were not tested"),
                outline(&self.record, label)),
        })
    }
}

/// Keep bounded directory handles private until the UI confirms its own source
/// revision. This metadata snapshot is not proof of a future program/peer's
/// liveness. A launch would still require fresh disk, trust and readiness checks.
#[cfg(target_os = "linux")]
pub(super) fn prepare_disk<R: PartialEq>(path: &std::path::Path, record: Record, revision: R)
    -> Result<DiskReview<R>, &'static str> {
    use crate::session::StrictCwd;
    use std::path::Path;
    let (config, declared) = super::read_disk_config(path, false)?;
    let references = prepare_references(&config, declared, &record, revision, |program, cwd| {
        let dir = StrictCwd::open(Path::new(cwd)).map_err(|_| super::CWD_MISSING)?;
        if !dir.executable_file(Path::new(program)) { return Err(PROGRAM_UNAVAILABLE); }
        Ok(dir)
    })?;
    let host_keys = if config.ssh.verify_host_keys {
        HostKeySetting::Required(config.ssh.known_hosts_file)
    } else {
        HostKeySetting::Disabled
    };
    Ok(DiskReview { record, references, host_keys })
}

#[cfg(all(test, target_os = "linux"))]
fn preflight_disk(path: &std::path::Path, record: &Record) -> Result<(), &'static str> {
    prepare_disk(path, record.clone(), ())?.references.confirm(&()).map(|_| ())
}

/// A read-only snapshot of the pane tree. Labels contain only pane kind,
/// split direction/ratio and focus; never user-provided connection details.
pub(super) fn outline(record: &Record, local: &str) -> String {
    fn walk(node: &Node, local: &str, at: &mut usize, focus: usize) -> String {
        match node {
            Node::Split { vertical, ratio, first, second } => {
                let left = walk(first, local, at, focus);
                let right = walk(second, local, at, focus);
                format!("({left} {}{:.0}% {right})", if *vertical { "↕" } else { "↔" }, ratio * 100.0)
            }
            node => {
                let active = *at == focus;
                *at += 1;
                format!("{}{}", if active { "★" } else { "" },
                    if matches!(node, Node::SshRef { .. }) { "SSH" } else { local })
            }
        }
    }
    walk(&record.root, local, &mut 0, record.focus)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn fixture(cwd: &Path) -> (Config, Record) {
        let mut local = LocalOptions { command: std::env::current_exe().unwrap().to_str().unwrap().into(), ..Default::default() };
        if local_witness(&local).is_none() {
            // A developer's test-target path may include a space.
            local.command = if cfg!(windows) { r"C:\Windows\System32\cmd.exe" } else { "/bin/sh" }.into();
        }
        let ssh = Profile::new("ssh:saved-review", "Profile display label", ProfileKind::Ssh(SshOptions {
            host: "fixture.example".into(), user: "fixture-user".into(), auth: Some(SshAuth::Agent), ..Default::default()
        }));
        let cfg = Config { profiles: vec![Profile::new("local:review", "Shell", ProfileKind::Local(local.clone())), ssh.clone()], ..Default::default() };
        let record = Record { name: "Team layout".into(), focus: 1, root: Node::Split {
            vertical: true, ratio: 0.6,
            first: Box::new(Node::Leaf { profile: Some("local:review".into()), fingerprint: local_witness(&local), cwd: cwd.to_str().unwrap().into() }),
            second: Box::new(capture_ssh(&cfg, &ssh).unwrap()),
        } };
        (cfg, record)
    }

    #[test]
    fn mixed_review_identity_is_not_a_name_or_an_available_default() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, rec) = fixture(tmp.path());
        assert_eq!(review(&cfg, true, &rec), Ok(()));
        assert_eq!(review(&cfg, false, &rec), Err(CHANGED));
        let mut repeated = rec.clone();
        let Node::Split { second, .. } = &mut repeated.root else { unreachable!() };
        *second = Box::new(Node::Split { vertical: false, ratio: 0.5, first: second.clone(), second: second.clone() });
        assert_eq!(review(&cfg, true, &repeated), Ok(()));
        assert_eq!(outline(&repeated, "Local"), "(Local ↕60% (★SSH ↔50% SSH))");
        let Node::Split { second, .. } = &mut repeated.root else { unreachable!() };
        let Node::Split { second, .. } = second.as_mut() else { unreachable!() };
        let Node::SshRef { fingerprint, .. } = second.as_mut() else { unreachable!() };
        *fingerprint = "1".repeat(64);
        assert_eq!(review(&cfg, true, &repeated), Err(CHANGED));
        let mut altered = cfg.clone();
        altered.profiles[1].name = "Harmless display rename".into();
        altered.profiles[1].favorite = true;
        assert_eq!(review(&altered, true, &rec), Ok(()));
        let before = &cfg.profiles[1];
        // Same ID, different destination, auth kind, or session selector.
        for change in [
            (|o: &mut SshOptions| o.host = "other.example".into()) as fn(&mut SshOptions),
            |o| o.port = 2222,
            |o| o.user = "other-user".into(),
            |o| o.auth = Some(SshAuth::Password),
            |o| o.auth = None,
            |o| o.term = "other-term".into(),
            |o| o.ready_timeout = Some(0),
            |o| o.keepalive_interval += 1,
        ] {
            let mut altered = cfg.clone();
            let ProfileKind::Ssh(o) = &mut altered.profiles[1].kind else { unreachable!() };
            change(o);
            assert_eq!(capture_ssh(&altered, before), Err(CHANGED));
            assert_eq!(review(&altered, true, &rec), Err(CHANGED));
        }
        let mut altered = cfg.clone();
        altered.profiles[1].id = "same display not same profile".into();
        assert_eq!(review(&altered, true, &rec), Err(CHANGED));
        altered.profiles[1].id = before.id.clone();
        altered.profiles.push(Profile::new(&before.id, "Local alias", ProfileKind::Local(Default::default())));
        assert_eq!(capture_ssh(&altered, before), Err(CHANGED));
        assert_eq!(review(&altered, true, &rec), Err(CHANGED));
        altered.profiles.remove(1);
        assert_eq!(review(&altered, true, &rec), Err(CHANGED));
        altered.profiles.pop();
        assert_eq!(review(&altered, true, &rec), Err(CHANGED));
    }

    #[test]
    fn capture_and_review_agree_on_representable_saved_ssh_ids() {
        let root = Path::new(if cfg!(windows) { r"C:\" } else { "/" });
        let (mut config, mut record) = fixture(root);
        assert_eq!(review(&config, true, &record), Ok(()));
        let mut set_id = |id: &str| {
            config.profiles[1].id = id.into();
            // A v1 opaque ID is just an equality witness. Its shape alone
            // does not establish that this ID was representable at capture.
            let mut h = Sha256::new();
            h.update(b"purrminal:mixed-ssh-id:v1\0");
            framed(&mut h, id);
            let Node::Split { second, .. } = &mut record.root else { unreachable!() };
            let Node::SshRef { profile_ref, .. } = second.as_mut() else { unreachable!() };
            *profile_ref = format!("{:x}", h.finalize());
            (capture_ssh(&config, &config.profiles[1]), review(&config, true, &record))
        };
        for id in ["", "   ", "fixture\nrow", &"x".repeat(1025)] {
            assert_eq!(set_id(id), (Err(UNSUPPORTED), Err(CHANGED)));
        }
        for id in ["fixture ssh", "测试", &"x".repeat(1024)] {
            let (node, review) = set_id(id);
            assert!(matches!(node, Ok(Node::SshRef { .. })));
            assert_eq!(review, Ok(()));
        }
    }

    #[test]
    fn mixed_preparation_binds_catalog_matches_to_occurrences_before_any_local_checks() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, mut rec) = fixture(tmp.path());
        let Node::Split { first, second, .. } = &mut rec.root else { unreachable!() };
        let later = first.clone();
        *second = Box::new(Node::Split {
            vertical: false, ratio: 0.5, first: second.clone(), second: Box::new(Node::Split {
                vertical: true, ratio: 0.5, first: later, second: second.clone(),
            }),
        });
        let stamp = (11, 17, 23, 29); // tab, pane, config and catalog
        let mut checked = 0;
        let ready = prepare_references(&cfg, true, &rec, stamp, |_, cwd| {
            assert_eq!(cwd, tmp.path().to_str().unwrap());
            checked += 1;
            Ok(checked)
        }).unwrap();
        assert_eq!(checked, 2);
        let leaves = ready.0.finish(&stamp).unwrap();
        assert!(matches!(leaves.as_slice(), [slots::Leaf::Local(1), slots::Leaf::Ssh(()), slots::Leaf::Local(2), slots::Leaf::Ssh(())]));
        let mut missing = cfg.clone();
        missing.profiles.remove(1);
        assert!(matches!(prepare_references(&missing, true, &rec, stamp, |_, _| -> Result<(), _> {
            panic!("touched local paths before all SSH references matched");
        }), Err(CHANGED)));
        for changed in [(12,17,23,29), (11,18,23,29), (11,17,24,29), (11,17,23,30)] {
            let ready = prepare_references(&cfg, true, &rec, stamp, |_, _| Ok(())).unwrap();
            assert_eq!(ready.confirm(&changed), Err(CHANGED));
        }
    }

    #[test]
    fn mixed_refuses_unsupported_routes_and_command_state_instead_of_fingerprinting_it() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, rec) = fixture(tmp.path());
        for change in [
            (|o: &mut SshOptions| o.proxy_command = Some(String::new())) as fn(&mut SshOptions),
            |o| o.private_keys.push(String::new()),
            |o| o.cwd = Some(String::new()),
            |o| o.socks_proxy_host = Some(String::new()),
            |o| o.http_proxy_port = Some(8080),
            |o| o.jump_host = Some(String::new()),
            |o| o.agent_forward = true,
            |o| o.x11 = true,
            |o| o.host = "ssh://user:password@example".into(),
            |o| o.term = "quoted; command".into(),
            |o| o.port = 0,
        ] {
            let mut altered = cfg.clone();
            let ProfileKind::Ssh(o) = &mut altered.profiles[1].kind else { unreachable!() };
            change(o);
            assert_eq!(capture_ssh(&altered, &altered.profiles[1]), Err(UNSUPPORTED));
            assert_eq!(review(&altered, true, &rec), Err(CHANGED));
        }
        for change in [
            (|o: &mut LocalOptions| o.command = "/other/program".into()) as fn(&mut LocalOptions),
            |o| o.command = "/bin/sh -c fixture".into(),
            |o| o.args.push(String::new()),
            |o| { o.env.insert("FIXTURE".into(), String::new()); },
            |o| o.pause_after_exit = true,
        ] {
            let mut altered = cfg.clone();
            let ProfileKind::Local(o) = &mut altered.profiles[0].kind else { unreachable!() };
            change(o);
            assert_eq!(review(&altered, true, &rec), Err(CHANGED));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn disk_review_warns_once_only_for_an_agreed_disabled_host_key_setting() {
        use crate::i18n::Locale::{English, SimplifiedChinese};
        use std::fs;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("fixture.toml");
        let (mut cfg, mut rec) = fixture(tmp.path());
        let Node::Split { second, .. } = &mut rec.root else { unreachable!() };
        *second = Box::new(Node::Split { vertical: false, ratio: 0.5, first: second.clone(), second: second.clone() });
        saved::save_new(&path, &rec).unwrap();
        let sidecar = fs::read_dir(tmp.path().join("fixture.toml.named-layouts")).unwrap().flatten()
            .map(|e| e.path()).find(|p| p.extension().is_some_and(|s| s == "mixed")).unwrap();
        let record_bytes = fs::read(&sidecar).unwrap();
        let sentinel = tmp.path().join("unchanged");
        fs::write(&sentinel, b"marker").unwrap();
        let default = cfg.ssh.verify_host_keys;
        let imported = purrminal_config::import::import_tabby_yaml("ssh:\n  verifyHostKeys: false\n")
            .unwrap().config.ssh.verify_host_keys;
        assert_eq!((default, imported), (true, false));
        for disk in [default, imported] {
            cfg.ssh.verify_host_keys = disk;
            cfg.save(&path).unwrap();
            let config_bytes = fs::read(&path).unwrap();
            let mut workspace = cfg.ssh.clone();
            for live in [default, imported] {
                workspace.verify_host_keys = live;
                for (locale, reviewed, required, disabled, untested, panes) in [
                    (English, REVIEWED, "Host-key verification required at connection",
                        "Host-key verification disabled in saved settings", "Reachability and host trust were not tested",
                        "3 panes · Local 1 · SSH 2\n(Local ↕60% (★SSH ↔50% SSH))"),
                    (SimplifiedChinese, "混合模板已核对，未打开任何窗格。", "连接时必须验证主机密钥",
                        "已保存的设置关闭了主机密钥验证", "未验证连通性或主机信任",
                        "3 个分屏 · 本地 1 · SSH 2\n(本地 ↕60% (★SSH ↔50% SSH))"),
                ] {
                    let result = prepare_disk(&path, rec.clone(), 4).unwrap().notice(&4, &workspace, locale);
                    if live != disk {
                        assert!(matches!(result, Err(POLICY_CHANGED)));
                        let expected = if locale == English { POLICY_CHANGED } else { "当前工作区与已保存的 SSH 主机密钥验证设置不一致。未打开任何窗格。" };
                        assert_eq!(locale.text(POLICY_CHANGED), expected);
                    } else {
                        let notice = result.unwrap();
                        assert_eq!(notice.warning, !disk);
                        assert_eq!(notice.title, if disk { reviewed } else { disabled });
                        let first = if disk { required } else { reviewed };
                        assert_eq!(notice.detail, format!("{first}\n{untested}\n{panes}"));
                    }
                }
            }
            // An obsolete revision is rejected before any policy summary, even if settings also differ.
            workspace.verify_host_keys = !disk;
            assert!(matches!(prepare_disk(&path, rec.clone(), 4).unwrap().notice(&5, &workspace, English), Err(CHANGED)));
            assert_eq!(fs::read(&path).unwrap(), config_bytes);
            assert_eq!(fs::read(&sidecar).unwrap(), record_bytes);
            assert_eq!(fs::read(&sentinel).unwrap().as_slice(), b"marker");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn disk_review_compares_only_active_known_hosts_selectors_without_resolving_them() {
        use crate::i18n::Locale::English;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.toml");
        let (mut cfg, rec) = fixture(tmp.path());
        let selectors = [None, Some("fixture-first"), Some("fixture-second")];
        for enabled in [true, false] {
            cfg.ssh.verify_host_keys = enabled;
            for disk in selectors {
                cfg.ssh.known_hosts_file = disk.map(str::to_owned);
                cfg.save(&path).unwrap();
                let bytes = std::fs::read(&path).unwrap();
                for live in selectors {
                    let mut workspace = cfg.ssh.clone();
                    workspace.known_hosts_file = live.map(str::to_owned);
                    let result = prepare_disk(&path, rec.clone(), ()).unwrap().notice(&(), &workspace, English);
                    if enabled && disk != live {
                        assert!(matches!(result, Err(POLICY_CHANGED)));
                    } else {
                        let notice = result.unwrap();
                        assert_eq!(notice.warning, !enabled);
                        assert!(!notice.detail.contains("fixture-"));
                    }
                }
                assert_eq!(std::fs::read(&path).unwrap(), bytes);
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mixed_preflight_checks_the_saved_program_without_executing_it_or_using_a_default() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let tmp = tempfile::tempdir_in("/tmp").unwrap();
        let path = tmp.path().join("settings.toml");
        let program = tmp.path().join("fixture-shell");
        let marker = tmp.path().join("unexpected-launch");
        let (mut cfg, mut rec) = fixture(tmp.path());
        let ProfileKind::Local(o) = &mut cfg.profiles[0].kind else { unreachable!() };
        o.command = program.to_str().unwrap().into();
        let Node::Split { first, .. } = &mut rec.root else { unreachable!() };
        let Node::Leaf { fingerprint, .. } = first.as_mut() else { unreachable!() };
        *fingerprint = local_witness(o);
        let fallback = Profile::new("local:fallback", "Shell", ProfileKind::Local(LocalOptions {
            command: "/bin/sh".into(), ..Default::default()
        }));
        cfg.default_profile = Some(fallback.id.clone());
        cfg.profiles.push(fallback);
        cfg.save(&path).unwrap();

        // All identities and the saved directory are valid, so the old review
        // accepted this recipe even though the selected literal does not exist.
        assert_eq!(super::super::verify_disk(&path, &rec), Ok(()));
        assert_eq!(preflight_disk(&path, &rec), Err(PROGRAM_UNAVAILABLE));
        fs::write(&program, format!("#!/bin/sh\n: > '{}'\n", marker.display())).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(preflight_disk(&path, &rec), Err(PROGRAM_UNAVAILABLE));
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(preflight_disk(&path, &rec), Ok(()));
        assert!(!marker.exists());
        fs::remove_file(&program).unwrap();
        assert_eq!(preflight_disk(&path, &rec), Err(PROGRAM_UNAVAILABLE));
        fs::create_dir(&program).unwrap();
        assert_eq!(preflight_disk(&path, &rec), Err(PROGRAM_UNAVAILABLE));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mixed_preflight_checks_each_occurrences_cwd_including_after_ssh() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.toml");
        let (cfg, mut rec) = fixture(tmp.path());
        cfg.save(&path).unwrap();
        let Node::Split { first, second, .. } = &mut rec.root else { unreachable!() };
        let mut repeated = first.clone();
        let Node::Leaf { cwd, .. } = repeated.as_mut() else { unreachable!() };
        let last_dir = tmp.path().join("later-pane");
        *cwd = last_dir.to_str().unwrap().into();
        *second = Box::new(Node::Split { vertical: false, ratio: 0.5, first: second.clone(), second: repeated });
        assert_eq!(preflight_disk(&path, &rec), Err(super::super::CWD_MISSING));
        std::fs::write(&last_dir, b"not a directory").unwrap();
        assert_eq!(preflight_disk(&path, &rec), Err(super::super::CWD_MISSING));
        std::fs::remove_file(&last_dir).unwrap();
        std::fs::create_dir(&last_dir).unwrap();
        let notice = prepare_disk(&path, rec, ()).unwrap()
            .notice(&(), &cfg.ssh, crate::i18n::Locale::English).unwrap();
        assert!(notice.detail.ends_with("\n3 panes · Local 2 · SSH 1\n(Local ↕60% (★SSH ↔50% Local))"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mixed_disk_and_pane_outline_verify_without_a_launch_or_connection() {
        use super::super::{StageError, stage_local, verify_disk, verify_record};
        use std::sync::atomic::AtomicBool;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("fixture.toml");
        let (cfg, rec) = fixture(tmp.path());
        cfg.save(&path).unwrap();
        saved::save_new(&path, &rec).unwrap();
        assert_eq!(saved::load(&path).unwrap(), [rec.clone()]);
        assert!(verify_record(&path, &rec).is_ok());
        assert_eq!(verify_disk(&path, &rec), Ok(()));
        let notice = prepare_disk(&path, rec.clone(), ()).unwrap()
            .notice(&(), &cfg.ssh, crate::i18n::Locale::English).unwrap();
        assert_eq!(notice.detail, "Host-key verification required at connection\nReachability and host trust were not tested\n(Local ↕60% ★SSH)");
        // Refuse at the actual PTY staging entry, even for a valid local first pane.
        assert!(matches!(stage_local(path.clone(), rec.clone(), &cfg, &AtomicBool::new(false)),
            Err(StageError::Other(REVIEW))));
        let sidecar = std::fs::read_dir(tmp.path().join("fixture.toml.named-layouts")).unwrap().flatten()
            .map(|e| e.path()).find(|p| p.extension().is_some_and(|s| s == "mixed")).unwrap();
        let text = std::fs::read_to_string(&sidecar).unwrap();
        for field in ["fixture.example", "fixture-user", "ssh:saved-review", "Profile display label",
            std::env::current_exe().unwrap().to_str().unwrap(), "auth ="] {
            assert!(!text.contains(field));
        }
        let mut changed_focus = rec.clone();
        changed_focus.focus = 0;
        assert!(matches!(verify_record(&path, &changed_focus), Err(StageError::Other(_))));
        let mut changed = cfg;
        let ProfileKind::Ssh(o) = &mut changed.profiles[1].kind else { unreachable!() };
        o.host = "other.example".into();
        changed.save(&path).unwrap();
        assert_eq!(verify_disk(&path, &rec), Err(CHANGED));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(verify_disk(&path, &rec), Err(CHANGED));
        std::fs::remove_file(sidecar).unwrap();
        assert!(matches!(verify_record(&path, &rec), Err(StageError::Other(_))));
    }
}
