//! Explicit, offline import of one Tabby local split into a Purrminal
//! layout. The plan and save paths enter before the GUI, vault or session
//! checkpoint code. Neither imports a command or starts a terminal.
use std::{ffi::OsString, path::Path};

pub(crate) const USAGE: &str =
    "usage: purrminal --import-tabby-layout FILE ROW NAME --default-shell [--save PLAN_SHA256]";

pub(crate) fn run(config: Option<&Path>, args: impl IntoIterator<Item = OsString>) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    { linux::run(config, args) }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (config, args);
        Err("Importing named local layouts is currently available on Linux only.".into())
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use crate::named_layout::{self as saved, Node, Record};
    use crate::session::{LaunchSpec, StrictCwd};
    use purrminal_config::{Config, LocalOptions, import::{LocalSplitNode, local_split_source}};
    use sha2::{Digest, Sha256};
    use std::{
        ffi::{OsStr, OsString},
        fmt::Write as _,
        fs::OpenOptions,
        io::{Read as _, Write as _},
        os::{fd::AsRawFd, unix::fs::{MetadataExt, OpenOptionsExt}},
        path::{Path, PathBuf},
    };

    const MAX_SOURCE: u64 = 1024 * 1024;
    const MAX_CONFIG: u64 = 8 * 1024 * 1024;

    struct Request {
        source: PathBuf,
        row: usize,
        name: String,
        expected: Option<String>,
    }

    fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Request, &'static str> {
        let mut args = args.into_iter();
        let source = args.next().filter(|p| !p.is_empty()).map(PathBuf::from)
            .ok_or("Specify the Tabby YAML source file.")?;
        let row = args.next().and_then(|s| s.into_string().ok())
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse().ok()).filter(|row| *row != 0)
            .ok_or("Specify the 1-based source profile row.")?;
        let name = args.next().and_then(|s| s.into_string().ok())
            .ok_or("Specify a UTF-8 Purrminal layout name.")?;
        if args.next().as_deref() != Some(OsStr::new("--default-shell")) {
            return Err("Use --default-shell to explicitly map every pane to Purrminal's built-in shell.");
        }
        let expected = match args.next() {
            None => None,
            Some(flag) if flag == "--save" => {
                let token = args.next().and_then(|s| s.into_string().ok())
                    .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
                    .ok_or("--save requires the Plan SHA-256 from a read-only run.")?;
                if args.next().is_some() { return Err("Unexpected arguments after the plan hash."); }
                Some(token)
            }
            Some(_) => return Err("Expected --save followed by a plan hash, or no more arguments."),
        };
        Ok(Request { source, row, name, expected })
    }

    fn bounded_regular(path: &Path, limit: u64, missing_ok: bool) -> Result<Option<Vec<u8>>, ()> {
        // O_PATH pins an object without opening a device or FIFO for I/O.
        // Reject the symlink object itself, including a dangling one.
        let mut options = OpenOptions::new();
        options.read(true).custom_flags(libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC);
        let pinned = match options.open(path) {
            Ok(file) => file,
            Err(e) if missing_ok && e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(()),
        };
        let metadata = pinned.metadata().map_err(|_| ())?;
        if !metadata.is_file() || metadata.len() > limit { return Err(()); }
        let file = OpenOptions::new().read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(format!("/proc/self/fd/{}", pinned.as_raw_fd()))
            .map_err(|_| ())?;
        let readable = file.metadata().map_err(|_| ())?;
        if !readable.is_file() || (readable.dev(), readable.ino()) != (metadata.dev(), metadata.ino()) {
            return Err(());
        }
        let mut buf = Vec::new();
        file.take(limit + 1).read_to_end(&mut buf).map_err(|_| ())?;
        if buf.len() as u64 > limit { return Err(()); }
        Ok(Some(buf))
    }

    fn check_config(path: &Path) -> Result<(), &'static str> {
        const ERROR: &str = "The destination configuration could not be read safely. No layout was saved.";
        let Some(bytes) = bounded_regular(path, MAX_CONFIG, true).map_err(|_| ERROR)? else { return Ok(()); };
        let text = std::str::from_utf8(&bytes).map_err(|_| ERROR)?;
        Config::from_toml_str(text).map(drop).map_err(|_| ERROR)
    }

    fn to_record(node: LocalSplitNode, witness: &str, shell: &str, panes: &mut usize) -> Result<Node, String> {
        Ok(match node {
            LocalSplitNode::Leaf { cwd } => {
                *panes += 1;
                let dir = StrictCwd::open(Path::new(&cwd))
                    .map_err(|_| format!("The working directory for pane {} is unavailable. Nothing was saved.", *panes))?;
                let spec = LaunchSpec { program: shell.into(), args: vec![], cwd: None, env: Default::default() };
                dir.check_command(&spec).map_err(|_| "Purrminal's built-in shell is not available. Nothing was saved.")?;
                Node::Leaf { cwd, profile: None, fingerprint: Some(witness.to_string()) }
            }
            LocalSplitNode::Split { vertical, ratio, first, second } => Node::Split {
                vertical, ratio, first: Box::new(to_record(*first, witness, shell, panes)?),
                second: Box::new(to_record(*second, witness, shell, panes)?),
            },
        })
    }

    // This is an equality check on what was reviewed, not a secret or a
    // substitute for validating the current catalog at the time of saving.
    fn plan_hash(bytes: &[u8], row: usize, name: &str, config: &Path, witness: &str) -> String {
        fn part(hash: &mut Sha256, bytes: &[u8]) {
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        }
        let mut hash = Sha256::new();
        hash.update(b"purrminal:tabby-layout-plan:v1\0");
        part(&mut hash, bytes);
        part(&mut hash, &(row as u64).to_le_bytes());
        part(&mut hash, name.as_bytes());
        part(&mut hash, config.as_os_str().as_encoded_bytes());
        part(&mut hash, witness.as_bytes());
        format!("{:x}", hash.finalize())
    }

    fn describe(node: &Node, level: usize, text: &mut String) -> Result<(), &'static str> {
        let indent = "  ".repeat(level);
        match node {
            Node::Leaf { cwd, .. } => { let _ = writeln!(text, "{indent}Local shell in {cwd:?}"); }
            Node::SshRef { .. } => return Err("This import supports only local split layouts."),
            Node::Split { vertical, ratio, first, second } => {
                let axis = if *vertical { "Stacked" } else { "Side by side" };
                let _ = writeln!(text, "{indent}{axis} ({:.1}%)", ratio * 100.0);
                describe(first, level + 1, text)?;
                describe(second, level + 1, text)?;
            }
        }
        Ok(())
    }

    fn store_error(error: saved::Error) -> &'static str {
        match error {
            saved::Error::Exists => "A layout with this name already exists. Nothing was overwritten.",
            saved::Error::CatalogFull | saved::Error::RecordTooLarge | saved::Error::Busy => error.save_message(),
            saved::Error::Invalid | saved::Error::UnsupportedVersion | saved::Error::Io =>
                "The layout store is unavailable. Back up and check the layout files; nothing was overwritten.",
        }
    }

    pub(super) fn run(config: Option<&Path>, args: impl IntoIterator<Item = OsString>) -> Result<(), String> {
        let request = parse(args)?;
        let config = config.ok_or("No Purrminal destination configuration path is available.")?;
        let destination = if config.is_absolute() {
            config.to_owned()
        } else {
            std::env::current_dir().map_err(|_| "Could not resolve the destination configuration path.")?.join(config)
        };
        if destination.file_name().is_none() {
            return Err("The destination needs a configuration filename.".into());
        }
        let bytes = bounded_regular(&request.source, MAX_SOURCE, false)
            .map_err(|_| "Read a regular, non-symlink Tabby YAML file of at most 1 MiB.")?
            .ok_or("The Tabby YAML file is missing.")?;
        let source = std::str::from_utf8(&bytes).map_err(|_| "The Tabby YAML file must use UTF-8.")?;
        let tree = local_split_source(source, request.row).map_err(|e| e.to_string())?;
        let shell = crate::local_shell::default_shell();
        if !Path::new(&shell).is_absolute() {
            return Err("Purrminal's built-in shell must be an absolute executable path.".into());
        }
        // Match Workspace's effective built-in options: no configured cwd,
        // arguments or environment, and a resolved absolute program.
        let witness = saved::fingerprint(&LocalOptions { command: shell.clone(), ..Default::default() });
        let token = plan_hash(&bytes, request.row, &request.name, &destination, &witness);
        if request.expected.as_ref().is_some_and(|expected| *expected != token) {
            return Err("The reviewed plan changed. Run the read-only command again; nothing was saved.".into());
        }
        let root = to_record(tree, &witness, &shell, &mut 0)?;
        let record = Record { name: request.name, root, focus: 0 };
        record.validate().map_err(|_| "Use a valid layout name and a tree within the layout limits.")?;

        check_config(&destination)?;
        // Refuse a broken catalog before even creating a writer lock. The
        // storage layer repeats validation under the lock to fence races.
        saved::load(&destination).map_err(store_error)?;
        if request.expected.is_some() {
            // The catalog is read and validated again under the writer lock.
            saved::save_new(&destination, &record).map_err(store_error)?;
            writeln!(std::io::stdout().lock(), "Saved layout {:?}. No terminal was opened.", record.name)
                .map_err(|_| "The layout was saved, but confirmation could not be printed.")?;
        } else {
            let mut summary = format!(
                "Read-only plan for {:?} (source profile row {}).\nDestination configuration: {:?}\nEvery pane will use Purrminal's built-in shell: {:?}\nNo Tabby commands, connection options, titles or session state will be copied.\nFirst pane will be focused.\n",
                record.name, request.row, destination, shell,
            );
            describe(&record.root, 0, &mut summary)?;
            let _ = writeln!(summary, "Plan SHA-256: {token}\nNothing was saved. Re-run with --save {token} to save this plan.");
            std::io::stdout().lock().write_all(summary.as_bytes())
                .map_err(|_| "Could not print the read-only plan.")?;
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn parse_strings(args: &[&str]) -> Result<Request, &'static str> {
            parse(args.iter().map(OsString::from))
        }

        #[test]
        fn explicit_mapping_and_review_hash_are_required_for_save() {
            let basic = ["tabby.yaml", "2", "Name", "--default-shell"];
            assert!(parse_strings(&basic).unwrap().expected.is_none());
            assert!(parse_strings(&basic[..3]).is_err());
            for row in ["0", "+2", "-1", "2 ", ""] {
                assert!(parse_strings(&[basic[0], row, basic[2], basic[3]]).is_err(), "{row:?}");
            }
            assert!(parse_strings(&[basic[0], basic[1], basic[2], basic[3], "--save"]).is_err());
            let token = "a".repeat(64);
            assert_eq!(parse_strings(&[basic[0], basic[1], basic[2], basic[3], "--save", &token]).unwrap().expected, Some(token.clone()));
            assert!(parse_strings(&[basic[0], basic[1], basic[2], basic[3], "--save", &token, "--force"]).is_err());
        }

        #[test]
        fn local_import_preview_cannot_describe_saved_ssh_as_a_local_pane() {
            let mut summary = String::new();
            assert!(describe(&Node::SshRef {
                profile_ref: "a".repeat(64), fingerprint: "b".repeat(64),
            }, 0, &mut summary).is_err());
            assert!(summary.is_empty());
        }

        #[test]
        fn plan_hash_binds_source_row_name_destination_and_shell() {
            let baseline = plan_hash(b"source", 2, "Name", Path::new("/root/purrminal.toml"), "shell A");
            for changed in [
                plan_hash(b"sourceX", 2, "Name", Path::new("/root/purrminal.toml"), "shell A"),
                plan_hash(b"source", 1, "Name", Path::new("/root/purrminal.toml"), "shell A"),
                plan_hash(b"source", 2, "name", Path::new("/root/purrminal.toml"), "shell A"),
                plan_hash(b"source", 2, "Name", Path::new("/root/purrminal2.toml"), "shell A"),
                plan_hash(b"source", 2, "Name", Path::new("/root/purrminal.toml"), "shell B"),
            ] {
                assert_ne!(baseline, changed);
            }
        }

        #[test]
        fn bounded_input_does_not_read_special_files_or_follow_final_symlinks() {
            use std::os::unix::fs::symlink;
            let root = tempfile::tempdir().unwrap();
            let good = root.path().join("text");
            let missing = root.path().join("missing");
            let fifo = root.path().join("pipe");
            std::fs::write(&good, b"plain").unwrap();
            let raw = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(raw.as_ptr(), 0o600) }, 0);
            for (name, target) in [("link", &good), ("dangling", &missing)] {
                let link = root.path().join(name);
                symlink(target, &link).unwrap();
                assert!(bounded_regular(&link, 64, true).is_err());
            }
            assert!(bounded_regular(&fifo, 64, true).is_err());
            assert_eq!(bounded_regular(&missing, 64, true), Ok(None));
            assert_eq!(bounded_regular(&good, 5, false), Ok(Some(b"plain".to_vec())));
            assert!(bounded_regular(&good, 4, false).is_err());
        }
    }
}
