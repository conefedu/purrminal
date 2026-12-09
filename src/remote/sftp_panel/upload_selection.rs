//! The picker, desktop drop and typed-path upload share this preflight.
//! Only the final local component becomes a remote name; parent paths remain OS-native.

use super::Translator;
use std::{collections::HashMap, path::PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SelectionError {
    MissingName(usize),
    NonUnicodeName(usize),
    DuplicateName { first: usize, second: usize },
}

impl SelectionError {
    pub(super) fn message(self, tr: Translator) -> String {
        match self {
            Self::MissingName(item) => tr.tf("No uploads started: item {} has no name. Select a named file or folder.", &[&item]),
            Self::NonUnicodeName(item) => tr.tf("No uploads started: item {} has a name that isn't valid Unicode. Rename it locally and select it again.", &[&item]),
            Self::DuplicateName { first, second } => tr.tf("No uploads started: items {} and {} have the same destination name. Select only one or rename one locally.", &[&first, &second]),
        }
    }
}

/// Plan the whole selection before the panel queues even its first transfer.
/// Lossy conversion would alias distinct OS names to a legitimate literal U+FFFD.
/// Every selected root joins the same remote directory, so equal basenames
/// would queue concurrent writes to the same destination. Compare the literal
/// wire names: a remote server's case/normalization rules aren't known here.
pub(super) fn plan<'a>(
    cwd: &str,
    paths: &'a [PathBuf],
) -> Result<Vec<(&'a PathBuf, String)>, SelectionError> {
    let mut first_by_name = HashMap::new();
    paths.iter().enumerate().map(|(index, local)| {
        let item = index + 1;
        let name = local.file_name().ok_or(SelectionError::MissingName(item))?;
        let name = name.to_str().ok_or(SelectionError::NonUnicodeName(item))?;
        if paths.len() > 1 {
            if let Some(first) = first_by_name.insert(name, item) {
                return Err(SelectionError::DuplicateName { first, second: item });
            }
        }
        Ok((local, purrminal_sftp::join(cwd, name)))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::{plan, SelectionError, Translator};
    use crate::i18n::Locale;
    use std::{fs, path::PathBuf};

    #[test]
    fn upload_selection_keeps_literal_names_order_and_local_paths() {
        let temp = tempfile::tempdir().unwrap();
        let names = ["report-�.txt", "测试 & 目录", "cafe\u{301}"];
        let paths = names.map(|name| temp.path().join(name));
        fs::write(&paths[0], b"literal").unwrap();
        fs::create_dir(&paths[1]).unwrap();
        fs::write(&paths[2], b"decomposed").unwrap();
        let uploads = plan("/目标/", &paths).unwrap();
        assert_eq!(uploads.len(), paths.len());
        for ((local, dest), (expected_local, name)) in uploads.into_iter().zip(paths.iter().zip(names)) {
            assert_eq!(local, expected_local);
            assert_eq!(dest, format!("/目标/{name}"));
        }
        assert!(plan("/", &[]).unwrap().is_empty());
    }

    #[test]
    fn upload_selection_rejects_nameless_root_and_reports_position_in_either_language() {
        let paths = [PathBuf::from("one"), PathBuf::from("..")];
        assert_eq!(plan("/", &paths), Err(SelectionError::MissingName(2)));
        assert!(SelectionError::MissingName(2).message(Translator(Locale::English)).contains("item 2"));
        assert!(SelectionError::MissingName(2).message(Translator(Locale::SimplifiedChinese)).contains("第 2 项"));
        assert!(SelectionError::NonUnicodeName(2).message(Translator(Locale::English)).contains("Rename it locally"));
        assert!(SelectionError::NonUnicodeName(2).message(Translator(Locale::SimplifiedChinese)).contains("本地重命名"));
    }

    #[test]
    fn upload_selection_rejects_duplicate_targets_before_any_transfer() {
        let temp = tempfile::tempdir().unwrap();
        let roots = ["one", "two", "three", "four"].map(|dir| {
            let parent = temp.path().join(dir);
            fs::create_dir(&parent).unwrap();
            parent.join("same-报告")
        });
        fs::write(&roots[0], b"first file").unwrap();
        fs::write(&roots[1], b"second file").unwrap();
        fs::create_dir(&roots[2]).unwrap();
        fs::create_dir(&roots[3]).unwrap();
        let unique = temp.path().join("other");
        fs::write(&unique, b"another file").unwrap();
        let between = temp.path().join("in between");
        fs::write(&between, b"yet another file").unwrap();

        // Files, folders, a file vs a folder, and duplicate picks all address
        // the same remote child. Do not return even the non-conflicting prefix.
        for (a, b) in [(0, 1), (0, 2), (2, 0), (2, 3), (0, 0)] {
            let selected = [unique.clone(), roots[a].clone(), between.clone(), roots[b].clone()];
            let err = plan("/目标/", &selected).expect_err("duplicate remote destination");
            assert_eq!(err.message(Translator(Locale::English)),
                "No uploads started: items 2 and 4 have the same destination name. Select only one or rename one locally.");
            let err = plan("/目标/", &selected).unwrap_err();
            assert_eq!(err.message(Translator(Locale::SimplifiedChinese)),
                "未开始本次上传：第 2 项和第 4 项的目标名称相同。请只选一项，或先在本地重命名其中一项。");
        }
    }

    #[test]
    fn upload_selection_compares_literal_names_without_case_or_unicode_folding() {
        let temp = tempfile::tempdir().unwrap();
        // Separate parents keep this test meaningful on case-insensitive and
        // normalization-insensitive local filesystems too.
        let names = ["Readme", "README", "café", "cafe\u{301}"];
        let paths: Vec<_> = names.iter().enumerate().map(|(i, name)| {
            let parent = temp.path().join(i.to_string());
            fs::create_dir(&parent).unwrap();
            let path = parent.join(name);
            fs::write(&path, b"literal").unwrap();
            path
        }).collect();
        let uploads = plan("/dst", &paths).unwrap();
        assert_eq!(uploads.len(), names.len());
        for (i, (path, remote)) in uploads.into_iter().enumerate() {
            assert_eq!(path, &paths[i]);
            assert_eq!(remote, format!("/dst/{}", names[i]));
        }
    }

    #[cfg(unix)]
    fn byte_name_paths(root: &std::path::Path) -> [PathBuf; 3] {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        [
            root.join("wire-�"),
            root.join(OsStr::from_bytes(b"wire-\xff")),
            root.join(OsStr::from_bytes(b"wire-\xfe")),
        ]
    }

    #[cfg(unix)]
    #[test]
    fn upload_selection_rejects_lossy_file_and_directory_collisions_before_queueing() {
        // The planner only inspects path components. Unix OsStr can represent
        // these paths even on a volume that cannot create the corresponding names.
        let [literal, bad_file, bad_dir] = byte_name_paths(std::path::Path::new("selection"));
        // Both unrepresentable roots used to target the legitimate "/dst/wire-�".
        for bad in [&bad_file, &bad_dir] {
            assert_eq!(plan("/dst", &[literal.clone(), bad.clone()]), Err(SelectionError::NonUnicodeName(2)));
            assert_eq!(plan("/dst", &[bad.clone(), literal.clone()]), Err(SelectionError::NonUnicodeName(1)));
        }
        // An unrepresentable *parent* isn't sent to the peer: the exact local path
        // must remain usable for a child whose own name is representable.
        let paths = [bad_dir.join("子.txt"), literal];
        assert_eq!(plan("/dst", &paths).unwrap(), vec![(&paths[0], "/dst/子.txt".into()), (&paths[1], "/dst/wire-�".into())]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn upload_selection_handles_real_linux_byte_names() {
        let temp = tempfile::tempdir().unwrap();
        let [literal, bad_file, bad_dir] = byte_name_paths(temp.path());
        fs::write(&literal, b"keep").unwrap();
        fs::write(&bad_file, b"file").unwrap();
        fs::create_dir(&bad_dir).unwrap();
        fs::write(bad_dir.join("子.txt"), b"child").unwrap();

        // Plan paths returned by the filesystem, without assuming readdir order.
        let read_paths = |dir: &std::path::Path| {
            fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()).collect::<Vec<_>>()
        };
        let roots = read_paths(temp.path());
        assert_eq!(roots.len(), 3);
        assert!([&literal, &bad_file, &bad_dir].iter().all(|p| roots.contains(p)));
        let first_bad = roots.iter().position(|p| p.file_name().unwrap().to_str().is_none()).unwrap();
        assert_eq!(plan("/dst", &roots), Err(SelectionError::NonUnicodeName(first_bad + 1)));

        let children = read_paths(&bad_dir);
        let uploads = plan("/dst", &children).unwrap();
        assert_eq!(uploads.len(), 1);
        assert_eq!(uploads[0].1, "/dst/子.txt");
        assert_eq!(fs::read(uploads[0].0).unwrap(), b"child");
    }

    #[cfg(windows)]
    #[test]
    fn upload_selection_rejects_unpaired_utf16_in_local_basename() {
        use std::{ffi::OsString, os::windows::ffi::OsStringExt};
        let bad = PathBuf::from(OsString::from_wide(&[b'x' as u16, 0xdfff]));
        assert_eq!(plan("/dst", &[bad]), Err(SelectionError::NonUnicodeName(1)));
    }
}
