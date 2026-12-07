//! Atomically publish complete per-process state snapshots.
use std::{fs, io::{self, Write}, path::Path};

pub(crate) fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut staged = stage(path)?;
    staged.write_all(bytes)?;
    publish(staged, path)
}

fn stage(path: &Path) -> io::Result<tempfile::NamedTempFile> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    tempfile::Builder::new().prefix(".purrminal-state-").tempfile_in(parent)
}

fn publish(staged: tempfile::NamedTempFile, path: &Path) -> io::Result<()> {
    // Same Windows-compatible replacement operation as configuration saves:
    // keep clears temporary attributes; close the handle before renaming.
    let (file, staging_path) = staged.keep().map_err(|failure| failure.error)?;
    drop(file);
    let result = fs::rename(&staging_path, path);
    if result.is_err() {
        let _ = fs::remove_file(staging_path);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simultaneous_stages_publish_complete_whole_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["session.toml", "recent.tsv"] {
            let path = dir.path().join(name);
            replace(&path, b"old").unwrap();
            let mut a = stage(&path).unwrap();
            a.write_all(b"writer-a").unwrap();
            let mut b = stage(&path).unwrap();
            assert_ne!(a.path(), b.path());
            assert_eq!(fs::read(&path).unwrap(), b"old");
            publish(a, &path).unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"writer-a");
            b.write_all(b"writer-b").unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"writer-a");
            publish(b, &path).unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"writer-b");
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn failed_publish_cleans_stage_without_removing_destination() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("nonempty-destination");
        fs::create_dir(&dst).unwrap();
        fs::write(dst.join("original"), b"preserve").unwrap();
        assert!(replace(&dst, b"not allowed").is_err());
        assert_eq!(fs::read(dst.join("original")).unwrap(), b"preserve");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
