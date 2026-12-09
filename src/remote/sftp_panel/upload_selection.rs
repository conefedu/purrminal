//! The picker, desktop drop and typed-path upload share this preflight.
//! Only the final local component becomes a remote name; parent paths remain OS-native.

use super::Translator;
use std::path::PathBuf;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SelectionError {
    MissingName(usize),
    NonUnicodeName(usize),
}

impl SelectionError {
    pub(super) fn message(self, tr: Translator) -> String {
        match self {
            Self::MissingName(item) => tr.tf("No uploads started: item {} has no name. Select a named file or folder.", &[&item]),
            Self::NonUnicodeName(item) => tr.tf("No uploads started: item {} has a name that isn't valid Unicode. Rename it locally and select it again.", &[&item]),
        }
    }
}

/// Plan the whole selection before the panel queues even its first transfer.
/// Lossy conversion would alias distinct OS names to a legitimate literal U+FFFD.
pub(super) fn plan<'a>(
    cwd: &str,
    paths: &'a [PathBuf],
) -> Result<Vec<(&'a PathBuf, String)>, SelectionError> {
    paths.iter().enumerate().map(|(index, local)| {
        let item = index + 1;
        let name = local.file_name().ok_or(SelectionError::MissingName(item))?;
        let name = name.to_str().ok_or(SelectionError::NonUnicodeName(item))?;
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

    #[cfg(unix)]
    #[test]
    fn upload_selection_rejects_lossy_file_and_directory_collisions_before_queueing() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        let temp = tempfile::tempdir().unwrap();
        let literal = temp.path().join("wire-�");
        let bad_file = temp.path().join(OsStr::from_bytes(b"wire-\xff"));
        let bad_dir = temp.path().join(OsStr::from_bytes(b"wire-\xfe"));
        fs::write(&literal, b"keep").unwrap();
        fs::write(&bad_file, b"file").unwrap();
        fs::create_dir(&bad_dir).unwrap();

        // Both unrepresentable roots used to target the legitimate "/dst/wire-�".
        for bad in [&bad_file, &bad_dir] {
            assert_eq!(plan("/dst", &[literal.clone(), bad.clone()]), Err(SelectionError::NonUnicodeName(2)));
            assert_eq!(plan("/dst", &[bad.clone(), literal.clone()]), Err(SelectionError::NonUnicodeName(1)));
        }
        // An unrepresentable *parent* isn't sent to the peer: the exact local path
        // must remain usable for a child whose own name is representable.
        let child = bad_dir.join("子.txt");
        fs::write(&child, b"child").unwrap();
        let paths = [child, literal];
        assert_eq!(plan("/dst", &paths).unwrap(), vec![(&paths[0], "/dst/子.txt".into()), (&paths[1], "/dst/wire-�".into())]);
    }

    #[cfg(windows)]
    #[test]
    fn upload_selection_rejects_unpaired_utf16_in_local_basename() {
        use std::{ffi::OsString, os::windows::ffi::OsStringExt};
        let bad = PathBuf::from(OsString::from_wide(&[b'x' as u16, 0xdfff]));
        assert_eq!(plan("/dst", &[bad]), Err(SelectionError::NonUnicodeName(1)));
    }
}
