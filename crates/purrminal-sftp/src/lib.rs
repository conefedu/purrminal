//! SFTP for purrminal, opened on an existing SSH connection like Tabby's
//! SFTP panel (a second channel with the `sftp` subsystem on the same
//! [`SshControl`]).
//!
//! Async API; from synchronous code wrap calls in [`purrminal_ssh::block_on`]
//! (`Sftp` is cheap to clone, so move a clone into the future).
//! Transfers report [`Progress`] through a callback that can cancel them by
//! returning `false`; a cancelled or failed download leaves no partial file,
//! a cancelled upload removes the partial remote file.

use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, FileType, OpenFlags};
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

/// Transfer progress for one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    /// Remote path of the file being transferred.
    pub path: String,
    pub transferred: u64,
    pub total: u64,
    /// Files completed so far in a recursive transfer (this one excluded).
    pub files_done: usize,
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

    pub async fn stat(&self, path: &str) -> Result<Entry> {
        let (s, p) = (self.s.clone(), path.to_string());
        let a = run(async move { s.metadata(p).await }).await?;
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
            if !self.exists(remote).await? {
                self.mkdir(remote).await?;
            }
            let mut total = 0;
            let mut rd = tokio::fs::read_dir(local).await.map_err(lerr)?;
            let mut names = vec![];
            while let Some(e) = rd.next_entry().await.map_err(lerr)? {
                names.push(e.file_name());
            }
            names.sort();
            for n in names {
                let r = join(remote, &n.to_string_lossy());
                total += Box::pin(self.upload_inner(&local.join(&n), &r, progress, done)).await?;
            }
            return Ok(total);
        }
        let mut f = tokio::fs::File::open(local).await.map_err(lerr)?;
        let total = meta.len();
        let (s, r) = (self.s.clone(), remote.to_string());
        let mut out = run(async move {
            s.open_with_flags(r, OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE).await
        })
        .await?;
        let mut p = Progress { path: remote.into(), transferred: 0, total, files_done: *done };
        let mut buf = vec![0u8; CHUNK];
        let res: Result<()> = async {
            if !progress(&p) {
                return Err(SftpError::Cancelled);
            }
            loop {
                let n = f.read(&mut buf).await.map_err(lerr)?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n]).await.map_err(|e| SftpError::Other(format!("{remote}: {e}")))?;
                p.transferred += n as u64;
                if !progress(&p) {
                    return Err(SftpError::Cancelled);
                }
            }
            out.flush().await.map_err(|e| SftpError::Other(format!("{remote}: {e}")))?;
            Ok(())
        }
        .await;
        let _ = out.shutdown().await;
        drop(out);
        if let Err(e) = res {
            let _ = self.delete(remote).await;
            return Err(e);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = self.chmod(remote, meta.permissions().mode()).await;
        }
        *done += 1;
        Ok(p.transferred)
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
        let st = self.stat(remote).await?;
        if st.is_dir() {
            tokio::fs::create_dir_all(local).await.map_err(lerr)?;
            let mut total = 0;
            for e in self.list(remote).await? {
                total += Box::pin(self.download_inner(&e.path, &local.join(&e.name), progress, done)).await?;
            }
            return Ok(total);
        }
        let (s, r) = (self.s.clone(), remote.to_string());
        let mut inp = run(async move { s.open(r).await }).await?;
        let tmp = local.with_file_name(format!(
            ".{}.part",
            local.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        ));
        let mut out = tokio::fs::File::create(&tmp).await.map_err(lerr)?;
        let mut p = Progress { path: remote.into(), transferred: 0, total: st.size, files_done: *done };
        let mut buf = vec![0u8; CHUNK];
        let res: Result<()> = async {
            if !progress(&p) {
                return Err(SftpError::Cancelled);
            }
            loop {
                let n = inp.read(&mut buf).await.map_err(|e| SftpError::Other(format!("{remote}: {e}")))?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n]).await.map_err(lerr)?;
                p.transferred += n as u64;
                if !progress(&p) {
                    return Err(SftpError::Cancelled);
                }
            }
            out.flush().await.map_err(lerr)?;
            Ok(())
        }
        .await;
        drop(out);
        if let Err(e) = res {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(e);
        }
        tokio::fs::rename(&tmp, local).await.map_err(lerr)?;
        #[cfg(unix)]
        if st.mode != 0 {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(local, std::fs::Permissions::from_mode(st.mode & 0o7777));
        }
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
    fn paths() {
        assert_eq!(join("/a", "b"), "/a/b");
        assert_eq!(join("/", "b"), "/b");
        assert_eq!(join("/a", "/abs"), "/abs");
        assert_eq!(parent("/a/b/"), "/a");
        assert_eq!(parent("/a"), "/");
        assert_eq!(parent("/"), "/");
    }
}
