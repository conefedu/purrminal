//! SFTP for purrminal, opened on an existing SSH connection like Tabby's
//! SFTP panel (a second channel with the `sftp` subsystem on the same
//! [`SshControl`]).
//!
//! Async API; from synchronous code wrap calls in [`purrminal_ssh::block_on`]
//! (`Sftp` is cheap to clone, so move a clone into the future).
//! Transfers report [`Progress`] through a callback that can cancel them by
//! returning `false`, including while visiting a tree of empty directories.
//! File progress is reported again with unchanged counters immediately before
//! publication so cancellation during finalization can still preserve the target.
//! Cancellation is cooperative: in-flight requests, including a rename already
//! submitted to the server, cannot be interrupted.
//! Each file is staged in its destination directory before
//! publication. Cancellation or a mismatch with a known regular file size
//! does not remove or truncate an existing target. A byte count is not a
//! snapshot: same-length edits are not detected.
//! Remote cleanup is best effort if the server disconnects. A recursive
//! transfer commits individual files, not the entire directory atomically.

use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, FileType, OpenFlags, StatusCode};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;
use purrminal_ssh::{SshControl, SshError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const CHUNK: usize = 32 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum SftpError {
    #[error(transparent)]
    Ssh(#[from] SshError),
    #[error("sftp: {0}")]
    Sftp(#[from] russh_sftp::client::error::Error),
    #[error("local file {path}: {source}")]
    Local { path: PathBuf, source: std::io::Error },
    #[error("transfer cancelled")]
    Cancelled,
    #[error("source size mismatch (expected {expected} bytes, observed {observed}); retry when the source is stable")]
    SourceSizeMismatch { expected: u64, observed: u64 },
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, SftpError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum EntryKind {
    Directory,
    File,
    Symlink,
    Other,
}

/// One row of the file browser.
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    /// Full remote path.
    pub path: String,
    pub kind: EntryKind,
    pub size: u64,
    /// Unix mode bits including the file type (`0o100644` …).
    pub mode: u32,
    pub modified: Option<SystemTime>,
}

impl Entry {
    fn new(dir: &str, name: String, a: &FileAttributes) -> Self {
        Self {
            path: join(dir, &name),
            name,
            kind: kind(a),
            size: a.size.unwrap_or(0),
            mode: a.permissions.unwrap_or(0),
            modified: a.modified().ok(),
        }
    }
    pub fn is_dir(&self) -> bool {
        self.kind == EntryKind::Directory
    }
}

fn kind(a: &FileAttributes) -> EntryKind {
    match a.file_type() {
        FileType::Dir => EntryKind::Directory,
        FileType::File => EntryKind::File,
        FileType::Symlink => EntryKind::Symlink,
        FileType::Other => EntryKind::Other,
    }
}

fn expected_download_size(a: &FileAttributes) -> Option<u64> {
    // Some servers report SIZE without Unix file type bits. For them the
    // advertised size still matters. Special devices, on the other hand,
    // are streams; a size of zero does not imply EOF.
    if a.file_type().is_file() || a.permissions.unwrap_or(0) & 0o170000 == 0 {
        a.size
    } else {
        None
    }
}

/// Joins remote (always `/`-separated) paths.
pub fn join(dir: &str, name: &str) -> String {
    if name.starts_with('/') {
        name.to_string()
    } else if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// Parent of a remote path (`/` stays `/`).
pub fn parent(path: &str) -> String {
    let t = path.trim_end_matches('/');
    match t.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => t[..i].into(),
    }
}

// Preserve relative destinations: parent("name") means "/" in the browser,
// but an SFTP upload of "name" is relative to the remote working directory.
fn staging_name(remote: &str, nonce: u128) -> String {
    let dir = remote.rfind('/').map_or("", |i| &remote[..=i]);
    format!("{dir}.purrminal-upload-{nonce:032x}.part")
}

/// Transfer progress for one file, or a checkpoint while visiting a directory.
/// Directories report zero bytes and do not increment `files_done`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    /// Remote path of the current file or directory.
    pub path: String,
    pub transferred: u64,
    pub total: u64,
    /// Files completed so far in a recursive transfer (this one excluded).
    pub files_done: usize,
}

impl Progress {
    fn directory(path: &str, files_done: usize) -> Self {
        Self { path: path.into(), transferred: 0, total: 0, files_done }
    }

    fn report(&self, progress: &mut (dyn FnMut(&Progress) -> bool + Send)) -> Result<()> {
        if progress(self) { Ok(()) } else { Err(SftpError::Cancelled) }
    }

    // Reject the first oversized read *before* writing or announcing it.
    // EOF is successful only if all advertised bytes actually arrived.
    fn after_read(&self, n: usize, expected: Option<u64>) -> Result<u64> {
        let observed = self.transferred.checked_add(n as u64)
            .ok_or_else(|| SftpError::Other("transfer byte count overflow".into()))?;
        if let Some(expected) = expected {
            if observed > expected || (n == 0 && observed < expected) {
                return Err(SftpError::SourceSizeMismatch { expected, observed });
            }
        }
        Ok(observed)
    }
}

#[derive(Clone)]
pub struct Sftp {
    s: Arc<SftpSession>,
}

impl Sftp {
    /// Opens the `sftp` subsystem on the session's connection.
    pub async fn open(ssh: &SshControl) -> Result<Self> {
        let stream = ssh.open_subsystem_async("sftp").await?;
        let s = run(async move { SftpSession::new(stream).await }).await?;
        Ok(Self { s: Arc::new(s) })
    }

    /// The remote home / initial directory (`realpath(".")`).
    pub async fn home(&self) -> Result<String> {
        self.canonicalize(".").await
    }

    pub async fn canonicalize(&self, path: &str) -> Result<String> {
        let (s, p) = (self.s.clone(), path.to_string());
        Ok(run(async move { s.canonicalize(p).await }).await?)
    }

    /// Directory listing, directories first then by name (like Tabby).
    pub async fn list(&self, dir: &str) -> Result<Vec<Entry>> {
        let (s, d) = (self.s.clone(), dir.to_string());
        let rd = run(async move { s.read_dir(d).await }).await?;
        let mut v: Vec<Entry> = rd
            .map(|e| Entry::new(dir, e.file_name(), &e.metadata()))
            .filter(|e| e.name != "." && e.name != "..")
            .collect();
        v.sort_by(|a, b| (!a.is_dir(), &a.name).cmp(&(!b.is_dir(), &b.name)));
        Ok(v)
    }

    async fn attributes(&self, path: &str) -> Result<FileAttributes> {
        let (s, p) = (self.s.clone(), path.to_string());
        Ok(run(async move { s.metadata(p).await }).await?)
    }

    pub async fn stat(&self, path: &str) -> Result<Entry> {
        let a = self.attributes(path).await?;
        let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or(path).to_string();
        let mut e = Entry::new(&parent(path), name, &a);
        e.path = path.to_string();
        Ok(e)
    }

    pub async fn exists(&self, path: &str) -> Result<bool> {
        let (s, p) = (self.s.clone(), path.to_string());
        Ok(run(async move { s.try_exists(p).await }).await?)
    }

    /// Reads up to `max` bytes from the start of a file (for previews).
    pub async fn read_head(&self, path: &str, max: usize) -> Result<Vec<u8>> {
        let (s, r) = (self.s.clone(), path.to_string());
        let mut inp = run(async move { s.open(r).await }).await?;
        let mut out = Vec::with_capacity(max.min(CHUNK));
        let mut buf = vec![0u8; CHUNK.min(max.max(1))];
        while out.len() < max {
            let want = (max - out.len()).min(buf.len());
            let n = inp.read(&mut buf[..want]).await.map_err(|e| SftpError::Other(format!("{path}: {e}")))?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
        Ok(out)
    }

    pub async fn mkdir(&self, path: &str) -> Result<()> {
        let (s, p) = (self.s.clone(), path.to_string());
        Ok(run(async move { s.create_dir(p).await }).await?)
    }

    pub async fn rename(&self, from: &str, to: &str) -> Result<()> {
        let (s, f, t) = (self.s.clone(), from.to_string(), to.to_string());
        Ok(run(async move { s.rename(f, t).await }).await?)
    }

    pub async fn chmod(&self, path: &str, mode: u32) -> Result<()> {
        let (s, p) = (self.s.clone(), path.to_string());
        Ok(run(async move {
            let attrs = FileAttributes { permissions: Some(mode & 0o7777), ..FileAttributes::empty() };
            s.set_metadata(p, attrs).await
        })
        .await?)
    }

    /// Deletes a file, symlink or (recursively) a directory.
    pub async fn delete(&self, path: &str) -> Result<()> {
        let s = self.s.clone();
        let p = path.to_string();
        let lst = { let (s, p) = (s.clone(), p.clone()); run(async move { s.symlink_metadata(p).await }).await? };
        if kind(&lst) != EntryKind::Directory {
            return Ok(run(async move { s.remove_file(p).await }).await?);
        }
        for e in Box::pin(self.list(path)).await? {
            Box::pin(self.delete(&e.path)).await?;
        }
        Ok(run(async move { s.remove_dir(p).await }).await?)
    }

    /// Uploads a local file or directory (recursively) to `remote`.
    /// A directory merges into an existing directory, never a regular file.
    /// Each visited directory's child names must be representable as UTF-8
    /// before it is created or any of its children are uploaded. Files
    /// completed in earlier directories are not rolled back.
    /// Returns bytes sent. File modes are copied.
    pub async fn upload(
        &self,
        local: &Path,
        remote: &str,
        mut progress: impl FnMut(&Progress) -> bool + Send,
    ) -> Result<u64> {
        let mut done = 0;
        self.upload_inner(local, remote, &mut progress, &mut done).await
    }

    async fn upload_inner(
        &self,
        local: &Path,
        remote: &str,
        progress: &mut (dyn FnMut(&Progress) -> bool + Send),
        done: &mut usize,
    ) -> Result<u64> {
        let lerr = |source| SftpError::Local { path: local.to_path_buf(), source };
        let meta = tokio::fs::metadata(local).await.map_err(lerr)?;
        if meta.is_dir() {
            let visit = Progress::directory(remote, *done);
            visit.report(progress)?;
            let mut rd = tokio::fs::read_dir(local).await.map_err(lerr)?;
            let mut names = vec![];
            while let Some(e) = rd.next_entry().await.map_err(lerr)? {
                // The SFTP client takes strings. Lossy conversion could
                // publish distinct local names onto the very same target.
                names.push(e.file_name().into_string().map_err(|name| SftpError::Other(
                    format!("local file name {name:?} in {local:?} is not valid UTF-8; rename it before uploading")
                ))?);
                // Local enumeration is incremental; a wide directory need
                // not wait until sorting and recursion to observe Cancel.
                if names.len() % 256 == 0 {
                    visit.report(progress)?;
                }
            }
            names.sort();
            // Keep the type from the same STAT request used by exists().
            // With an empty source there are no child writes to detect a
            // conflicting file. As before, STAT follows a destination link.
            let destination = self.attributes(remote).await;
            visit.report(progress)?;
            match destination {
                Ok(attrs) if attrs.file_type().is_dir() => {}
                Ok(_) => return Err(SftpError::Other(format!("{remote}: expected a directory at the upload destination"))),
                Err(SftpError::Sftp(russh_sftp::client::error::Error::Status(st)))
                    if st.status_code == StatusCode::NoSuchFile => self.mkdir(remote).await?,
                Err(e) => return Err(e),
            }
            let mut total = 0;
            for n in names {
                let r = join(remote, &n);
                total += Box::pin(self.upload_inner(&local.join(&n), &r, progress, done)).await?;
            }
            return Ok(total);
        }
        let mut f = tokio::fs::File::open(local).await.map_err(lerr)?;
        let total = meta.len();
        let expected = meta.is_file().then_some(total);
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|e| SftpError::Other(format!("upload staging name: {e}")))?;
        let stage = staging_name(remote, u128::from_be_bytes(nonce));
        if stage == remote {
            return Err(SftpError::Other("upload staging name collides with the destination".into()));
        }
        let (s, r) = (self.s.clone(), stage.clone());
        let mut out = run(async move {
            let attrs = FileAttributes { permissions: Some(0o600), ..FileAttributes::empty() };
            s.open_with_flags_and_attributes(
                r, OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE, attrs,
            ).await
        })
        .await?;
        let mut p = Progress { path: remote.into(), transferred: 0, total, files_done: *done };
        let mut buf = vec![0u8; CHUNK];
        let res: Result<()> = async {
            p.report(progress)?;
            loop {
                let n = f.read(&mut buf).await.map_err(lerr)?;
                let transferred = p.after_read(n, expected)?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n]).await.map_err(|e| SftpError::Other(format!("{remote}: {e}")))?;
                p.transferred = transferred;
                p.report(progress)?;
            }
            out.flush().await.map_err(|e| SftpError::Other(format!("{remote}: {e}")))?;
            Ok(())
        }
        .await;
        // Even after a successful write/flush the server can reject CLOSE.
        let closed = out.close().await.map_err(|e| SftpError::Other(format!("{remote}: {e}")));
        let result = match res.and(closed) {
            Err(e) => Err(e),
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = self.chmod(&stage, meta.permissions().mode()).await;
                }
                self.publish_upload(&stage, remote, || p.report(progress)).await
            }
        };
        if let Err(e) = result {
            // Never recursively delete a user destination, even if publication failed.
            let (s, path) = (self.s.clone(), stage);
            let _ = run(async move { s.remove_file(path).await }).await;
            return Err(e);
        }
        *done += 1;
        Ok(p.transferred)
    }

    // Standard SFTP v3 RENAME does not replace an existing file. Use the
    // negotiated atomic replacement extension when available. Never emulate
    // replacement by deleting the old destination before the rename.
    async fn publish_upload(
        &self,
        stage: &str,
        remote: &str,
        before_rename: impl FnOnce() -> Result<()> + Send,
    ) -> Result<()> {
        let (s, from, to) = (self.s.clone(), stage.to_owned(), remote.to_owned());
        let existing = {
            let (s, to) = (s.clone(), to.clone());
            run(async move { s.symlink_metadata(to).await }).await
        };
        match existing {
            Ok(a) if kind(&a) != EntryKind::File => {
                return Err(SftpError::Other(format!("{remote}: will not replace a non-regular file")));
            }
            Err(russh_sftp::client::error::Error::Status(st)) if st.status_code == StatusCode::NoSuchFile => {}
            Err(e) => return Err(e.into()),
            Ok(_) => {}
        }
        // CLOSE, mode copying and the destination lookup can all take time.
        // Leave the stage owned by the caller on cancellation, as on errors.
        before_rename()?;
        run(async move {
            if !s.posix_rename(from.clone(), to.clone()).await? {
                s.rename(from, to).await?;
            }
            Ok(())
        }).await.map_err(|e| SftpError::Other(format!("{remote}: could not publish completed upload: {e}")))
    }

    /// Downloads a remote file or directory (recursively) to `local`.
    /// Files are written to a temporary name and renamed when complete.
    pub async fn download(
        &self,
        remote: &str,
        local: &Path,
        mut progress: impl FnMut(&Progress) -> bool + Send,
    ) -> Result<u64> {
        let mut done = 0;
        self.download_inner(remote, local, &mut progress, &mut done).await
    }

    async fn download_inner(
        &self,
        remote: &str,
        local: &Path,
        progress: &mut (dyn FnMut(&Progress) -> bool + Send),
        done: &mut usize,
    ) -> Result<u64> {
        let lerr = |source| SftpError::Local { path: local.to_path_buf(), source };
        // Keep the optional size from the existing STAT round trip: the
        // browser's display-oriented Entry maps an absent size to zero.
        let attrs = self.attributes(remote).await?;
        if attrs.file_type().is_dir() {
            let visit = Progress::directory(remote, *done);
            visit.report(progress)?;
            // The remote listing is one awaited operation; poll again before
            // creating anything even if it returned no children.
            let entries = self.list(remote).await?;
            visit.report(progress)?;
            tokio::fs::create_dir_all(local).await.map_err(lerr)?;
            let mut total = 0;
            for e in entries {
                total += Box::pin(self.download_inner(&e.path, &local.join(&e.name), progress, done)).await?;
            }
            return Ok(total);
        }
        let (s, r) = (self.s.clone(), remote.to_string());
        let mut inp = run(async move { s.open(r).await }).await?;
        // Reuse neither another transfer's working file nor a user's .name.part.
        // TempPath owns just our unique file and removes it on every error path.
        let dir = local.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let (file, tmp) = tempfile::NamedTempFile::new_in(dir).map_err(lerr)?.into_parts();
        let mut out = tokio::fs::File::from_std(file);
        let expected = expected_download_size(&attrs);
        let mut p = Progress { path: remote.into(), transferred: 0, total: attrs.size.unwrap_or(0), files_done: *done };
        let mut buf = vec![0u8; CHUNK];
        let res: Result<()> = async {
            p.report(progress)?;
            loop {
                let n = inp.read(&mut buf).await.map_err(|e| SftpError::Other(format!("{remote}: {e}")))?;
                let transferred = p.after_read(n, expected)?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n]).await.map_err(lerr)?;
                p.transferred = transferred;
                p.report(progress)?;
            }
            out.flush().await.map_err(lerr)?;
            Ok(())
        }
        .await;
        drop(out);
        res?;
        #[cfg(unix)]
        if let Some(mode) = attrs.permissions.filter(|m| *m != 0) {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode & 0o7777));
        }
        // Flush (even for an empty file) can outlast the last byte callback.
        // At this point a cancellation drops only our unique staging file.
        p.report(progress)?;
        tmp.persist(local).map_err(|e| lerr(e.error))?;
        *done += 1;
        Ok(p.transferred)
    }
}

/// Runs an SFTP future on the purrminal-ssh runtime, where the session's
/// background tasks live.
async fn run<T: Send + 'static>(
    fut: impl std::future::Future<Output = std::result::Result<T, russh_sftp::client::error::Error>> + Send + 'static,
) -> std::result::Result<T, russh_sftp::client::error::Error> {
    match tokio::runtime::Handle::try_current() {
        Ok(h) if h.id() == purrminal_ssh::runtime().handle().id() => fut.await,
        _ => purrminal_ssh::runtime().spawn(fut).await.expect("sftp task panicked"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_size_is_optional_and_zero_is_a_known_size() {
        let attrs = |size, permissions| FileAttributes { size, permissions, ..FileAttributes::empty() };
        for permissions in [None, Some(0o644), Some(0o100644)] {
            assert_eq!(expected_download_size(&attrs(None, permissions)), None);
            assert_eq!(expected_download_size(&attrs(Some(0), permissions)), Some(0));
            assert_eq!(expected_download_size(&attrs(Some(19), permissions)), Some(19));
        }
        assert_eq!(expected_download_size(&attrs(Some(0), Some(0o020600))), None);
        let mut progress = Progress { path: "fixture".into(), transferred: 0, total: 0, files_done: 0 };
        assert_eq!(progress.after_read(3, None).unwrap(), 3);
        progress.transferred = 3;
        assert_eq!(progress.after_read(0, None).unwrap(), 3);
        assert_eq!(progress.after_read(0, Some(3)).unwrap(), 3);
    }

    #[test]
    fn upload_staging_preserves_the_destination_directory() {
        for (dest, prefix) in [("a.txt", ""), ("./a", "./"), ("文件/a", "文件/"), ("/a", "/"), ("/dir/a", "/dir/")] {
            let stage = staging_name(dest, 42);
            assert_eq!(stage, format!("{prefix}.purrminal-upload-{:032x}.part", 42u128));
            assert_ne!(stage, dest);
        }
    }

    #[test]
    fn paths() {
        assert_eq!(join("/a", "b"), "/a/b");
        assert_eq!(join("/", "b"), "/b");
        assert_eq!(join("/a", "/abs"), "/abs");
        assert_eq!(parent("/a/b/"), "/a");
        assert_eq!(parent("/a"), "/");
        assert_eq!(parent("/"), "/");
    }
}
