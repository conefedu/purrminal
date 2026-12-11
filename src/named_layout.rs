//! Explicit named layouts and review-only mixed recipes. The sidecar never stores
//! a command, arguments, environment, terminal contents or an imported token.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use purrminal_config::LocalOptions;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const VERSION: u32 = 1;
const MIXED_VERSION: u32 = 2;
const MAX_RECORDS: usize = 32;
const MAX_CATALOG_ENTRIES: usize = 4 * MAX_RECORDS;
const MAX_PANES: usize = 16;
const MAX_DEPTH: usize = 8;
const MAX_BYTES: u64 = 128 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Record {
    pub(crate) name: String,
    pub(crate) root: Node,
    /// Zero-based first-to-second leaf occurrence, not a profile ID.
    pub(crate) focus: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Node {
    Leaf { profile: Option<String>, fingerprint: Option<String>, cwd: String },
    // A direct saved SSH reference only. Both fields are domain-separated
    // digests, not a destination, credential, live session or authorization.
    SshRef { profile_ref: String, fingerprint: String },
    Split { vertical: bool, ratio: f32, first: Box<Node>, second: Box<Node> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Invalid,
    UnsupportedVersion,
    Exists,
    CatalogFull,
    Busy,
    RecordTooLarge,
    Io,
}

impl Error {
    pub(crate) fn save_message(self) -> &'static str {
        match self {
            Self::Exists => "A layout with this name already exists",
            Self::Busy => "Another window is saving a split layout. Try again.",
            Self::CatalogFull => "The saved split layout catalog is full. No layout was saved.",
            Self::RecordTooLarge => "A split layout exceeds the supported file size. No layout was saved.",
            Self::Invalid | Self::UnsupportedVersion | Self::Io => "Split layout could not be saved",
        }
    }
}

/// Length-framed and ordered, including the difference between None and
/// Some(""). Destructure exhaustively so new launch options require a decision.
/// This is an equality witness, not encryption or authorization to run a command.
pub(crate) fn fingerprint(options: &LocalOptions) -> String {
    let LocalOptions { command, args, cwd, env, pause_after_exit } = options;
    fn string(hash: &mut Sha256, value: &str) {
        hash.update((value.len() as u64).to_le_bytes());
        hash.update(value.as_bytes());
    }
    let mut hash = Sha256::new();
    hash.update(b"purrminal:local-options:v1\0");
    string(&mut hash, command);
    hash.update((args.len() as u64).to_le_bytes());
    for arg in args { string(&mut hash, arg); }
    hash.update([u8::from(cwd.is_some())]);
    if let Some(cwd) = cwd { string(&mut hash, cwd); }
    hash.update((env.len() as u64).to_le_bytes());
    for (key, value) in env {
        string(&mut hash, key);
        string(&mut hash, value);
    }
    hash.update([u8::from(*pause_after_exit)]);
    format!("{:x}", hash.finalize())
}

fn name_key(name: &str) -> Result<String, Error> {
    if name.len() > 256 || name.trim().is_empty() || name.chars().count() > 64
        || name.chars().any(|c| c.is_control() || matches!(c, '\u{061c}' | '\u{200e}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{206f}'))
    {
        return Err(Error::Invalid);
    }
    Ok(name.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase())
}

fn filename(key: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(b"purrminal:layout-name:v1\0");
    hash.update(key.as_bytes());
    format!("{:x}.toml", hash.finalize())
}

fn hex_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

impl Record {
    pub(crate) fn is_mixed_recipe(&self) -> bool {
        fn ssh(n: &Node) -> bool {
            match n {
                Node::SshRef { .. } => true,
                Node::Leaf { .. } => false,
                Node::Split { first, second, .. } => ssh(first) || ssh(second),
            }
        }
        ssh(&self.root)
    }

    pub(crate) fn validate(&self) -> Result<(), Error> {
        name_key(&self.name)?;
        let mut leaves = 0;
        let mut locals = 0;
        fn visit(node: &Node, depth: usize, leaves: &mut usize, locals: &mut usize) -> Result<(), Error> {
            if depth > MAX_DEPTH { return Err(Error::Invalid); }
            match node {
                Node::Leaf { profile, fingerprint, cwd } => {
                    if !Path::new(cwd).is_absolute() || cwd.len() > 4096 || cwd.contains('\0') {
                        return Err(Error::Invalid);
                    }
                    match (profile.as_deref(), fingerprint.as_deref()) {
                        (None, Some(hash)) if hex_digest(hash) => {}
                        (Some(id), Some(hash)) if !id.trim().is_empty() && id.len() <= 1024
                            && !id.contains('\0') && hex_digest(hash) => {}
                        _ => return Err(Error::Invalid),
                    }
                    *locals += 1;
                    *leaves += 1;
                    if *leaves > MAX_PANES { return Err(Error::Invalid); }
                }
                Node::SshRef { profile_ref, fingerprint } => {
                    if !hex_digest(profile_ref) || !hex_digest(fingerprint) { return Err(Error::Invalid); }
                    *leaves += 1;
                    if *leaves > MAX_PANES { return Err(Error::Invalid); }
                }
                Node::Split { ratio, first, second, .. } => {
                    if !(0.05..=0.95).contains(ratio) { return Err(Error::Invalid); }
                    visit(first, depth + 1, leaves, locals)?;
                    visit(second, depth + 1, leaves, locals)?;
                }
            }
            Ok(())
        }
        visit(&self.root, 0, &mut leaves, &mut locals)?;
        if locals == 0 || leaves < 2 || self.focus >= leaves { return Err(Error::Invalid); }
        Ok(())
    }
}

// Flat preorder makes the on-disk depth and node budget independent of a
// recursive deserializer. Never prune an invalid branch or clamp an index.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiskRecord {
    version: u32,
    name: String,
    focus: usize,
    nodes: Vec<DiskNode>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum DiskNode {
    Ssh { profile_ref: String, fingerprint: String },
    Leaf { profile: Option<String>, fingerprint: Option<String>, cwd: String },
    Split { vertical: bool, ratio: f32 },
}

fn encode(record: &Record) -> Result<String, Error> {
    record.validate()?;
    fn flatten(node: &Node, nodes: &mut Vec<DiskNode>) {
        match node {
            Node::Leaf { profile, fingerprint, cwd } => nodes.push(DiskNode::Leaf {
                profile: profile.clone(), fingerprint: fingerprint.clone(), cwd: cwd.clone(),
            }),
            Node::SshRef { profile_ref, fingerprint } => nodes.push(DiskNode::Ssh {
                profile_ref: profile_ref.clone(), fingerprint: fingerprint.clone(),
            }),
            Node::Split { vertical, ratio, first, second } => {
                nodes.push(DiskNode::Split { vertical: *vertical, ratio: *ratio });
                flatten(first, nodes);
                flatten(second, nodes);
            }
        }
    }
    let mut nodes = Vec::new();
    flatten(&record.root, &mut nodes);
    let version = if record.is_mixed_recipe() { MIXED_VERSION } else { VERSION };
    let disk = DiskRecord { version, name: record.name.clone(), focus: record.focus, nodes };
    let text = toml::to_string(&disk).map_err(|_| Error::Invalid)?;
    if text.len() as u64 > MAX_BYTES { return Err(Error::RecordTooLarge); }
    Ok(text)
}

fn decode_version(text: &str, expected_version: u32) -> Result<Record, Error> {
    #[derive(Deserialize)]
    struct Header { version: u32 }
    let header: Header = toml::from_str(text).map_err(|_| Error::Invalid)?;
    if header.version != expected_version { return Err(Error::UnsupportedVersion); }
    let disk: DiskRecord = toml::from_str(text).map_err(|_| Error::Invalid)?;
    if disk.nodes.len() > 2 * MAX_PANES - 1 { return Err(Error::Invalid); }
    fn node(nodes: &mut impl Iterator<Item = DiskNode>, depth: usize) -> Result<Node, Error> {
        if depth > MAX_DEPTH { return Err(Error::Invalid); }
        Ok(match nodes.next().ok_or(Error::Invalid)? {
            DiskNode::Leaf { profile, fingerprint, cwd } => Node::Leaf { profile, fingerprint, cwd },
            DiskNode::Ssh { profile_ref, fingerprint } => Node::SshRef { profile_ref, fingerprint },
            DiskNode::Split { vertical, ratio } => Node::Split {
                vertical, ratio, first: Box::new(node(nodes, depth + 1)?),
                second: Box::new(node(nodes, depth + 1)?),
            },
        })
    }
    let mut nodes = disk.nodes.into_iter();
    let record = Record { name: disk.name, focus: disk.focus, root: node(&mut nodes, 0)? };
    if nodes.next().is_some() || record.is_mixed_recipe() != (expected_version == MIXED_VERSION) { return Err(Error::Invalid); }
    record.validate()?;
    Ok(record)
}

fn sidecar(config: &Path) -> Result<PathBuf, Error> {
    let mut name = config.file_name().ok_or(Error::Invalid)?.to_os_string();
    name.push(".named-layouts");
    Ok(config.with_file_name(name))
}

// A FIFO is not an input file. On Linux refuse symlinks and avoid blocking
// even if the entry is replaced between the metadata check and open.
fn open_regular(path: &Path, write_lock: bool) -> Result<File, Error> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => return Err(Error::Invalid),
        Ok(_) => {}
        Err(e) if write_lock && e.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(Error::Io),
    }
    let mut options = OpenOptions::new();
    options.read(true).write(write_lock).create(write_lock).truncate(false);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).mode(0o600);
    }
    let file = options.open(path).map_err(|_| Error::Io)?;
    if !file.metadata().map_err(|_| Error::Io)?.is_file() { return Err(Error::Invalid); }
    Ok(file)
}

pub(crate) fn load(config: &Path) -> Result<Vec<Record>, Error> {
    read_catalog(&sidecar(config)?).map(|(records, _)| records)
}

fn read_catalog(dir: &Path) -> Result<(Vec<Record>, usize), Error> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if !meta.is_dir() => return Err(Error::Invalid),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), 0)),
        Err(_) => return Err(Error::Io),
    }
    let mut records = Vec::new();
    let mut entries = 0;
    for entry in fs::read_dir(dir).map_err(|_| Error::Io)? {
        let entry = entry.map_err(|_| Error::Io)?;
        // Every catalog has at most one writer lock. It does not consume
        // catalog capacity, including when it is first created.
        if entry.file_name() == ".lock" { continue; }
        entries += 1;
        // Bound reads even if stale staging or unrelated files accumulate.
        if entries > MAX_CATALOG_ENTRIES { return Err(Error::CatalogFull); }
        let path = entry.path();
        // Older local-only readers skip .mixed rather than rejecting their entire v1 catalog.
        let version = match path.extension().and_then(|ext| ext.to_str()) {
            Some("toml") => VERSION, Some("mixed") => MIXED_VERSION, _ => continue,
        };
        if records.len() >= MAX_RECORDS { return Err(Error::CatalogFull); }
        let file = open_regular(&path, false)?;
        let mut buf = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut buf).map_err(|_| Error::Io)?;
        if buf.len() as u64 > MAX_BYTES { return Err(Error::RecordTooLarge); }
        let record = decode_version(std::str::from_utf8(&buf).map_err(|_| Error::Invalid)?, version)?;
        let key = name_key(&record.name)?;
        if path.file_name() != record_filename(&key, record.is_mixed_recipe()).file_name() { return Err(Error::Invalid); }
        records.push((key, record));
    }
    records.sort_by(|a, b| a.0.cmp(&b.0));
    // A downgraded writer might have created a same-name .toml beside a
    // .mixed file. Never choose one on the basis of directory iteration order.
    if records.windows(2).any(|pair| pair[0].0 == pair[1].0) { return Err(Error::Invalid); }
    Ok((records.into_iter().map(|(_, r)| r).collect(), entries))
}

fn record_filename(key: &str, mixed: bool) -> PathBuf {
    let file = PathBuf::from(filename(key));
    if mixed { file.with_extension("mixed") } else { file }
}

struct CatalogLock(File);

impl Drop for CatalogLock {
    fn drop(&mut self) {
        // Close-on-exec still lets a concurrent PTY fork briefly inherit
        // the open file description. Release explicitly so such a child
        // cannot hold the finished transaction's advisory lock.
        let _ = self.0.unlock();
    }
}

/// Read-only snapshot, not a reservation. The writer repeats the same check
/// under its lock immediately before inserting.
pub(crate) fn check_new_name(config: &Path, name: &str) -> Result<(), Error> {
    check_available(&sidecar(config)?, &name_key(name)?)
}

fn check_available(dir: &Path, key: &str) -> Result<(), Error> {
    let (records, entries) = read_catalog(dir)?;
    if records.iter().any(|r| name_key(&r.name).as_deref() == Ok(key)) { return Err(Error::Exists); }
    // Some platforms publish by linking before removing the temporary name.
    // Leave room for both names so this write cannot exceed the reader's budget.
    if records.len() >= MAX_RECORDS || entries > MAX_CATALOG_ENTRIES - 2 {
        return Err(Error::CatalogFull);
    }
    Ok(())
}

/// Insert only; no layout, settings or session file is ever replaced. A
/// stable advisory writer lock bounds the catalog even across simultaneous
/// inserts with different names.
pub(crate) fn save_new(config: &Path, record: &Record) -> Result<(), Error> {
    let text = encode(record)?;
    let key = name_key(&record.name)?;
    let dir = sidecar(config)?;
    if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|_| Error::Io)?;
    }
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(Error::Io),
    }
    if !fs::symlink_metadata(&dir).map_err(|_| Error::Io)?.is_dir() { return Err(Error::Invalid); }
    let lock = open_regular(&dir.join(".lock"), true)?;
    lock.try_lock().map_err(|err| match err {
        std::fs::TryLockError::WouldBlock => Error::Busy,
        std::fs::TryLockError::Error(_) => Error::Io,
    })?;
    let _lock = CatalogLock(lock);
    check_available(&dir, &key)?;
    let mut staged = tempfile::Builder::new().prefix(".stage-").tempfile_in(&dir).map_err(|_| Error::Io)?;
    staged.write_all(text.as_bytes()).map_err(|_| Error::Io)?;
    staged.as_file().sync_all().map_err(|_| Error::Io)?;
    staged.persist_noclobber(dir.join(record_filename(&key, record.is_mixed_recipe()))).map_err(|e| {
        if e.error.kind() == io::ErrorKind::AlreadyExists { Error::Exists } else { Error::Io }
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn completed_write_releases_the_lock_even_if_its_descriptor_was_inherited() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".lock");
        let primary = open_regular(&path, true).unwrap();
        primary.try_lock().unwrap();
        let inherited = primary.try_clone().unwrap();
        let second = open_regular(&path, true).unwrap();
        assert!(second.try_lock().is_err());
        drop(CatalogLock(primary));
        second.try_lock().unwrap();
        second.unlock().unwrap();
        drop(inherited);
    }

    fn leaf(path: &Path) -> Node {
        Node::Leaf {
            profile: None,
            fingerprint: Some(fingerprint(&LocalOptions::default())),
            cwd: path.to_str().unwrap().to_owned(),
        }
    }

    fn record(name: &str, path: &Path) -> Record {
        Record {
            name: name.to_owned(),
            root: Node::Split { vertical: true, ratio: 0.27,
                first: Box::new(leaf(path)), second: Box::new(leaf(path)) },
            focus: 1,
        }
    }

    #[test]
    fn round_trip_is_private_literal_create_only_and_scoped_to_one_config() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("one.toml");
        let first = record("../构建  LAB", &dir.path().join("Alias @ "));
        assert_eq!(load(&config), Ok(vec![]));
        assert!(!sidecar(&config).unwrap().exists());
        assert_eq!(save_new(&config, &first), Ok(()));
        let duplicate = record(" ../构建 lab ", dir.path());
        assert_eq!(save_new(&config, &duplicate), Err(Error::Exists));
        assert_eq!(load(&config), Ok(vec![first.clone()]));
        assert_eq!(load(&dir.path().join("two.toml")), Ok(vec![]));
        assert!(!config.exists());
        let data = sidecar(&config).unwrap().join(filename(&name_key(&first.name).unwrap()));
        #[cfg(unix)] {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(data.metadata().unwrap().permissions().mode() & 0o077, 0);
        }
        assert_eq!(fs::read_to_string(data).unwrap(), encode(&first).unwrap());
    }

    #[test]
    fn mixed_recipes_are_review_records_not_v1_local_launch_records() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        let old = record("Local", tmp.path());
        let mut mix = record("Mix", tmp.path());
        let Node::Split { second, .. } = &mut mix.root else { unreachable!() };
        **second = Node::SshRef { profile_ref: "a".repeat(64), fingerprint: "b".repeat(64) };
        assert!(mix.is_mixed_recipe());
        assert!(!old.is_mixed_recipe());
        save_new(&config, &old).unwrap();
        save_new(&config, &mix).unwrap();
        assert_eq!(load(&config).unwrap(), [old.clone(), mix.clone()]);
        let local_text = encode(&old).unwrap();
        let mixed_text = encode(&mix).unwrap();
        assert!(local_text.contains("version = 1"));
        assert!(mixed_text.contains("version = 2"));
        assert_eq!(decode_version(&mixed_text, VERSION), Err(Error::UnsupportedVersion));
        assert_eq!(decode_version(&mixed_text.replace("version = 2", "version = 1"), VERSION), Err(Error::Invalid));
        assert_eq!(decode_version(&local_text.replace("version = 1", "version = 2"), MIXED_VERSION), Err(Error::Invalid));
        assert_eq!(decode_version(&mixed_text.replace(&"a".repeat(64), "not-a-digest"), MIXED_VERSION), Err(Error::Invalid));
        assert!(sidecar(&config).unwrap().join(record_filename("mix", true)).is_file());
        assert!(!sidecar(&config).unwrap().join(filename("mix")).exists());
        let same_name = Record { name: mix.name.clone(), ..old };
        assert_eq!(save_new(&config, &same_name), Err(Error::Exists));
        // A downgraded binary only recognizes v1 TOML entries. If it later
        // writes a colliding v1 name, a new reader must not silently prefer either.
        std::fs::write(sidecar(&config).unwrap().join(filename("mix")), encode(&same_name).unwrap()).unwrap();
        assert_eq!(load(&config), Err(Error::Invalid));
    }

    #[test]
    fn nested_layout_preserves_each_occurrence_of_the_same_profile() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        let witness = fingerprint(&LocalOptions::default());
        let pane = |directory: &str| {
            let cwd = tmp.path().join(directory);
            fs::create_dir(&cwd).unwrap();
            Box::new(Node::Leaf {
                profile: Some("local:shared".into()),
                fingerprint: Some(witness.clone()),
                cwd: cwd.to_str().unwrap().to_owned(),
            })
        };
        let layout = Record {
            name: "Nested layout".into(),
            root: Node::Split {
                vertical: true,
                ratio: 0.3,
                first: pane("工作 tree"),
                second: Box::new(Node::Split {
                    vertical: false,
                    ratio: 0.65,
                    first: pane("logs & reports"),
                    second: pane("build"),
                }),
            },
            focus: 2,
        };

        save_new(&config, &layout).unwrap();
        assert_eq!(load(&config).unwrap(), [layout]);
    }

    #[test]
    fn witnesses_cover_full_launch_options_without_serializing_them() {
        let dir = tempfile::tempdir().unwrap();
        let mut options = LocalOptions {
            command: "PRIVATE_PROGRAM".into(), args: vec!["PRIVATE_ARG".into()],
            env: [("PRIVATE_VAR".into(), "PRIVATE_VALUE".into())].into(),
            cwd: Some("PRIVATE_CONFIG_CWD".into()), pause_after_exit: true,
        };
        let expected = fingerprint(&options);
        assert!(hex_digest(&expected));
        let mut r = record("safe", dir.path());
        let Node::Split { first, .. } = &mut r.root else { unreachable!() };
        **first = Node::Leaf {
            profile: Some("local:reviewed".into()), fingerprint: Some(expected.clone()),
            cwd: dir.path().to_str().unwrap().to_owned(),
        };
        let text = encode(&r).unwrap();
        assert!(!text.contains("PRIVATE_"));
        assert_eq!(decode_version(&text, VERSION).unwrap(), r);
        for change in [
            |o: &mut LocalOptions| o.command.push('x'),
            |o: &mut LocalOptions| o.args.push(String::new()),
            |o: &mut LocalOptions| { o.env.insert("PRIVATE_VAR".into(), String::new()); },
            |o: &mut LocalOptions| o.cwd = None,
            |o: &mut LocalOptions| o.pause_after_exit = false,
        ] {
            let mut other = options.clone(); change(&mut other);
            assert_ne!(fingerprint(&other), expected);
        }
        options.args = vec!["ab".into(), "c".into()];
        let split_a = fingerprint(&options);
        options.args = vec!["a".into(), "bc".into()];
        assert_ne!(fingerprint(&options), split_a);
        options.cwd = Some(String::new());
        let empty = fingerprint(&options);
        options.cwd = None;
        assert_ne!(fingerprint(&options), empty);
    }

    #[test]
    fn malformed_future_and_mismatched_entries_block_writes_without_replacement() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        let r = record("Original", tmp.path());
        save_new(&config, &r).unwrap();
        let dest = sidecar(&config).unwrap().join(filename("original"));
        let original = fs::read_to_string(&dest).unwrap();
        for (bad, err) in [
            ("broken [".to_owned(), Error::Invalid),
            ("version = 2\nunknown = true\n".to_owned(), Error::UnsupportedVersion),
            (format!("unknown = true\n{original}"), Error::Invalid),
            (original.replace("Original", "Mismatched"), Error::Invalid),
            (format!("{original}\n[[nodes]]\nkind = 'leaf'\ncwd = '/'\n"), Error::Invalid),
            (format!("{}\n", "x".repeat(MAX_BYTES as usize)), Error::RecordTooLarge),
        ] {
            fs::write(&dest, &bad).unwrap();
            assert_eq!(load(&config), Err(err));
            assert_eq!(save_new(&config, &record("New", tmp.path())), Err(err));
            assert_eq!(fs::read_to_string(&dest).unwrap(), bad);
            assert!(!sidecar(&config).unwrap().join(filename("new")).exists());
        }
    }

    #[test]
    fn validate_refuses_incomplete_or_unrepresentable_trees_without_clamping() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path();
        let base = record("Shape", p);
        let rejected = |n: Node| {
            let r = Record { root: n, ..base.clone() };
            assert_eq!(r.validate(), Err(Error::Invalid));
        };
        rejected(leaf(p)); // A single pane isn't a named split.
        for f in [f32::NAN, f32::INFINITY, 0.01, 0.99] {
            rejected(Node::Split { vertical: false, ratio: f, first: Box::new(leaf(p)), second: Box::new(leaf(p)) });
        }
        let mut chain = leaf(p);
        for _ in 0..=MAX_DEPTH {
            chain = Node::Split { vertical: true, ratio: 0.5, first: Box::new(chain), second: Box::new(leaf(p)) };
        }
        rejected(chain);
        let mut no_witness = base.clone();
        if let Node::Split { first, .. } = &mut no_witness.root
            && let Node::Leaf { fingerprint, .. } = first.as_mut() { *fingerprint = None; }
        assert_eq!(no_witness.validate(), Err(Error::Invalid));
        let mut bad_focus = base;
        bad_focus.focus = 2;
        assert_eq!(bad_focus.validate(), Err(Error::Invalid));
        for name in ["", "  ", "\u{202e}misleading", "break\nrow", "a\u{2066}", "a\u{007f}"] {
            assert_eq!(record(name, p).validate(), Err(Error::Invalid));
        }
    }

    #[test]
    fn maximum_pane_count_round_trips_and_overflow_leaves_catalog_unchanged() {
        fn balanced_tree(path: &Path, count: usize) -> Node {
            if count == 1 {
                return leaf(path);
            }
            let first = count / 2;
            Node::Split {
                vertical: count % 2 == 0,
                ratio: 0.5,
                first: Box::new(balanced_tree(path, first)),
                second: Box::new(balanced_tree(path, count - first)),
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        let at_limit = Record {
            name: "Maximum panes".into(),
            root: balanced_tree(tmp.path(), MAX_PANES),
            focus: MAX_PANES - 1,
        };
        save_new(&config, &at_limit).unwrap();

        let overflow = Record {
            name: "One pane too many".into(),
            root: balanced_tree(tmp.path(), MAX_PANES + 1),
            focus: MAX_PANES,
        };
        assert_eq!(save_new(&config, &overflow), Err(Error::Invalid));
        assert_eq!(load(&config).unwrap(), [at_limit]);
    }

    #[test]
    fn writers_are_exclusive_and_duplicate_names_do_not_clobber() {
        use std::sync::{Arc, Barrier};
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("isolated.toml");
        let a = record("SHARED", tmp.path());
        let b = record("shared", tmp.path());
        let barrier = Arc::new(Barrier::new(2));
        let items = std::thread::scope(|scope| {
            let handles: Vec<_> = [&a, &b].into_iter().map(|r| {
                let barrier = barrier.clone();
                let p = &path;
                scope.spawn(move || { barrier.wait(); save_new(p, r) })
            }).collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect::<Vec<_>>()
        });
        assert_eq!(items.iter().filter(|r| r.is_ok()).count(), 1);
        assert!(items.iter().all(|r| matches!(r, Ok(()) | Err(Error::Busy | Error::Exists))));
        let loaded = load(&path).unwrap();
        assert!(loaded == [a] || loaded == [b]);
    }

    #[test]
    fn busy_writer_can_be_retried_after_lock_release() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let original = record("Original", tmp.path());
        let next = record("Next", tmp.path());
        save_new(&path, &original).unwrap();
        let lock = open_regular(&sidecar(&path).unwrap().join(".lock"), true).unwrap();
        lock.try_lock().unwrap();
        assert_eq!(save_new(&path, &next), Err(Error::Busy));
        assert_eq!(load(&path).unwrap(), [original.clone()]);
        drop(lock);
        save_new(&path, &next).unwrap();
        assert_eq!(load(&path).unwrap(), [next, original]);
    }

    #[test]
    fn save_messages_distinguish_size_limits_from_duplicate_names() {
        let messages = [
            Error::Exists.save_message(),
            Error::CatalogFull.save_message(),
            Error::Busy.save_message(),
            Error::RecordTooLarge.save_message(),
            Error::Io.save_message(),
        ];
        assert_eq!(messages.into_iter().collect::<std::collections::BTreeSet<_>>().len(), 5);
        assert!(Error::CatalogFull.save_message().contains("catalog is full"));
        assert!(Error::RecordTooLarge.save_message().contains("file size"));
    }

    #[test]
    fn crowded_directory_rejects_new_layout_without_hiding_existing_layouts() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        let original = record("Original", tmp.path());
        save_new(&config, &original).unwrap();
        let dir = sidecar(&config).unwrap();
        for i in 0..MAX_CATALOG_ENTRIES - 3 {
            fs::write(dir.join(format!("unrelated-{i}")), []).unwrap();
        }

        let last = record("Last accepted", tmp.path());
        save_new(&config, &last).unwrap();
        let rejected = record("Rejected", tmp.path());
        assert_eq!(save_new(&config, &rejected), Err(Error::CatalogFull));
        assert_eq!(load(&config).unwrap(), [last, original]);
        assert!(!dir.join(filename("rejected")).exists());
    }

    #[test]
    fn max_catalog_size_and_rejected_names_do_not_overwrite_state() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("cfg.toml");
        for i in 0..MAX_RECORDS { save_new(&path, &record(&format!("r{i}"), tmp.path())).unwrap(); }
        assert_eq!(check_new_name(&path, "excess"), Err(Error::CatalogFull));
        assert_eq!(check_new_name(&path, " R0 "), Err(Error::Exists));
        assert_eq!(save_new(&path, &record("excess", tmp.path())), Err(Error::CatalogFull));
        assert_eq!(load(&path).unwrap().len(), MAX_RECORDS);
    }

    #[cfg(unix)]
    #[test]
    fn catalog_or_record_links_are_not_followed() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        let outside = tmp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        let dir = sidecar(&config).unwrap();
        symlink(&outside, &dir).unwrap();
        assert_eq!(load(&config), Err(Error::Invalid));
        assert_eq!(save_new(&config, &record("Refused", tmp.path())), Err(Error::Invalid));
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        fs::remove_file(&dir).unwrap();
        save_new(&config, &record("OK", tmp.path())).unwrap();
        let unsafe_path = dir.join(filename("other"));
        symlink(dir.join(filename("ok")), &unsafe_path).unwrap();
        assert_eq!(load(&config), Err(Error::Invalid));
    }
}
