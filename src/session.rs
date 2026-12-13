//! A terminal session: a local child process in a PTY (`portable-pty`) or a native SSH
//! channel (`purrminal-ssh`), feeding an `alacritty_terminal::Term`. Output is parsed on a
//! reader thread; the UI is notified through a channel.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::ops::Deref;
use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::{ClipboardType, Config as TermConfig, Term};
use alacritty_terminal::vte::ansi::{CursorShape, Processor};
use anyhow::Context as _;
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};

use purrminal_config::{Config, Profile, ProfileKind};
use purrminal_session::{SessionControl, SessionParts};
use crate::terminal_stamp::{ContentStamp, GridId};

/// A fully resolved local command line to run in a PTY.
#[derive(Debug, Clone, PartialEq)]
pub struct LaunchSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub env: BTreeMap<String, String>,
}

/// App-only unlock input. Never forward it to a local terminal command.
pub(crate) const APP_VAULT_PASSPHRASE_ENV: &str = "PURRMINAL_VAULT_PASSPHRASE";

/// Shared, optionally unlocked password vault (`purrminal-vault`).
pub type SharedVault = Arc<Mutex<Option<purrminal_vault::UnlockedVault>>>;

/// Opens a remote transport (SSH / serial / telnet). Runs on a background thread.
pub type Connector = Box<dyn FnOnce() -> Result<SessionParts, String> + Send>;

/// Sole owner of a connected transport that has not been installed in a pane.
pub(crate) struct PendingParts(Option<SessionParts>);

impl PendingParts {
    pub(crate) fn new(parts: SessionParts) -> Self {
        Self(Some(parts))
    }

    fn control(&self) -> &Arc<dyn SessionControl> {
        &self.0.as_ref().expect("unclaimed transport").control
    }

    /// The pane's resizer must already own shutdown under its publication lock.
    fn claim(mut self) -> SessionParts {
        self.0.take().expect("unclaimed transport")
    }
}

impl Drop for PendingParts {
    fn drop(&mut self) {
        if let Some(parts) = &self.0 {
            parts.control.close();
        }
    }
}

/// What a tab connects to.
pub enum Target {
    Local(LaunchSpec),
    Remote { description: String, connect: Connector, pending_input_limit: Option<usize> },
}

impl Target {
    pub fn for_profile(profile: &Profile, config: &Config, vault: &SharedVault) -> anyhow::Result<Target> {
        let saved = config.resolve_profile(&profile.id)?.is_some();
        match &profile.kind {
            ProfileKind::Local(o) => Ok(Target::Local(LaunchSpec {
                program: if o.command.trim().is_empty() { crate::local_shell::default_shell() } else { o.command.clone() },
                args: o.args.clone(),
                cwd: o.cwd.clone(),
                env: o.env.clone(),
            })),
            ProfileKind::Ssh(o) => {
                if saved {
                    config.jump_chain(&profile.id).map_err(anyhow::Error::msg)?;
                }
                let who = if o.user.is_empty() { o.host.clone() } else { format!("{}@{}", o.user, o.host) };
                let description = format!("{who}:{}", o.port);
                let (config, id, vault) = (config.clone(), profile.id.clone(), vault.clone());
                let options = o.clone();
                Ok(Target::Remote {
                    pending_input_limit: None,
                    description,
                    connect: Box::new(move || {
                        let password = |p: &Profile| -> Option<String> {
                            let ProfileKind::Ssh(o) = &p.kind else { return None };
                            let guard = vault.lock().unwrap();
                            let v = guard.as_ref()?;
                            purrminal_vault::SecretStore::ssh_password(v, &o.user, &o.host, o.port).ok().flatten()
                        };
                        // Profiles from the config resolve jump hosts; ad-hoc ones connect directly.
                        let mut cfg = if saved {
                            purrminal_ssh::SshConfig::from_config(&config, &id, password).map_err(|e| e.to_string())?
                        } else {
                            purrminal_ssh::SshConfig::from_profile(&options, &config.ssh, None).map_err(|e| e.to_string())?
                        };
                        cfg.exclude_proxy_env(APP_VAULT_PASSPHRASE_ENV);
                        let sess = purrminal_ssh::connect_blocking(cfg).map_err(|e| e.to_string())?;
                        for err in &sess.forward_errors {
                            log::warn!("port forward failed: {err}");
                        }
                        Ok(sess.into_session_parts())
                    }),
                })
            }
            ProfileKind::Serial(o) => {
                let o = o.clone();
                Ok(Target::Remote {
                    description: format!("serial {}", o.port),
                    pending_input_limit: Some(purrminal_serial::SERIAL_INPUT_BYTES),
                    connect: Box::new(move || {
                        let cfg = purrminal_serial::SerialConfig::from_profile(&o).map_err(|e| e.to_string())?;
                        Ok(purrminal_serial::SerialSession::open(cfg).map_err(|e| e.to_string())?.into_parts())
                    }),
                })
            }
            ProfileKind::Telnet(o) => {
                let o = o.clone();
                Ok(Target::Remote {
                    description: format!("telnet {}:{}", o.host, o.port),
                    pending_input_limit: None,
                    connect: Box::new(move || {
                        let cfg = purrminal_telnet::TelnetConfig::from_profile(&o);
                        Ok(purrminal_telnet::TelnetSession::connect(cfg).map_err(|e| e.to_string())?.into_parts())
                    }),
                })
            }
        }
    }
}

enum Resizer {
    // The worker can publish a controller only while the pane is connecting.
    Connecting,
    Pty(Box<dyn MasterPty + Send>),
    Remote(Arc<dyn SessionControl>),
}

enum Owner {
    #[cfg(not(target_os = "linux"))]
    Child(Box<dyn portable_pty::Child + Send + Sync>),
    #[cfg(target_os = "linux")]
    LinuxChild(LinuxOwner),
    Remote,
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridSize {
    pub cols: usize,
    pub rows: usize,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// Result of the connector startup, not of later remote I/O.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteStart {
    Connected,
    Failed,
}

#[derive(Debug, Clone)]
pub enum SessionEvent {
    /// New output was parsed; repaint.
    Wakeup,
    /// Presentation-only change (e.g. peer ECHO); no terminal cells changed.
    ReadlineDraftChanged,
    Title(String),
    ResetTitle,
    /// Bytes the terminal wants to send back to the application (e.g. DA responses).
    PtyWrite(String),
    /// A write explicitly addressed to the system clipboard.
    ClipboardStore(String),
    Bell(std::time::Instant),
    /// An input transport failed after admission; delivery may be partial.
    InputFailed,
    RemoteStart(RemoteStart),
    Exited,
}

#[derive(Clone)]
pub struct Listener {
    tx: flume::Sender<SessionEvent>,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let ev = match event {
            Event::Title(t) => SessionEvent::Title(t),
            Event::ResetTitle => SessionEvent::ResetTitle,
            Event::PtyWrite(s) => SessionEvent::PtyWrite(s),
            // A request for the primary selection is not a system clipboard write.
            Event::ClipboardStore(ClipboardType::Clipboard, s) => SessionEvent::ClipboardStore(s),
            Event::Bell => SessionEvent::Bell(std::time::Instant::now()),
            _ => return,
        };
        let _ = self.tx.send(ev);
    }
}

/// A pane's cell content, geometry and matching stamp share one lock.
pub struct VersionedTerm {
    term: Term<Listener>,
    options: TermConfig,
    grid_id: GridId,
    content_revision: u64,
}

impl Deref for VersionedTerm {
    type Target = Term<Listener>;

    fn deref(&self) -> &Self::Target { &self.term }
}

/// Selection and copy must agree even after moving between equivalent settings.
pub(crate) fn same_word_separators(a: &str, b: &str) -> bool {
    a == b || (a.chars().all(|c| b.contains(c)) && b.chars().all(|c| a.contains(c)))
}

impl VersionedTerm {
    /// Read while holding the same lock as the cells. This is a per-grid
    /// in-memory stamp, not a terminal ID.
    pub(crate) fn content_revision(&self) -> u64 { self.content_revision }

    /// Find caches may outlive a grid when a pane is respawned in place.
    pub(crate) fn find_stamp(&self) -> ContentStamp { self.grid_id.at(self.content_revision) }

    /// Selection and viewport changes only. No mutable deref: new grid
    /// mutators must opt into mutation under the stamped lock below.
    pub(crate) fn view_mut(&mut self) -> &mut Term<Listener> { &mut self.term }

    /// Returns true when the caller must stop a pending semantic drag.
    pub(crate) fn set_view_preferences(&mut self, shape: Option<CursorShape>, separators: &str) -> bool {
        let changed = !same_word_separators(&self.options.semantic_escape_chars, separators);
        let clear = changed && self.term.selection.as_ref()
            .is_some_and(|s| s.ty == alacritty_terminal::selection::SelectionType::Semantic);
        if clear {
            // Semantic ranges expand on every read; never silently widen a pending copy.
            self.term.selection = None;
        }
        if changed {
            separators.clone_into(&mut self.options.semantic_escape_chars);
        }
        // Compare against the preference, not the application's effective cursor.
        let shape = shape.unwrap_or(self.options.default_cursor_style.shape);
        if changed || self.options.default_cursor_style.shape != shape {
            self.options.default_cursor_style.shape = shape;
            // Reapply this pane's original history cap and other launch options.
            self.term.set_options(self.options.clone());
        }
        clear
    }

    fn apply_output(&mut self, parser: &mut Processor, bytes: &[u8]) {
        // Even a chunk that only changes parser state conservatively advances
        // the stamp. Wakeup dispatch is deliberately outside this lock.
        parser.advance(&mut self.term, bytes);
        self.content_revision = self.content_revision.wrapping_add(1);
    }

    /// Drop scrollback; advances the stamp like any other content change.
    pub(crate) fn clear_history(&mut self) {
        self.term.grid_mut().clear_history();
        self.content_revision = self.content_revision.wrapping_add(1);
    }

    fn resize_grid(&mut self, size: GridSize) {
        self.term.resize(size);
        self.content_revision = self.content_revision.wrapping_add(1);
    }
}

pub type SharedTerm = Arc<Mutex<VersionedTerm>>;

// Keep the write contract in the same slot as its matching handle. Separate
// lookups during connection publication could otherwise flush a queued writer
// on the UI thread. Before publication, a known limit bounds paste encoding.
#[derive(Default)]
struct WriterSlot {
    writer: Option<Box<dyn Write + Send>>,
    input_limit: Option<usize>,
}

impl WriterSlot {
    fn submit(&mut self, bytes: &[u8]) -> InputAdmission {
        let Some(writer) = self.writer.as_mut() else { return InputAdmission::Closed; };
        if self.input_limit.is_some() {
            // In packet mode write accepts the whole packet or refuses it.
            // Explicit flush is a delivery barrier and must not run on the UI.
            return match writer.write(bytes) {
                Ok(n) if n == bytes.len() => InputAdmission::Accepted,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => InputAdmission::Full,
                Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => InputAdmission::TooLarge,
                _ => InputAdmission::Closed,
            };
        }
        match writer.write_all(bytes).and_then(|_| writer.flush()) {
            Ok(()) => InputAdmission::Accepted,
            Err(e) => {
                log::warn!("pty write failed: {e}");
                InputAdmission::Closed
            }
        }
    }
}

pub struct Session {
    pub term: SharedTerm,
    pub events: flume::Receiver<SessionEvent>,
    writer: Arc<Mutex<WriterSlot>>,
    resizer: Arc<Mutex<Option<Resizer>>>,
    owner: Owner,
    size: Arc<Mutex<GridSize>>,
    /// Local child process id, for session restore (working directory).
    child_pid: Option<u32>,
    /// Pins the original task for explicit template capture even if its
    /// leader exits and a descendant keeps the slave open past PID reuse.
    #[cfg(target_os = "linux")]
    child_proc: Option<std::fs::File>,
}

#[cfg(target_os = "linux")]
fn pin_child_proc(pid: u32) -> Option<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true)
        .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC)
        .open(format!("/proc/{pid}")).ok()
}

#[cfg(target_os = "linux")]
fn child_cwd_handle(proc_dir: &std::fs::File) -> Option<(std::fs::File, std::path::PathBuf)> {
    use std::os::fd::{AsRawFd, FromRawFd};
    // Resolve cwd exactly once through the original task's proc inode.
    // After exit, procfs fails rather than following a recycled numeric PID.
    let fd = unsafe {
        libc::openat(proc_dir.as_raw_fd(), c"cwd".as_ptr(), libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC)
    };
    if fd < 0 { return None; }
    let cwd = unsafe { std::fs::File::from_raw_fd(fd) };
    let path = std::fs::read_link(format!("/proc/self/fd/{fd}")).ok()?;
    path.is_absolute().then_some((cwd, path))
}

#[cfg(target_os = "linux")]
fn pinned_child_cwd(proc_dir: &std::fs::File) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let (cwd, path) = child_cwd_handle(proc_dir)?;
    let path = path.into_os_string().into_string().ok()?;
    if path.ends_with(" (deleted)") {
        // procfs uses this display suffix for an unlinked directory. Keep a
        // real literal name ending in that text only if it is our directory.
        let own = cwd.metadata().ok()?;
        let named = std::fs::metadata(&path).ok()?;
        if (own.dev(), own.ino()) != (named.dev(), named.ino()) { return None; }
    }
    Some(path)
}

#[cfg(target_os = "linux")]
pub(crate) use crate::pty_admission::InputAdmission;

#[cfg(not(target_os = "linux"))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum InputAdmission { Accepted, Full, TooLarge, Closed }

#[cfg(target_os = "linux")]
const LOCAL_INPUT_BYTES: usize = 1024 * 1024;
#[cfg(target_os = "linux")]
const LOCAL_INPUT_ITEMS: usize = 2048;

/// Own cancellation in the UI without owning child or writer cleanup.
#[cfg(target_os = "linux")]
struct LinuxOwner {
    input: crate::pty_admission::Input,
    stop: Option<std::sync::mpsc::Sender<()>>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(target_os = "linux")]
impl LinuxOwner {
    fn cancel(&mut self) {
        self.cancelled.store(true, std::sync::atomic::Ordering::Release);
        self.input.close();
        // Child cleanup is independent of I/O and of a retained slave handle.
        if let Some(stop) = self.stop.take() { let _ = stop.send(()); }
    }
}

#[cfg(target_os = "linux")]
impl Drop for LinuxOwner {
    fn drop(&mut self) { self.cancel(); }
}

#[cfg(target_os = "linux")]
type Reapers = (
    Mutex<BTreeMap<u64, std::sync::mpsc::Sender<()>>>,
    std::sync::Condvar,
);

#[cfg(target_os = "linux")]
fn reapers() -> &'static Reapers {
    static REAPERS: std::sync::OnceLock<Reapers> = std::sync::OnceLock::new();
    REAPERS.get_or_init(|| (Mutex::default(), std::sync::Condvar::new()))
}

#[cfg(target_os = "linux")]
struct ReaperRegistration(u64);

#[cfg(target_os = "linux")]
impl ReaperRegistration {
    fn new(stop: &std::sync::mpsc::Sender<()>) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        reapers().0.lock().unwrap().insert(id, stop.clone());
        Self(id)
    }
}

#[cfg(target_os = "linux")]
impl Drop for ReaperRegistration {
    fn drop(&mut self) {
        let (children, settled) = reapers();
        children.lock().unwrap().remove(&self.0);
        settled.notify_all();
    }
}

/// After the desktop event loop has finished, keep the process alive briefly
/// for its already-running child owners. Never wait from a pane close callback.
#[cfg(target_os = "linux")]
pub(crate) fn finish_local_children() {
    let (children, settled) = reapers();
    let guard = children.lock().unwrap();
    for stop in guard.values() { let _ = stop.send(()); }
    let (remaining, _) = settled.wait_timeout_while(guard, std::time::Duration::from_secs(1),
        |children| !children.is_empty()).unwrap();
    if !remaining.is_empty() {
        log::warn!("{} local PTY child cleanup task(s) still pending at exit", remaining.len());
    }
}

#[cfg(target_os = "linux")]
fn reap_local_child(
    mut child: Box<dyn portable_pty::Child + Send + Sync>,
    stop: std::sync::mpsc::Receiver<()>,
) {
    // Reap a naturally exited leader even while another process keeps the
    // slave open. That does not mean the I/O driver has reached EOF.
    loop {
        if matches!(child.try_wait(), Ok(Some(_))) { return; }
        if !matches!(stop.recv_timeout(std::time::Duration::from_millis(100)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout))
        {
            break;
        }
    }
    if matches!(child.try_wait(), Ok(Some(_))) { return; }
    match child.kill() {
        Ok(()) => {
            if let Err(e) = child.wait() { log::warn!("local PTY child reap failed: {e}"); }
        }
        Err(e) => {
            if !matches!(child.try_wait(), Ok(Some(_))) {
                log::warn!("local PTY child termination failed: {e}");
            }
        }
    }
}

fn new_term(size: GridSize, options: TermConfig) -> (SharedTerm, flume::Sender<SessionEvent>, flume::Receiver<SessionEvent>) {
    let (tx, rx) = flume::unbounded();
    let term = Arc::new(Mutex::new(VersionedTerm {
        term: Term::new(options.clone(), &size, Listener { tx: tx.clone() }),
        options,
        grid_id: GridId::fresh(),
        content_revision: 0,
    }));
    (term, tx, rx)
}

/// Apply every backend's output under one stamped grid lock.
fn parse_and_wake(term: &SharedTerm, parser: &mut Processor, bytes: &[u8], tx: &flume::Sender<SessionEvent>) {
    term.lock().unwrap().apply_output(parser, bytes);
    let _ = tx.send(SessionEvent::Wakeup);
}

/// Parse everything `reader` produces into `term` until EOF.
fn pump(mut reader: Box<dyn Read + Send>, term: &SharedTerm, parser: &mut Processor, tx: &flume::Sender<SessionEvent>) {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                parse_and_wake(term, parser, &buf[..n], tx);
            }
        }
    }
}

/// Write a local status line (not from the remote side) into the terminal.
fn feed(term: &SharedTerm, parser: &mut Processor, tx: &flume::Sender<SessionEvent>, text: &str) {
    parse_and_wake(term, parser, text.as_bytes(), tx);
}

fn local_command(spec: &LaunchSpec) -> CommandBuilder {
    let mut cmd = CommandBuilder::new(&spec.program);
    cmd.args(&spec.args);
    let cwd = spec
        .cwd
        .clone()
        .map(|c| shellexpand_home(&c))
        .or_else(|| dirs::home_dir().map(|h| h.to_string_lossy().into_owned()));
    if let Some(cwd) = cwd {
        cmd.cwd(cwd);
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("TERM_PROGRAM", "purrminal");
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    // Scrub last so a local profile cannot reintroduce this app-only setting.
    cmd.env_remove(APP_VAULT_PASSPHRASE_ENV);
    cmd
}

/// Directory pinned for an explicitly opened local layout. Ordinary startup
/// keeps portable-pty's historical home fallback; templates must never use it.
#[cfg(target_os = "linux")]
pub(crate) struct StrictCwd {
    dir: std::fs::File,
    path: std::ffi::CString,
    identity: (u64, u64),
}

#[cfg(target_os = "linux")]
impl StrictCwd {
    pub(crate) fn open(path: &std::path::Path) -> anyhow::Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        anyhow::ensure!(path.is_absolute(), "layout directory is not absolute");
        let dir = std::fs::OpenOptions::new().read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC)
            .open(path).context("open layout directory")?;
        Self::from_handle(dir, path)
    }

    fn from_handle(mut dir: std::fs::File, path: &std::path::Path) -> anyhow::Result<Self> {
        use std::os::fd::{AsRawFd, FromRawFd};
        use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
        if dir.as_raw_fd() < 3 {
            // std::process installs the slave on 0, 1 and 2 before pre_exec.
            let fd = unsafe { libc::fcntl(dir.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
            if fd < 0 { return Err(std::io::Error::last_os_error().into()); }
            dir = unsafe { std::fs::File::from_raw_fd(fd) };
        }
        let stat = dir.metadata()?;
        let cwd = Self {
            dir, path: std::ffi::CString::new(path.as_os_str().as_bytes())?,
            identity: (stat.dev(), stat.ino()),
        };
        if unsafe { libc::faccessat(cwd.dir.as_raw_fd(), c".".as_ptr(), libc::X_OK, 0) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Self::check_literal(&cwd.path, cwd.identity)?;
        Ok(cwd)
    }

    // May run in the post-fork child; no allocation or locks.
    fn check_literal(path: &std::ffi::CStr, identity: (u64, u64)) -> std::io::Result<()> {
        let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
        if unsafe { libc::stat(path.as_ptr(), st.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let st = unsafe { st.assume_init() };
        if (st.st_dev as u64, st.st_ino as u64) != identity {
            return Err(std::io::Error::from_raw_os_error(libc::ESTALE));
        }
        Ok(())
    }

    /// Check one candidate by metadata and access, without opening the program
    /// or searching PATH. Relative candidates are resolved against this directory.
    pub(crate) fn executable_file(&self, p: &std::path::Path) -> bool {
        use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};
        let Ok(path) = std::ffi::CString::new(p.as_os_str().as_bytes()) else { return false; };
        let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
        let fd = self.dir.as_raw_fd();
        unsafe {
            libc::fstatat(fd, path.as_ptr(), st.as_mut_ptr(), 0) == 0
                && (st.assume_init().st_mode & libc::S_IFMT) == libc::S_IFREG
                && libc::faccessat(fd, path.as_ptr(), libc::X_OK, 0) == 0
        }
    }

    /// Mirror portable-pty's absolute, ./relative and PATH search rules. Use
    /// the directory handle for relative checks, not the application's cwd.
    /// Return a path with a slash so exec never performs a second PATH search.
    fn executable(&self, spec: &LaunchSpec, builder: &CommandBuilder) -> anyhow::Result<std::path::PathBuf> {
        use std::path::{Component, Path};

        anyhow::ensure!(!spec.program.is_empty() && !spec.program.contains('\0')
            && spec.args.iter().all(|s| !s.contains('\0'))
            && spec.env.iter().all(|(k, v)| !k.is_empty() && !k.contains(['=', '\0']) && !v.contains('\0')),
            "invalid local launch options");
        let exe = Path::new(&spec.program);
        if exe.is_absolute() || matches!(exe.components().next(), Some(Component::CurDir | Component::ParentDir)) {
            anyhow::ensure!(self.executable_file(exe), "layout executable is unavailable");
            return Ok(exe.to_owned());
        }
        if let Some(path) = builder.get_env("PATH") {
            for entry in std::env::split_paths(path) {
                let candidate = entry.join(exe);
                if self.executable_file(&candidate) {
                    return Ok(if candidate.is_absolute() { candidate } else { Path::new(".").join(candidate) });
                }
            }
        }
        anyhow::bail!("layout executable is unavailable")
    }

    /// Preflight every leaf before staging the first session.
    pub(crate) fn check_command(&self, spec: &LaunchSpec) -> anyhow::Result<()> {
        Self::check_literal(&self.path, self.identity)?;
        self.executable(spec, &local_command(spec)).map(drop)
    }

    fn spawn(&self, spec: &LaunchSpec, master: &dyn MasterPty)
        -> anyhow::Result<Box<dyn portable_pty::Child + Send + Sync>>
    {
        use std::io;
        use std::os::{fd::{AsRawFd, FromRawFd}, unix::process::CommandExt};

        let builder = local_command(spec);
        let mut cmd = std::process::Command::new(self.executable(spec, &builder)?);
        cmd.arg0(&spec.program).args(&spec.args);
        // Keep ambient OS-string environment entries (including non-UTF-8
        // ones), the same configured terminal overrides and the vault scrub.
        if let Some(shell) = builder.get_env("SHELL") { cmd.env("SHELL", shell); }
        cmd.envs(builder.iter_extra_env_as_str()).env_remove(APP_VAULT_PASSPHRASE_ENV);

        let master = master.as_raw_fd().context("layout PTY has no master fd")?;
        // Open this master's actual slave, not a tty pathname that could
        // point elsewhere in a different mount namespace.
        let fd = unsafe { libc::ioctl(master, libc::TIOCGPTPEER as _, libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) };
        if fd < 0 { return Err(io::Error::last_os_error().into()); }
        let slave = unsafe { std::fs::File::from_raw_fd(fd) };
        cmd.stdin(slave.try_clone()?).stdout(slave.try_clone()?).stderr(slave);
        let (cwd_fd, literal, identity) = (self.dir.as_raw_fd(), self.path.clone(), self.identity);
        // The handle remains alive across synchronous spawn. Only libc calls,
        // fixed-size locals and errno errors are used after fork.
        unsafe {
            cmd.pre_exec(move || {
                if libc::fchdir(cwd_fd) != 0 { return Err(io::Error::last_os_error()); }
                Self::check_literal(&literal, identity)?;
                for signo in [libc::SIGCHLD, libc::SIGHUP, libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGALRM] {
                    if libc::signal(signo, libc::SIG_DFL) == libc::SIG_ERR { return Err(io::Error::last_os_error()); }
                }
                let mut mask = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
                if libc::sigemptyset(mask.as_mut_ptr()) != 0
                    || libc::sigprocmask(libc::SIG_SETMASK, mask.as_ptr(), std::ptr::null_mut()) != 0
                    || libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                // Keep Rust's private exec-error pipe open until exec
                // succeeds: a failing exec must not look like a live PTY.
                if libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, libc::CLOSE_RANGE_CLOEXEC) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(Box::new(cmd.spawn()?))
    }
}

impl Session {
    /// Use the original child task and its actual open directory, never a
    /// title/OSC URI, profile fallback, or later occupant of a numeric PID.
    #[cfg(target_os = "linux")]
    pub(crate) fn duplicate_cwd(&self) -> Option<StrictCwd> {
        let (dir, path) = child_cwd_handle(self.child_proc.as_ref()?)?;
        StrictCwd::from_handle(dir, &path).ok()
    }

    pub(crate) fn named_cwd(&self) -> Option<String> {
        #[cfg(target_os = "linux")]
        { self.child_proc.as_ref().and_then(pinned_child_cwd) }
        #[cfg(not(target_os = "linux"))]
        { None }
    }

    /// Working directory of the local child (its shell), if known.
    pub fn cwd(&self) -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            let pid = self.child_pid?;
            std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?.to_str().map(str::to_owned)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = self.child_pid;
            None
        }
    }

    #[cfg(target_os = "linux")]
    pub fn spawn(spec: &LaunchSpec, size: GridSize, options: TermConfig) -> anyhow::Result<Self> {
        Self::spawn_linux(spec, None, size, options)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn spawn_strict(spec: &LaunchSpec, cwd: &StrictCwd, size: GridSize, options: TermConfig) -> anyhow::Result<Self> {
        Self::spawn_linux(spec, Some(cwd), size, options)
    }

    #[cfg(target_os = "linux")]
    fn spawn_linux(spec: &LaunchSpec, cwd: Option<&StrictCwd>, size: GridSize, options: TermConfig) -> anyhow::Result<Self> {
        use std::sync::mpsc;
        use crate::linux_pty_driver::{Driver, Exit};
        use crate::pty_admission;

        let pty = native_pty_system()
            .openpty(PtySize { rows: size.rows as u16, cols: size.cols as u16, pixel_width: 0, pixel_height: 0 })
            .context("openpty")?;
        let (input, drain, wake) = pty_admission::channel(LOCAL_INPUT_BYTES, LOCAL_INPUT_ITEMS)?;
        let driver = Driver::new(pty.master.as_ref(), wake)?;
        let (term, tx, rx) = new_term(size, options);
        let (start_io, io_start) = mpsc::channel::<(Driver, pty_admission::Drain)>();
        let (start_child, child_start) = mpsc::channel();
        let (stop, stop_rx) = mpsc::channel();
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let registration = ReaperRegistration::new(&stop);
        let owner = LinuxOwner { input, stop: Some(stop), cancelled: cancelled.clone() };

        // Reserve both workers before a child exists. Failed thread creation
        // or failed spawn leaves only idle-channel shutdown and plain fd drops.
        let t = term.clone();
        std::thread::Builder::new().name("local-pty-io".into()).spawn(move || {
            let Ok((driver, mut drain)) = io_start.recv() else { return; };
            let mut parser: Processor = Processor::new();
            let result = driver.run(&mut drain,
                || cancelled.load(std::sync::atomic::Ordering::Acquire),
                |bytes| {
                    parse_and_wake(&t, &mut parser, bytes, &tx);
                },
                || { let _ = tx.send(SessionEvent::InputFailed); },
            );
            drop(drain); // Close admission before notifying the pane.
            // An abandoned lease also closes admission; that is not the
            // same as explicit UI cancellation and must not suppress EOF.
            if cancelled.load(std::sync::atomic::Ordering::Acquire) { return; }
            match result {
                Ok(Exit::Cancelled) => {}
                Ok(Exit::Eof) => { let _ = tx.send(SessionEvent::Exited); }
                Err(e) => {
                    log::warn!("local PTY I/O failed: {e}");
                    let _ = tx.send(SessionEvent::InputFailed);
                    let _ = tx.send(SessionEvent::Exited);
                }
            }
        }).context("start local PTY I/O worker")?;
        std::thread::Builder::new().name("local-pty-child".into()).spawn(move || {
            let _registration = registration;
            if let Ok(child) = child_start.recv() { reap_local_child(child, stop_rx); }
        }).context("start local PTY child owner")?;

        let child = match cwd {
            Some(cwd) => cwd.spawn(spec, pty.master.as_ref()).context("start local layout pane")?,
            None => pty.slave.spawn_command(local_command(spec)).with_context(|| format!("spawn {}", spec.program))?,
        };
        let child_pid = child.process_id();
        // The reaper does not yet own the child, so this lookup is tied to
        // its original PID. Never fall back to a bare PID for named layouts.
        let child_proc = child_pid.and_then(pin_child_proc);
        // The child worker has no operation before this receive that can
        // fail. Releasing owner cancels it if I/O startup fails during handoff.
        start_child.send(child).map_err(|_| anyhow::anyhow!("local PTY child owner exited during launch"))?;
        drop(pty.slave);
        start_io.send((driver, drain)).map_err(|_| anyhow::anyhow!("local PTY I/O worker exited during launch"))?;

        Ok(Self {
            term,
            events: rx,
            writer: Arc::new(Mutex::new(WriterSlot::default())),
            resizer: Arc::new(Mutex::new(Some(Resizer::Pty(pty.master)))),
            owner: Owner::LinuxChild(owner),
            size: Arc::new(Mutex::new(size)),
            child_pid,
            child_proc,
        })
    }

    #[cfg(not(target_os = "linux"))]
    pub fn spawn(spec: &LaunchSpec, size: GridSize, options: TermConfig) -> anyhow::Result<Self> {
        let pty = native_pty_system()
            .openpty(PtySize { rows: size.rows as u16, cols: size.cols as u16, pixel_width: 0, pixel_height: 0 })
            .context("openpty")?;
        let cmd = local_command(spec);
        let child = pty.slave.spawn_command(cmd).with_context(|| format!("spawn {}", spec.program))?;
        drop(pty.slave);
        let reader = pty.master.try_clone_reader()?;
        let writer = pty.master.take_writer()?;

        let (term, tx, rx) = new_term(size, options);
        let t = term.clone();
        std::thread::Builder::new().name("pty-reader".into()).spawn(move || {
            let mut parser: Processor = Processor::new();
            pump(reader, &t, &mut parser, &tx);
            let _ = tx.send(SessionEvent::Exited);
        })?;

        Ok(Session {
            term,
            events: rx,
            writer: Arc::new(Mutex::new(WriterSlot { writer: Some(writer), input_limit: None })),
            resizer: Arc::new(Mutex::new(Some(Resizer::Pty(pty.master)))),
            child_pid: child.process_id(),
            owner: Owner::Child(child),
            size: Arc::new(Mutex::new(size)),
        })
    }

    pub fn spawn_target_owned(target: Target, size: GridSize, options: TermConfig) -> anyhow::Result<Self> {
        match target {
            Target::Local(spec) => Self::spawn(&spec, size, options),
            Target::Remote { description, connect, pending_input_limit } =>
                Ok(Self::spawn_remote_with_limit(description, connect, size, options, pending_input_limit)),
        }
    }

    /// A remote transport (`purrminal-session::SessionParts`: SSH, serial, telnet). Connects on a
    /// background thread; until connected, input is dropped and progress / errors are
    /// printed into the terminal.
    pub fn spawn_remote(description: String, connect: Connector, size: GridSize, options: TermConfig) -> Self {
        Self::spawn_remote_with_limit(description, connect, size, options, None)
    }

    fn spawn_remote_with_limit(description: String, connect: Connector, size: GridSize, options: TermConfig,
        pending_input_limit: Option<usize>,
    ) -> Self {
        Self::spawn_pending_remote(description, move || connect().map(PendingParts::new), size, options, pending_input_limit)
    }

    pub(crate) fn spawn_prepared_remote(description: String, parts: PendingParts, size: GridSize, options: TermConfig) -> Self {
        Self::spawn_pending_remote(description, move || Ok(parts), size, options, None)
    }

    fn spawn_pending_remote(
        description: String, connect: impl FnOnce() -> Result<PendingParts, String> + Send + 'static,
        size: GridSize, options: TermConfig, pending_input_limit: Option<usize>,
    ) -> Self {
        let (term, tx, rx) = new_term(size, options);
        let writer = Arc::new(Mutex::new(WriterSlot { writer: None, input_limit: pending_input_limit }));
        let resizer = Arc::new(Mutex::new(Some(Resizer::Connecting)));
        let shared_size = Arc::new(Mutex::new(size));
        let (t, w, r, sz) = (term.clone(), writer.clone(), resizer.clone(), shared_size.clone());
        let _ = std::thread::Builder::new().name("remote-session".into()).spawn(move || {
            if r.lock().unwrap().is_none() {
                return;
            }
            let mut parser: Processor = Processor::new();
            feed(&t, &mut parser, &tx, &format!("\x1b[2mConnecting to {description} …\x1b[0m\r\n"));
            match connect() {
                Ok(parts) => {
                    // Register before publication: the very first key must not
                    // put editable text into terminal scrollback. No draft
                    // bytes or credentials travel through this event channel.
                    let redraw = tx.clone();
                    parts.control().use_readline_draft_view(Arc::new(move || {
                        let _ = redraw.send(SessionEvent::ReadlineDraftChanged);
                    }));
                    let mut applied_size = None;
                    let (reader, control) = loop {
                        let mut state = r.lock().unwrap();
                        if !matches!(state.as_ref(), Some(Resizer::Connecting)) {
                            // The pane closed before the worker could publish the transport.
                            drop(state);
                            return;
                        }
                        let size = *sz.lock().unwrap();
                        if applied_size == Some(size) {
                            let mut slot = w.lock().unwrap();
                            let input_limit = parts.control().input_limit();
                            *state = Some(Resizer::Remote(parts.control().clone()));
                            let SessionParts { reader, writer, control } = parts.claim();
                            *slot = WriterSlot { writer: Some(writer), input_limit };
                            break (reader, control);
                        }
                        // Some transports perform I/O during resize. Keep pane close
                        // and UI resize free to update pending state in the meantime.
                        drop(state);
                        parts.control().resize(size.cols as u16, size.rows as u16);
                        applied_size = Some(size);
                    };
                    // Only publish after the pane accepted both the writer
                    // and controller and released its publication lock.
                    let _ = tx.send(SessionEvent::RemoteStart(RemoteStart::Connected));
                    pump(reader, &t, &mut parser, &tx);
                    // Reader EOF finalizes this connection's delivery state.
                    // Publish uncertainty first so a pane is kept for review.
                    if control.input_failed() {
                        let _ = tx.send(SessionEvent::InputFailed);
                    }
                    let status = control.exit_status();
                    log::info!("{description} closed (exit status {status:?})");
                    let _ = tx.send(SessionEvent::Exited);
                }
                Err(e) => {
                    let state = r.lock().unwrap();
                    if state.is_none() {
                        return;
                    }
                    log::warn!("{description}: {e}");
                    feed(&t, &mut parser, &tx, &format!("\r\n\x1b[31mConnection failed / 连接失败: {e}\x1b[0m\r\n"));
                    drop(state);
                    let _ = tx.send(SessionEvent::RemoteStart(RemoteStart::Failed));
                }
            }
        });
        Session {
            term, events: rx, writer, resizer, owner: Owner::Remote, size: shared_size, child_pid: None,
            #[cfg(target_os = "linux")] child_proc: None,
        }
    }

    pub(crate) fn max_input_bytes(&self) -> Option<usize> {
        #[cfg(target_os = "linux")]
        if matches!(&self.owner, Owner::LinuxChild(_)) { return Some(LOCAL_INPUT_BYTES); }
        self.writer.lock().unwrap().input_limit
    }

    pub(crate) fn reports_protocol_focus(&self) -> bool {
        #[cfg(target_os = "linux")]
        if matches!(&self.owner, Owner::LinuxChild(_)) { return true; }
        false
    }

    // Clone under the publication lock; never hold it across transport I/O.
    fn remote_input_control(&self) -> Option<Arc<dyn SessionControl>> {
        match self.resizer.lock().unwrap().as_ref() {
            Some(Resizer::Remote(control)) => Some(control.clone()),
            _ => None,
        }
    }

    /// A live presentation-only snapshot, never stored in the view or grid.
    pub(crate) fn readline_draft(&self) -> Option<(String, usize)> {
        if !matches!(self.owner, Owner::Remote) { return None; }
        let control = self.remote_input_control()?;
        if control.is_closed() { return None; }
        control.readline_draft_with_cursor().filter(|(text, cursor)| !text.is_empty() && text.is_char_boundary(*cursor))
    }

    /// The terminal generated these bytes. Identical bytes from a key, IME
    /// commit or broadcast still go through the normal input writer.
    pub(crate) fn write_protocol_reply(&mut self, bytes: &[u8]) -> InputAdmission {
        if matches!(self.owner, Owner::Remote) {
            let Some(control) = self.remote_input_control() else { return InputAdmission::Closed; };
            if let Some(result) = control.write_protocol_reply(bytes) {
                return match result {
                    Ok(()) => InputAdmission::Accepted,
                    Err(e) => {
                        log::warn!("terminal reply write failed: {e}");
                        InputAdmission::Closed // Never retry a possibly partial reply via the editor.
                    }
                };
            }
        }
        self.write(bytes)
    }

    /// An unbounded remote may edit clipboard text locally rather than accept
    /// PTY paste framing. Never fall back from a pending connection: it could
    /// publish a line editor between this check and a legacy encoded write.
    pub(crate) fn try_readline_paste(&self, text: &str) -> Option<std::io::Result<()>> {
        if !matches!(self.owner, Owner::Remote) { return None; }
        match self.remote_input_control() {
            Some(control) => control.write_readline_paste(text),
            None => Some(Err(std::io::ErrorKind::NotConnected.into())),
        }
    }

    pub(crate) fn write_owned_paste(&mut self, bytes: Vec<u8>) -> InputAdmission {
        #[cfg(target_os = "linux")]
        if let Owner::LinuxChild(local) = &self.owner {
            return local.input.try_write_owned(bytes);
        }
        self.write(&bytes)
    }

    pub(crate) fn write(&mut self, bytes: &[u8]) -> InputAdmission {
        #[cfg(target_os = "linux")]
        if let Owner::LinuxChild(local) = &self.owner {
            return local.input.try_write(bytes);
        }
        self.writer.lock().unwrap().submit(bytes)
    }

    /// Keep the grid after the reader has drained its input, without keeping
    /// live PTY handles or blocking the UI on process/transport cleanup.
    pub fn retire_after_eof(&mut self) {
        let owner = std::mem::replace(&mut self.owner, Owner::Retired);
        if matches!(owner, Owner::Retired) {
            return;
        }
        #[cfg(target_os = "linux")]
        if let Owner::LinuxChild(local) = owner {
            drop(local);
            // Unix master here owns only the resize descriptor, not the
            // portable-pty writer with a write-on-drop destructor.
            self.resizer.lock().unwrap().take();
            return;
        }
        // Take the controller first, in the same lock order as publication.
        let resizer = self.resizer.lock().unwrap().take();
        let writer = self.writer.lock().unwrap().writer.take();
        std::thread::spawn(move || {
            match owner {
                #[cfg(target_os = "linux")]
                Owner::LinuxChild(_) => unreachable!("Linux owner handled above"),
                #[cfg(not(target_os = "linux"))]
                Owner::Child(mut child) => {
                    drop(writer);
                    drop(resizer);
                    if !matches!(child.try_wait(), Ok(Some(_))) && child.kill().is_ok() {
                        let _ = child.wait();
                    }
                }
                Owner::Remote => {
                    if let Some(Resizer::Remote(control)) = resizer {
                        control.close();
                    }
                    drop(writer);
                }
                Owner::Retired => {}
            }
        });
    }

    pub fn size(&self) -> GridSize {
        *self.size.lock().unwrap()
    }

    pub fn resize(&mut self, size: GridSize, cell_w: u16, cell_h: u16) {
        if size == self.size() || size.cols < 2 || size.rows < 1 {
            return;
        }
        *self.size.lock().unwrap() = size;
        self.term.lock().unwrap().resize_grid(size);
        match self.resizer.lock().unwrap().as_ref() {
            Some(Resizer::Pty(m)) => {
                let _ = m.resize(PtySize {
                    rows: size.rows as u16,
                    cols: size.cols as u16,
                    pixel_width: size.cols as u16 * cell_w,
                    pixel_height: size.rows as u16 * cell_h,
                });
            }
            Some(Resizer::Remote(c)) => c.resize(size.cols as u16, size.rows as u16),
            Some(Resizer::Connecting) | None => {}
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        match &mut self.owner {
            #[cfg(target_os = "linux")]
            Owner::LinuxChild(local) => local.cancel(),
            #[cfg(not(target_os = "linux"))]
            Owner::Child(c) => {
                let _ = c.kill();
            }
            Owner::Retired => {}
            Owner::Remote => {
                // Cancel a pending publication or take ownership of the live controller.
                let state = self.resizer.lock().unwrap().take();
                if let Some(Resizer::Remote(c)) = state {
                    c.close();
                }
            }
        }
    }
}

fn shellexpand_home(p: &str) -> String {
    if let (Some(rest), Some(home)) = (p.strip_prefix("~"), dirs::home_dir()) {
        format!("{}{}", home.display(), rest)
    } else {
        p.to_string()
    }
}

#[cfg(test)]
fn test_options(scrolling_history: usize) -> TermConfig {
    TermConfig { scrolling_history, ..Default::default() }
}

/// A real parser/grid with its Wakeup queue under the paint test's control.
#[cfg(test)]
pub(crate) fn test_output_grid(size: GridSize) -> (SharedTerm, impl FnMut(&[u8]), flume::Receiver<SessionEvent>) {
    let (term, tx, rx) = new_term(size, test_options(8));
    let writer = term.clone();
    let mut parser = Processor::new();
    (term, move |bytes: &[u8]| parse_and_wake(&writer, &mut parser, bytes, &tx), rx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn listener_only_forwards_system_clipboard_store() {
        let (tx, rx) = flume::unbounded();
        let listener = Listener { tx };
        listener.send_event(Event::ClipboardStore(ClipboardType::Selection, "selection".into()));
        listener.send_event(Event::ClipboardStore(ClipboardType::Clipboard, "clipboard".into()));
        assert!(matches!(
            rx.try_recv(),
            Ok(SessionEvent::ClipboardStore(value)) if value == "clipboard"
        ));
        assert!(matches!(rx.try_recv(), Err(flume::TryRecvError::Empty)));
    }

    pub(super) fn screen_text_pub(term: &SharedTerm) -> String {
        screen_text(term)
    }

    fn screen_text(term: &SharedTerm) -> String {
        use alacritty_terminal::index::{Column, Line};
        let t = term.lock().unwrap();
        let g = t.grid();
        let mut s = String::new();
        for r in 0..g.screen_lines() {
            for c in 0..g.columns() {
                s.push(g[Line(r as i32)][Column(c)].c);
            }
            s.push('\n');
        }
        s
    }

    #[test]
    fn word_selection_distinguishes_legacy_empty_and_explicit_standard() {
        use alacritty_terminal::{
            index::{Column, Line, Point, Side},
            selection::{Selection, SelectionType},
        };
        use crate::terminal_copy::{bounded_simple_text, explicit_selection_text};
        use crate::terminal_view::session_options;
        use purrminal_config::DEFAULT_WORD_SEPARATOR;

        for (setting, expected) in [
            ("", "A"),
            ("wordSeparator: null", "A"),
            ("wordSeparator: ''", "A:B/C"),
            (&format!("wordSeparator: {DEFAULT_WORD_SEPARATOR:?}"), "A:B/C,D"),
            ("wordSeparator: ' /'", "A:B"),
        ] {
            let yaml = format!("terminal: {{{setting}}}");
            let imported = purrminal_config::import::import_tabby_yaml(&yaml).unwrap().config;
            let config = Config::from_toml_str(&imported.to_toml_string().unwrap()).unwrap();
            let (term, _, _) = new_term(GridSize { cols: 28, rows: 3 }, session_options(&config));
            let mut pane = term.lock().unwrap();
            pane.apply_output(&mut Processor::new(), b"A:B/C,D rest");
            let point = Point::new(Line(0), Column(0));
            pane.view_mut().selection = Some(Selection::new(SelectionType::Semantic, point, Side::Left));
            assert_eq!(explicit_selection_text(&pane).as_deref(), Some(expected));
            assert_eq!(bounded_simple_text(&pane), None);
        }
    }

    #[test]
    fn word_selection_refresh_and_transfer_preserve_other_pane_state() {
        use alacritty_terminal::{
            index::{Column, Line, Point, Side},
            selection::{Selection, SelectionType},
            term::SEMANTIC_ESCAPE_CHARS,
        };
        use crate::terminal_view::{refresh_view_preferences, session_options};
        let mut config = purrminal_config::import::import_tabby_yaml(
            "terminal: {wordSeparator: ' /', scrollbackLines: 13}",
        ).unwrap().config;
        let (term, _, rx) = new_term(GridSize { cols: 28, rows: 3 }, session_options(&config));
        let mut pane = term.lock().unwrap();
        pane.apply_output(&mut Processor::new(), b"\x1b]2;Example\x07alpha/beta:gamma rest");
        let point = Point::new(Line(0), Column(7));
        let select = |ty| Selection::new(ty, point, Side::Left);
        pane.view_mut().selection = Some(select(SelectionType::Semantic));
        assert_eq!(pane.selection_to_string().as_deref(), Some("beta:gamma"));
        let stamp = pane.find_stamp();
        assert!(!pane.set_view_preferences(Some(CursorShape::Beam), " /"));
        rx.drain().for_each(drop);
        drop(pane);

        // Reordered/duplicated sets are a no-op, not even a title refresh.
        config.terminal.word_separator = "/ /".into();
        assert!(!refresh_view_preferences(&term, false, &config, Some(CursorShape::Beam)));
        let destination = Config::default();
        assert!(!refresh_view_preferences(&term, true, &destination, None));
        assert_eq!(term.lock().unwrap().selection_to_string().as_deref(), Some("beta:gamma"));
        assert!(matches!(rx.try_recv(), Err(flume::TryRecvError::Empty)));

        // Live transfer adopts the destination set, but not unrelated launch preferences.
        assert!(refresh_view_preferences(&term, false, &destination, None));
        assert!(matches!(rx.try_recv(), Ok(SessionEvent::Title(s)) if s == "Example"));
        assert!(matches!(rx.try_recv(), Err(flume::TryRecvError::Empty)));
        let mut pane = term.lock().unwrap();
        assert!(pane.selection.is_none());
        assert_eq!(pane.cursor_style().shape, CursorShape::Beam);
        pane.view_mut().selection = Some(select(SelectionType::Semantic));
        assert_eq!(pane.selection_to_string().as_deref(), Some("alpha/beta"));
        for ty in [SelectionType::Simple, SelectionType::Lines, SelectionType::Block] {
            let mut sel = select(ty);
            sel.update(Point::new(Line(0), Column(10)), Side::Right);
            pane.view_mut().selection = Some(sel.clone());
            assert!(!pane.set_view_preferences(Some(CursorShape::Beam), " /"));
            assert_eq!(pane.selection.as_ref(), Some(&sel));
            assert!(!pane.set_view_preferences(None, SEMANTIC_ESCAPE_CHARS));
            assert_eq!(pane.selection.as_ref(), Some(&sel));
        }
        assert_eq!(pane.options.scrolling_history, 13);
        assert_eq!(pane.find_stamp(), stamp);
    }

    #[test]
    fn default_cursor_keeps_application_override_and_launch_history() {
        use alacritty_terminal::{grid::Scroll, index::{Column, Line}, term::{TermMode, SEMANTIC_ESCAPE_CHARS}};

        let size = GridSize { cols: 24, rows: 4 };
        let (term, _, rx) = new_term(size, test_options(12));
        let mut pane = term.lock().unwrap();
        let mut parser: Processor = Processor::new();
        pane.apply_output(&mut parser, b"oldest\r\none\r\ntwo\r\nthree\r\nfour\r\nfive\r\n");
        pane.view_mut().scroll_display(Scroll::Top);
        let history = pane.history_size();
        assert!(history > 0);
        let first = pane.grid()[Line(-(history as i32))][Column(0)].c;
        let offset = pane.grid().display_offset();
        let revision = pane.content_revision();

        pane.set_view_preferences(Some(CursorShape::Underline), SEMANTIC_ESCAPE_CHARS);
        assert_eq!(pane.cursor_style().shape, CursorShape::Underline);
        assert_eq!(pane.history_size(), history);
        assert_eq!(pane.grid().display_offset(), offset);
        assert_eq!(pane.content_revision(), revision);
        rx.drain().for_each(drop);
        pane.set_view_preferences(Some(CursorShape::Underline), SEMANTIC_ESCAPE_CHARS);
        assert!(matches!(rx.try_recv(), Err(flume::TryRecvError::Empty)));

        pane.apply_output(&mut parser, b"\x1b[?1049h\x1b[6 q");
        assert!(pane.mode().contains(TermMode::ALT_SCREEN));
        assert_eq!(pane.cursor_style().shape, CursorShape::Beam);
        pane.set_view_preferences(Some(CursorShape::Block), " /");
        assert_eq!(pane.cursor_style().shape, CursorShape::Beam);
        // An effective Beam isn't evidence that the stored default is Beam.
        pane.set_view_preferences(Some(CursorShape::Beam), SEMANTIC_ESCAPE_CHARS);
        pane.apply_output(&mut parser, b"\x1b[0 q\x1b[?1049l");
        assert_eq!(pane.cursor_style().shape, CursorShape::Beam);
        assert_eq!(pane.history_size(), history);
        assert_eq!(pane.grid()[Line(-(history as i32))][Column(0)].c, first);
        assert_eq!(pane.options.scrolling_history, 12);
    }

    #[test]
    fn content_revision_precedes_wakeup_and_survives_geometry_aba() {
        use alacritty_terminal::{grid::Scroll, index::{Column, Line}};

        let initial = GridSize { cols: 80, rows: 24 };
        let (term, tx, rx) = new_term(initial, test_options(10));
        let mut parser: Processor = Processor::new();
        let old = term.lock().unwrap().content_revision();

        // Hold back the UI notification deterministically: cells and revision
        // are already coherent when a pending completion acquires the lock.
        term.lock().unwrap().apply_output(&mut parser, b"X");
        assert!(matches!(rx.try_recv(), Err(flume::TryRecvError::Empty)));
        let after_output = {
            let grid = term.lock().unwrap();
            assert_eq!(grid.grid()[Line(0)][Column(0)].c, 'X');
            assert_ne!(grid.content_revision(), old);
            grid.content_revision()
        };
        tx.send(SessionEvent::Wakeup).unwrap();

        // View changes and delayed Wakeup delivery cannot mutate the stamp.
        term.lock().unwrap().view_mut().scroll_display(Scroll::Bottom);
        assert!(matches!(rx.try_recv().unwrap(), SessionEvent::Wakeup));
        assert_eq!(term.lock().unwrap().content_revision(), after_output);

        // A real geometry excursion invalidates a result even if the old
        // dimensions and matched text happen to be present again.
        let mut grid = term.lock().unwrap();
        grid.resize_grid(GridSize { cols: 90, rows: 30 });
        grid.resize_grid(initial);
        assert_eq!((grid.columns(), grid.screen_lines()), (initial.cols, initial.rows));
        assert_ne!(grid.content_revision(), after_output);
    }

    #[test]
    fn respawned_find_grid_cannot_reuse_a_same_revision_miss() {
        use crate::terminal_find::{Query, ResultState};
        use alacritty_terminal::index::Direction;

        // Simulate the FindBar retaining the same compiled query while its
        // pane ID is reused for a fresh session. Use real stamped grids.
        let size = GridSize { cols: 24, rows: 5 };
        let (old, _, _) = new_term(size, test_options(10));
        let (new, _, _) = new_term(size, test_options(10));
        old.lock().unwrap().apply_output(&mut Processor::new(), b"background");
        new.lock().unwrap().apply_output(&mut Processor::new(), b"needle");
        let old_stamp = old.lock().unwrap().find_stamp();
        let new_stamp = new.lock().unwrap().find_stamp();
        assert_eq!(old_stamp.revision, new_stamp.revision);
        assert_ne!(old_stamp, new_stamp);
        assert_eq!(old.lock().unwrap().grid().display_offset(), 0);
        assert_eq!(new.lock().unwrap().grid().display_offset(), 0);

        let mut query = Query::default();
        query.update("needle");
        let lookup = |query: &mut Query, term: &SharedTerm| {
            let mut grid = term.lock().unwrap();
            let stamp = grid.find_stamp();
            query.find_for_stamp(grid.view_mut(), None, Direction::Right, stamp)
        };
        assert!(matches!(lookup(&mut query, &old), ResultState::NoMatch));
        assert!(matches!(lookup(&mut query, &old), ResultState::NoMatch));
        assert!(matches!(lookup(&mut query, &new), ResultState::Match(_)));
        assert!(matches!(lookup(&mut query, &old), ResultState::NoMatch));
        assert!(matches!(lookup(&mut query, &new), ResultState::Match(_)));
    }

    #[test]
    fn delayed_wakeup_preserves_a_newer_search_on_the_already_current_grid() {
        use crate::terminal_find::{Query, ResultState};
        use alacritty_terminal::{grid::Scroll, index::Direction};

        let (term, tx, rx) = new_term(GridSize { cols: 24, rows: 5 }, test_options(8));
        let mut parser: Processor = Processor::new();
        // Real parser/stamp/queue, but release the UI notifications explicitly.
        parse_and_wake(&term, &mut parser, b"CURRENT", &tx);
        parse_and_wake(&term, &mut parser, b" output", &tx);
        let (revision, mut hit, mut miss) = {
            let mut grid = term.lock().unwrap();
            let stamp = grid.find_stamp();
            let revision = stamp.revision;
            let mut present = Query::default();
            let mut absent = Query::default();
            present.update("CURRENT");
            absent.update("ABSENT");
            let hit = present.find_for_stamp(grid.view_mut(), None, Direction::Right, stamp);
            let miss = absent.find_for_stamp(grid.view_mut(), None, Direction::Right, stamp);
            (revision, hit, miss)
        };
        assert_eq!(hit.label(), "Match found");
        assert_eq!(miss.label(), "No matches");
        let changed = || term.lock().unwrap().content_revision() != revision;

        term.lock().unwrap().view_mut().scroll_display(Scroll::Bottom);
        assert!(matches!(rx.try_recv(), Ok(SessionEvent::Wakeup))); // Older than result.
        assert!(!hit.invalidate_if(changed));
        assert!(!miss.invalidate_if(changed));
        assert_eq!(hit.label(), "Match found");
        assert_eq!(miss.label(), "No matches");

        parse_and_wake(&term, &mut parser, b" ABSENT", &tx);
        assert!(matches!(rx.try_recv(), Ok(SessionEvent::Wakeup))); // Still an old event.
        assert!(hit.invalidate_if(changed));
        assert!(miss.invalidate_if(changed));
        assert!(matches!(hit, ResultState::Updated));
        assert!(matches!(miss, ResultState::Updated));

        assert!(matches!(rx.try_recv(), Ok(SessionEvent::Wakeup)));
        // After invalidation/close no mutex or duplicate notification is needed.
        for mut inactive in [hit, miss, ResultState::Idle, ResultState::TooLong] {
            assert!(!inactive.invalidate_if(|| panic!("unexpected revision read")));
        }
        assert!(matches!(rx.try_recv(), Err(flume::TryRecvError::Empty)));
    }

    #[test]
    fn output_entry_points_stamp_and_emit_wakeup_per_batch() {
        let size = GridSize { cols: 80, rows: 24 };
        let (term, tx, rx) = new_term(size, test_options(10));
        let mut parser: Processor = Processor::new();
        feed(&term, &mut parser, &tx, "prefix");
        assert_eq!(term.lock().unwrap().content_revision(), 1);
        assert!(matches!(rx.try_recv().unwrap(), SessionEvent::Wakeup));
        pump(Box::new(std::io::Cursor::new(b" suffix")), &term, &mut parser, &tx);
        assert_eq!(term.lock().unwrap().content_revision(), 2);
        assert!(matches!(rx.try_recv().unwrap(), SessionEvent::Wakeup));
        assert!(screen_text(&term).starts_with("prefix suffix"));
    }

    #[test]
    fn local_command_keeps_terminal_env_but_not_app_unlock_setting() {
        let mut spec = LaunchSpec {
            program: crate::local_shell::default_shell(),
            args: vec![],
            cwd: None,
            env: BTreeMap::from([("PURRMINAL_TEST_TERMINAL_SETTING".into(), "keep".into())]),
        };
        assert!(local_command(&spec).get_env(APP_VAULT_PASSPHRASE_ENV).is_none());

        spec.env.insert(APP_VAULT_PASSPHRASE_ENV.into(), "test-placeholder".into());
        #[cfg(windows)]
        spec.env.insert(APP_VAULT_PASSPHRASE_ENV.to_ascii_lowercase(), "test-placeholder".into());
        let cmd = local_command(&spec);
        assert!(cmd.get_env(APP_VAULT_PASSPHRASE_ENV).is_none());
        assert_eq!(
            cmd.get_env("PURRMINAL_TEST_TERMINAL_SETTING").and_then(|v| v.to_str()),
            Some("keep")
        );
        assert_eq!(cmd.get_env("TERM_PROGRAM").and_then(|v| v.to_str()), Some("purrminal"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn named_cwd_tracks_original_child_not_deleted_path_or_pid_after_reap() {
        use std::process::{Command, Stdio};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("literal (deleted)");
        std::fs::create_dir(&dir).unwrap();
        let mut child = Command::new("/bin/cat").current_dir(&dir)
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let task = pin_child_proc(child.id()).unwrap();
        assert_eq!(pinned_child_cwd(&task).as_deref(), dir.to_str());
        let live = tmp.path().join("renamed");
        std::fs::rename(&dir, &live).unwrap();
        assert_eq!(pinned_child_cwd(&task).as_deref(), live.to_str());
        std::fs::remove_dir(&live).unwrap();
        std::fs::create_dir(tmp.path().join("renamed (deleted)")).unwrap();
        assert_eq!(pinned_child_cwd(&task), None);
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        assert_eq!(pinned_child_cwd(&task), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn named_local_spawn_uses_pinned_cwd_pty_literal_args_and_scrubbed_env() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("work & 中文 ");
        let bin = dir.join("tools");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("print-proof");
        std::fs::write(&exe, r#"#!/bin/sh
set -eu
test -t 0
test -t 1
test -t 2
: <> /dev/tty
test "${PURRMINAL_VAULT_PASSPHRASE+x}" != x
printf '%s\n' "$PWD" "$0" "$1" "$TERM_PROGRAM" > proof
"#).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
        let cwd = StrictCwd::open(&dir).unwrap();
        let spec = LaunchSpec {
            program: "print-proof".into(), args: vec!["literal ; & $HOME".into()],
            cwd: Some(tmp.path().display().to_string()), // different startup dir in profile
            env: BTreeMap::from([("PATH".into(), "absent:tools".into()), (APP_VAULT_PASSPHRASE_ENV.into(), "fixture".into())]),
        };
        cwd.check_command(&spec).unwrap();
        let s = Session::spawn_strict(&spec, &cwd, GridSize { cols: 80, rows: 12 }, test_options(100)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(SessionEvent::Exited) = s.events.recv_timeout(Duration::from_millis(50)) { break; }
        }
        let proof = std::fs::read_to_string(dir.join("proof")).unwrap();
        let fields: Vec<_> = proof.lines().collect();
        assert_eq!(fields[0], dir.to_str().unwrap());
        assert!(fields[1].ends_with("tools/print-proof"));
        assert_eq!(&fields[2..], ["literal ; & $HOME", "purrminal"]);
        assert!(!tmp.path().join("proof").exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn named_local_spawn_refuses_substituted_removed_cwd_and_failed_exec() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let requested = tmp.path().join("original");
        let old = tmp.path().join("retained");
        std::fs::create_dir(&requested).unwrap();
        let cwd = StrictCwd::open(&requested).unwrap();
        let mut spec = LaunchSpec {
            program: "/bin/sh".into(), args: vec!["-c".into(), "echo wrong > marker".into()],
            cwd: None, env: BTreeMap::from([("HOME".into(), tmp.path().display().to_string())]),
        };
        let spawn = |spec: &LaunchSpec| Session::spawn_strict(spec, &cwd, GridSize { cols: 80, rows: 12 }, test_options(100));
        cwd.check_command(&spec).unwrap();
        std::fs::rename(&requested, &old).unwrap();
        assert!(StrictCwd::open(&requested).is_err());
        assert!(cwd.check_command(&spec).is_err());
        assert!(spawn(&spec).is_err());
        std::fs::create_dir(&requested).unwrap();
        assert!(cwd.check_command(&spec).is_err());
        assert!(spawn(&spec).is_err());
        assert!([requested.as_path(), old.as_path(), tmp.path()].iter().all(|p| !p.join("marker").exists()));
        std::fs::remove_dir(&requested).unwrap();
        std::fs::rename(&old, &requested).unwrap();
        let exe = requested.join("unstartable");
        std::fs::write(&exe, b"#!/purrminal-test/nonexistent-interpreter\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
        spec.program = "./unstartable".into();
        cwd.check_command(&spec).unwrap();
        assert!(spawn(&spec).is_err(), "exec failure must reach the caller");
    }

    #[cfg(unix)]
    #[test]
    fn runs_a_command_and_parses_output() {
        let spec = LaunchSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "printf '\\033[31mhello\\033[0m world'; printf '\\033]0;my title\\007'; sleep 0.2".into()],
            cwd: None,
            env: Default::default(),
        };
        let s = Session::spawn(&spec, GridSize { cols: 40, rows: 5 }, test_options(100)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut title = None;
        let mut exited = false;
        while Instant::now() < deadline && !exited {
            match s.events.recv_timeout(Duration::from_millis(100)) {
                Ok(SessionEvent::Title(t)) => title = Some(t),
                Ok(SessionEvent::Exited) => exited = true,
                _ => {}
            }
        }
        assert!(exited, "child should exit");
        assert_eq!(title.as_deref(), Some("my title"));
        let text = screen_text(&s.term);
        assert!(text.contains("hello world"), "{text}");
    }

    const INPUT_PROBE_FLAG: &str = "PURRMINAL_TEST_LOCAL_PTY_INPUT_PROBE";
    const INPUT_PROBE_READY: &str = "PURRMINAL_INPUT_READY";
    const INPUT_PROBE_TIMEOUT: Duration = Duration::from_secs(20);
    const INPUT_TOKEN_LEN: usize = 24;

    #[test]
    #[ignore = "child of the local PTY round-trip test"]
    fn local_pty_input_probe_child() {
        use std::io::{self, BufRead, Read, Write};
        use std::sync::mpsc;
        if std::env::var(INPUT_PROBE_FLAG).as_deref() != Ok("1") {
            return;
        }

        // An abandoned test must not leave a child blocked on cooked console input.
        let (_guard, life) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            if let Err(mpsc::RecvTimeoutError::Timeout) = life.recv_timeout(INPUT_PROBE_TIMEOUT) {
                std::process::exit(1);
            }
        });
        let mut out = io::stdout();
        write!(out, "\r\n{INPUT_PROBE_READY}\r\n").unwrap();
        out.flush().unwrap();

        let mut line = Vec::new();
        io::stdin().lock().take((INPUT_TOKEN_LEN + 3) as u64)
            .read_until(b'\n', &mut line).unwrap();
        // Allow the console's single CRLF or LF terminator, not arbitrary trimming.
        let bytes = line.strip_suffix(b"\r\n").or_else(|| line.strip_suffix(b"\n"))
            .expect("complete input line");
        assert_eq!(bytes.len(), INPUT_TOKEN_LEN);
        assert!(bytes.iter().all(u8::is_ascii_hexdigit));
        let token = std::str::from_utf8(bytes).unwrap();
        write!(out, "\r\nPURRMINAL_INPUT_ACK:{token}\r\n").unwrap();
        out.flush().unwrap();
    }

    // Headless consumers must do what TerminalView::handle_session_event
    // does with parser-generated replies. In particular, portable-pty
    // requests PSEUDOCONSOLE_INHERIT_CURSOR; ConPTY can withhold output
    // until it receives the cursor position requested on its output pipe.
    fn await_pty_output<T>(
        s: &mut Session, phase: &'static str, deadline: Instant,
        recognize: impl Fn(&str) -> Option<T>,
    ) -> T {
        let (mut wakeups, mut replies) = (0u64, 0u64);
        let mut stopped = None;
        loop {
            let text = screen_text(&s.term);
            // Safe for a public build log: fixed phase/result and counts
            // only; no terminal text, arguments, environment or tokens.
            let summarize = |result: &str| {
                let revisions = s.term.lock().unwrap().content_revision();
                let nonblank = text.chars().filter(|c| !c.is_whitespace()).count();
                eprintln!("PURRMINAL_PTY_PHASE={phase} result={result} wakeups={wakeups} replies={replies} revisions={revisions} nonblank={nonblank}");
            };
            if let Some(reason @ ("input-failed" | "reply-failed")) = stopped {
                summarize(reason);
                panic!("local PTY delivery failed during {phase}: {reason}");
            }
            if let Some(value) = recognize(&text) {
                summarize("matched");
                return value;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if let Some(reason) = stopped.or_else(|| left.is_zero().then_some("timeout")) {
                summarize(reason);
                panic!("missing child acknowledgement during {phase}: {reason}");
            }
            match s.events.recv_timeout(left) {
                Ok(SessionEvent::PtyWrite(reply)) => {
                    if s.write_protocol_reply(reply.as_bytes()) == InputAdmission::Accepted {
                        replies += 1;
                    } else {
                        stopped = Some("reply-failed");
                    }
                }
                Ok(SessionEvent::Wakeup) => wakeups += 1,
                Ok(SessionEvent::InputFailed) => stopped = Some("input-failed"),
                Ok(SessionEvent::Exited) => stopped = Some("exited"), // check final grid once
                Err(flume::RecvTimeoutError::Timeout) => stopped = Some("timeout"),
                Err(flume::RecvTimeoutError::Disconnected) => stopped = Some("disconnected"),
                Ok(_) => {}
            }
        }
    }

    fn wait_for_pty_line(s: &mut Session, phase: &'static str, expected: &str, deadline: Instant) {
        await_pty_output(s, phase, deadline, |text| {
            text.lines().any(|line| line.trim_end_matches(' ') == expected).then_some(())
        });
    }

    // Model a child which cannot print its completion marker until the host
    // answers a real parser-generated cursor-position request.
    #[cfg(unix)]
    #[test]
    fn headless_pty_services_cursor_query_before_child_output() {
        let spec = LaunchSpec {
            program: "/bin/sh".into(),
            args: ["-c", r#"
set -eu
stty raw -echo
for pos in '4;13' '2;11'; do
    printf '\033[%sH\033[6n' "$pos"
    expected=$(printf '\033[%sR' "$pos")
    received=$(dd bs=1 count=7 2>/dev/null)
    test "$received" = "$expected"
done
printf '\r\nPTY-CURSOR-REPLY-VERIFIED\r\n'
"#].map(str::to_owned).to_vec(),
            cwd: None,
            env: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        };
        let mut session = Session::spawn(&spec, GridSize { cols: 80, rows: 8 }, test_options(100)).unwrap();
        wait_for_pty_line(&mut session, "cursor-query", "PTY-CURSOR-REPLY-VERIFIED", Instant::now() + Duration::from_secs(5));
    }

    mod pty_geometry;

    #[cfg(unix)]
    #[test]
    fn local_pty_geometry_reaches_the_child_after_grow_and_shrink() {
        pty_geometry::exercise();
    }

    #[cfg(windows)]
    #[test]
    fn windows_conpty_geometry_reaches_the_child_after_grow_and_shrink() {
        pty_geometry::exercise();
        // The packaging gate requires both this receipt and this exact test's success.
        println!("PURRMINAL_CONPTY_RESIZE_VERIFIED");
    }

    fn drive_local_pty_input() {
        use std::collections::hash_map::RandomState;
        use std::hash::BuildHasher;
        let deadline = Instant::now() + INPUT_PROBE_TIMEOUT;
        let executable = std::env::current_exe().expect("current test executable");
        let spec = LaunchSpec {
            program: executable.into_os_string().into_string().expect("Unicode executable path"),
            args: ["--exact", "session::tests::local_pty_input_probe_child", "--ignored", "--nocapture"]
                .map(str::to_owned).to_vec(),
            cwd: None,
            env: BTreeMap::from([(INPUT_PROBE_FLAG.into(), "1".into())]),
        };
        let mut s = Session::spawn(&spec, GridSize { cols: 80, rows: 16 }, test_options(100)).unwrap();
        wait_for_pty_line(&mut s, "input-ready", INPUT_PROBE_READY, deadline);

        // Generated after READY; never present in child args, environment or plain echo as an ACK.
        let token = format!("{:08X}{:016x}", std::process::id(), RandomState::new().hash_one(0u8));
        let mut input = token.as_bytes().to_vec();
        input.push(if cfg!(windows) { b'\r' } else { b'\n' });
        assert!(matches!(s.write(&input), InputAdmission::Accepted), "PTY rejected input");
        wait_for_pty_line(&mut s, "input-ack", &format!("PURRMINAL_INPUT_ACK:{token}"), deadline);
    }

    fn run_pty_driver(probe: fn(), timeout: Duration, phase: &'static str) {
        use std::sync::mpsc;
        // Writes of both terminal replies and plain input can block on a
        // Windows pipe; bound the driver, including Session teardown.
        let (done, rx) = mpsc::channel();
        let driver = std::thread::spawn(move || {
            probe();
            let _ = done.send(());
        });
        if let Err(mpsc::RecvTimeoutError::Timeout) =
            rx.recv_timeout(timeout + Duration::from_secs(5))
        {
            panic!("local PTY driver did not finish during {phase}");
        }
        if let Err(panic) = driver.join() {
            std::panic::resume_unwind(panic);
        }
    }

    fn exercise_local_pty_input() {
        run_pty_driver(drive_local_pty_input, INPUT_PROBE_TIMEOUT, "input");
    }

    #[cfg(unix)]
    #[test]
    fn local_pty_input_reaches_the_child() {
        exercise_local_pty_input();
    }

    #[cfg(windows)]
    fn drive_windows_shell_output() {
        let mut spec = match Target::for_profile(
            &Config::default().default_profile(),
            &Config::default(),
            &Arc::new(Mutex::new(None)),
        )
        .unwrap()
        {
            Target::Local(spec) => spec,
            Target::Remote { .. } => panic!("default profile must be local"),
        };
        let marker = "PURRMINAL_WINDOWS_DEFAULT_SHELL";
        spec.args = ["/D", "/C", "echo", marker].map(str::to_owned).to_vec();
        let mut s = Session::spawn(&spec, GridSize { cols: 80, rows: 8 }, test_options(100)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        wait_for_pty_line(&mut s, "shell-output", marker, deadline);
    }

    #[cfg(windows)]
    #[test]
    fn windows_default_shell_runs_in_the_pty() {
        run_pty_driver(drive_windows_shell_output, Duration::from_secs(10), "shell-output");
        exercise_local_pty_input();
        println!("PURRMINAL_CONPTY_INPUT_VERIFIED");
    }
}

#[cfg(test)]
mod target_tests {
    use super::*;
    use purrminal_config::{SshOptions, TelnetOptions};

    fn no_vault() -> SharedVault {
        Arc::new(Mutex::new(None))
    }

    fn wait_for(s: &Session, needle: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            let _ = s.events.recv_timeout(std::time::Duration::from_millis(200));
            let text = tests::screen_text_pub(&s.term);
            if text.contains(needle) {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "{needle:?} not shown: {text}");
        }
    }

    #[test]
    fn default_profile_is_local() {
        let cfg = Config::default();
        assert!(matches!(Target::for_profile(&cfg.default_profile(), &cfg, &no_vault()).unwrap(), Target::Local(_)));
    }

    #[test]
    fn ssh_failure_is_shown_in_terminal() {
        // Port 1 on localhost: connection refused, quickly.
        let p = Profile::new(
            "ssh:t",
            "t",
            ProfileKind::Ssh(SshOptions { host: "127.0.0.1".into(), port: 1, user: "nobody".into(), ..Default::default() }),
        );
        let t = Target::for_profile(&p, &Config::default(), &no_vault()).unwrap();
        let s = Session::spawn_target_owned(t, GridSize { cols: 100, rows: 5 }, test_options(10)).unwrap();
        wait_for(&s, "Connection failed");
    }

    #[test]
    fn telnet_session_through_session_parts() {
        // Minimal telnet server: send a banner, then echo.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut c, _) = l.accept().unwrap();
            c.write_all(b"hello from telnet\r\n").unwrap();
            let mut buf = [0u8; 256];
            while let Ok(n) = c.read(&mut buf) {
                if n == 0 {
                    break;
                }
            }
        });
        let p = Profile::new(
            "telnet:t",
            "t",
            ProfileKind::Telnet(TelnetOptions { host: "127.0.0.1".into(), port, ..Default::default() }),
        );
        let t = Target::for_profile(&p, &Config::default(), &no_vault()).unwrap();
        let s = Session::spawn_target_owned(t, GridSize { cols: 80, rows: 5 }, test_options(10)).unwrap();
        wait_for(&s, "hello from telnet");
    }

    /// A small telnet server in-process: negotiates ECHO/SGA/NAWS with IAC,
    /// records what the client answered, prints a banner and echoes lines
    /// back as `remote: <line>`. Reached through the quick-connect parser,
    /// exactly as the connection manager does it.
    #[test]
    fn telnet_quick_connect_live_with_negotiation() {
        const IAC: u8 = 255;
        const DO: u8 = 253;
        const WILL: u8 = 251;
        const SB: u8 = 250;
        const SE: u8 = 240;
        const ECHO: u8 = 1;
        const SGA: u8 = 3;
        const NAWS: u8 = 31;
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let (seen_tx, seen_rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            c.write_all(&[IAC, WILL, ECHO, IAC, WILL, SGA, IAC, DO, NAWS]).unwrap();
            c.write_all(b"purrminal test telnetd\r\nlogin: ").unwrap();
            let mut all = vec![];
            let mut line = vec![];
            let mut buf = [0u8; 256];
            let mut i_state = 0u8; // 0 data, 1 after IAC, 2 option byte, 3 in SB, 4 SB+IAC
            while let Ok(n) = c.read(&mut buf) {
                if n == 0 {
                    break;
                }
                all.extend_from_slice(&buf[..n]);
                let _ = seen_tx.send(all.clone());
                for &b in &buf[..n] {
                    i_state = match (i_state, b) {
                        (0, IAC) => 1,
                        (0, b'\r') => {
                            let text = String::from_utf8_lossy(&line).to_string();
                            line.clear();
                            c.write_all(format!("\r\nremote: {text}\r\n$ ").as_bytes()).unwrap();
                            0
                        }
                        (0, 0) | (0, b'\n') => 0,
                        (0, b) => {
                            line.push(b);
                            c.write_all(&[b]).unwrap(); // server-side echo (we said WILL ECHO)
                            0
                        }
                        (1, SB) => 3,
                        (1, 251..=254) => 2,
                        (1, _) | (2, _) => 0,
                        (3, IAC) => 4,
                        (3, _) => 3,
                        (4, SE) => 0,
                        (4, _) => 3,
                        _ => 0,
                    };
                }
            }
        });
        let q = purrminal_remote::parse_quick(&format!("telnet://127.0.0.1:{port}")).unwrap();
        let p = q.to_profile("tester");
        assert!(matches!(p.kind, ProfileKind::Telnet(_)));
        let t = Target::for_profile(&p, &Config::default(), &no_vault()).unwrap();
        let mut s = Session::spawn_target_owned(t, GridSize { cols: 80, rows: 8 }, test_options(10)).unwrap();
        wait_for(&s, "login:");
        // Input is admitted once the transport is published; retry briefly.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let _ = s.write(b"whoami\r");
            if tests::screen_text_pub(&s.term).contains("remote: whoami") {
                break;
            }
            let _ = s.events.recv_timeout(std::time::Duration::from_millis(300));
            if tests::screen_text_pub(&s.term).contains("remote: whoami") {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "no echo: {}", tests::screen_text_pub(&s.term));
        }
        // The client answered our options: DO ECHO, DO SGA, WILL NAWS + an 80x8 NAWS report.
        let mut answered = vec![];
        while let Ok(v) = seen_rx.try_recv() {
            answered = v;
        }
        let has = |pat: &[u8]| answered.windows(pat.len()).any(|w| w == pat);
        assert!(has(&[IAC, DO, ECHO]), "{answered:?}");
        assert!(has(&[IAC, DO, SGA]), "{answered:?}");
        assert!(has(&[IAC, WILL, NAWS]), "{answered:?}");
        assert!(has(&[IAC, SB, NAWS, 0, 80, 0, 8, IAC, SE]), "{answered:?}");
    }

    /// Serial end to end over a socat pty pair: quick-connect `path@baud`,
    /// device → terminal and terminal → device.
    #[test]
    fn serial_quick_connect_live_over_socat() {
        use std::io::{Read, Write};
        use std::process::{Command, Stdio};
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        let Ok(mut socat) = Command::new("socat")
            .arg(format!("pty,raw,echo=0,link={}", a.display()))
            .arg(format!("pty,raw,echo=0,link={}", b.display()))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            eprintln!("socat not installed; skipping");
            return;
        };
        struct Kill(std::process::Child);
        impl Drop for Kill {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !(a.exists() && b.exists()) {
            assert!(std::time::Instant::now() < deadline, "socat did not create ptys");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _guard = Kill(std::mem::replace(&mut socat, Command::new("true").spawn().unwrap()));
        let q = purrminal_remote::parse_quick(&format!("{}@115200", a.display())).unwrap();
        let p = q.to_profile("tester");
        assert!(matches!(p.kind, ProfileKind::Serial(_)), "{:?}", p.kind);
        let t = Target::for_profile(&p, &Config::default(), &no_vault()).unwrap();
        let mut s = Session::spawn_target_owned(t, GridSize { cols: 80, rows: 6 }, test_options(10)).unwrap();
        let mut dev = std::fs::OpenOptions::new().read(true).write(true).open(&b).unwrap();
        // Device → terminal (repeat until the session has opened its end).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !tests::screen_text_pub(&s.term).contains("U-Boot ready") {
            dev.write_all(b"U-Boot ready\r\n").unwrap();
            let _ = s.events.recv_timeout(std::time::Duration::from_millis(300));
            assert!(std::time::Instant::now() < deadline, "device text not shown: {}", tests::screen_text_pub(&s.term));
        }
        // Terminal → device.
        let (tx, rx) = std::sync::mpsc::channel();
        let mut reader = dev.try_clone().unwrap();
        std::thread::spawn(move || {
            let mut got = vec![];
            let mut buf = [0u8; 64];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                got.extend_from_slice(&buf[..n]);
                if got.windows(9).any(|w| w == b"printenv\r") {
                    let _ = tx.send(got);
                    return;
                }
            }
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let _ = s.write(b"printenv\r");
            if rx.recv_timeout(std::time::Duration::from_millis(500)).is_ok() {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "device never received input");
        }
    }
}

#[cfg(test)]
mod input_provenance_tests {
    use super::*;
    use std::{io, time::Duration};

    #[derive(Debug, Eq, PartialEq)]
    enum Call { Input(Vec<u8>), Flush, Reply(Vec<u8>), Paste(String) }
    type Trace = Arc<Mutex<Vec<Call>>>;

    struct Writer(Trace);
    impl Write for Writer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().push(Call::Input(bytes.to_vec()));
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            self.0.lock().unwrap().push(Call::Flush);
            Ok(())
        }
    }

    struct Control(Trace, bool);
    impl SessionControl for Control {
        fn resize(&self, _: u16, _: u16) {}
        fn close(&self) {}
        fn is_closed(&self) -> bool { false }
        fn wait_closed(&self, _: Duration) -> bool { false }
        fn write_protocol_reply(&self, bytes: &[u8]) -> Option<io::Result<()>> {
            self.1.then(|| {
                self.0.lock().unwrap().push(Call::Reply(bytes.to_vec()));
                if bytes == b"partial" { Err(io::ErrorKind::BrokenPipe.into()) } else { Ok(()) }
            })
        }
        fn write_readline_paste(&self, text: &str) -> Option<io::Result<()>> {
            self.1.then(|| {
                self.0.lock().unwrap().push(Call::Paste(text.to_owned()));
                if text.chars().any(char::is_control) { Err(io::ErrorKind::InvalidData.into()) } else { Ok(()) }
            })
        }
    }

    fn fixture(dedicated: bool, limit: Option<usize>) -> (Session, Trace) {
        let trace = Trace::default();
        let size = GridSize { cols: 80, rows: 24 };
        let (term, _, events) = new_term(size, test_options(1));
        let writer = WriterSlot { writer: Some(Box::new(Writer(trace.clone()))), input_limit: limit };
        let control = Arc::new(Control(trace.clone(), dedicated));
        (Session {
            term, events, writer: Arc::new(Mutex::new(writer)),
            resizer: Arc::new(Mutex::new(Some(Resizer::Remote(control)))), owner: Owner::Remote,
            size: Arc::new(Mutex::new(size)), child_pid: None,
            #[cfg(target_os = "linux")] child_proc: None,
        }, trace)
    }

    #[test]
    fn reply_identity_not_byte_content_selects_the_local_editor_bypass() {
        let (mut pane, trace) = fixture(true, None);
        let same = b"\x1b[3;17R";
        assert_eq!(pane.write(same), InputAdmission::Accepted);
        assert_eq!(pane.write_protocol_reply(same), InputAdmission::Accepted);
        assert_eq!(pane.write_protocol_reply(b"partial"), InputAdmission::Closed);
        assert_eq!(*trace.lock().unwrap(), [
            Call::Input(same.to_vec()), Call::Flush, Call::Reply(same.to_vec()), Call::Reply(b"partial".to_vec()),
        ], "never replay a partial reply as a key, and never send a key through the bypass");
    }

    #[test]
    fn claimed_clipboard_text_is_not_wrapped_normalized_or_retried_and_pending_text_is_not_replayed() {
        let (mut pane, trace) = fixture(true, None);
        let rejected = "first\r\n\x1b[201~second";
        pane.try_readline_paste("汉é").unwrap().unwrap();
        assert_eq!(pane.try_readline_paste(rejected).unwrap().unwrap_err().kind(), io::ErrorKind::InvalidData);
        *pane.resizer.lock().unwrap() = Some(Resizer::Connecting);
        assert_eq!(pane.try_readline_paste("\n").unwrap().unwrap_err().kind(), io::ErrorKind::NotConnected);
        assert_eq!(pane.write_protocol_reply(b"late"), InputAdmission::Closed);
        assert_eq!(*trace.lock().unwrap(), [Call::Paste("汉é".into()), Call::Paste(rejected.into())]);
    }

    #[test]
    fn unclaimed_replies_keep_stream_flush_and_bounded_packet_semantics() {
        for limit in [None, Some(4096)] {
            let (mut pane, trace) = fixture(false, limit);
            let reply = b"\x1b[0n";
            assert!(pane.try_readline_paste("keep\r\nme").is_none());
            assert_eq!(pane.write_protocol_reply(reply), InputAdmission::Accepted);
            let mut expected = vec![Call::Input(reply.to_vec())];
            if limit.is_none() { expected.push(Call::Flush); }
            assert_eq!(*trace.lock().unwrap(), expected);
        }
    }
}

#[cfg(test)]
mod remote_lifecycle_tests {
    use super::*;
    use std::io;
    use std::time::Duration;

    const WAIT: Duration = Duration::from_secs(5);
    const INITIAL: GridSize = GridSize { cols: 80, rows: 24 };
    const RESIZED: GridSize = GridSize { cols: 103, rows: 31 };

    #[test]
    fn readline_view_is_installed_before_input_and_visibility_changes_wake_without_output() {
        type Redraw = Arc<dyn Fn() + Send + Sync>;
        struct Draft {
            callback: flume::Sender<Redraw>,
            registration_gate: flume::Receiver<()>,
            visible: Mutex<Option<String>>,
            closed: flume::Sender<()>,
        }
        impl SessionControl for Draft {
            fn resize(&self, _: u16, _: u16) {}
            fn close(&self) { let _ = self.closed.send(()); }
            fn is_closed(&self) -> bool { false }
            fn wait_closed(&self, _: Duration) -> bool { false }
            fn use_readline_draft_view(&self, notify: Redraw) {
                let _ = self.callback.send(notify);
                self.registration_gate.recv_timeout(WAIT).unwrap();
            }
            fn readline_draft(&self) -> Option<String> { self.visible.lock().unwrap().clone() }
        }
        let (callback, installed) = flume::bounded(1);
        let (publish, registration_gate) = flume::bounded(1);
        let (closed, closed_rx) = flume::unbounded();
        let (trace, _) = flume::unbounded();
        let control = Arc::new(Draft { callback, registration_gate, visible: Mutex::new(None), closed });
        let transport = control.clone();
        let mut pane = Session::spawn_remote("owned draft fixture".into(), Box::new(move || Ok(SessionParts {
            reader: Box::new(Reader { trace, closed: closed_rx }),
            writer: Box::new(io::sink()), control: transport,
        })), INITIAL, test_options(10));
        let redraw = installed.recv_timeout(WAIT).unwrap();
        assert!(pane.writer.lock().unwrap().writer.is_none());
        assert_eq!(pane.readline_draft(), None);
        assert!(matches!(pane.events.recv_timeout(WAIT), Ok(SessionEvent::Wakeup))); // connecting banner
        publish.send(()).unwrap();
        assert!(matches!(pane.events.recv_timeout(WAIT), Ok(SessionEvent::RemoteStart(RemoteStart::Connected))));
        let revision = pane.term.lock().unwrap().content_revision();
        for visible in [Some("synthetic"), None, Some(""), Some("新")] {
            *control.visible.lock().unwrap() = visible.map(str::to_owned);
            redraw();
            assert!(matches!(pane.events.recv_timeout(WAIT), Ok(SessionEvent::ReadlineDraftChanged)));
            assert_eq!(pane.readline_draft(), visible.filter(|s| !s.is_empty()).map(|s| (s.to_owned(), s.len())));
            assert_eq!(pane.term.lock().unwrap().content_revision(), revision);
        }
        pane.retire_after_eof();
        assert_eq!(pane.readline_draft(), None);
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Trace {
        Resize(u16, u16),
        Read,
        Close,
        ReaderDropped,
    }

    struct Control {
        trace: flume::Sender<Trace>,
        closed: flume::Sender<()>,
        closed_rx: flume::Receiver<()>,
        first_resize_gate: Mutex<Option<flume::Receiver<()>>>,
    }

    impl SessionControl for Control {
        fn resize(&self, cols: u16, rows: u16) {
            let _ = self.trace.send(Trace::Resize(cols, rows));
            if let Some(gate) = self.first_resize_gate.lock().unwrap().take() {
                let _ = gate.recv_timeout(WAIT);
            }
        }

        fn close(&self) {
            let _ = self.trace.send(Trace::Close);
            let _ = self.closed.send(());
        }

        fn is_closed(&self) -> bool {
            !self.closed_rx.is_empty()
        }

        fn wait_closed(&self, timeout: Duration) -> bool {
            self.closed_rx.recv_timeout(timeout).is_ok()
        }
    }

    struct Reader {
        trace: flume::Sender<Trace>,
        closed: flume::Receiver<()>,
    }

    impl Read for Reader {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            let _ = self.trace.send(Trace::Read);
            let _ = self.closed.recv_timeout(WAIT);
            Ok(0)
        }
    }

    impl Drop for Reader {
        fn drop(&mut self) {
            let _ = self.trace.send(Trace::ReaderDropped);
        }
    }

    fn pending(
        first_resize_gate: Option<flume::Receiver<()>>,
    ) -> (Session, flume::Sender<()>, flume::Receiver<Trace>) {
        let (trace, observed) = flume::unbounded();
        let (allow, wait) = flume::bounded(1);
        let (ready, started) = flume::bounded(1);
        let (closed, closed_rx) = flume::unbounded();
        let connect = Box::new(move || {
            ready.send(()).unwrap();
            wait.recv_timeout(WAIT).map_err(|e| e.to_string())?;
            Ok(SessionParts {
                reader: Box::new(Reader { trace: trace.clone(), closed: closed_rx.clone() }),
                writer: Box::new(io::sink()),
                control: Arc::new(Control {
                    trace,
                    closed,
                    closed_rx,
                    first_resize_gate: Mutex::new(first_resize_gate),
                }),
            })
        });
        let session = Session::spawn_remote("fake connection".into(), connect, INITIAL, test_options(10));
        started.recv_timeout(WAIT).unwrap();
        (session, allow, observed)
    }

    #[test]
    fn packet_admission_never_waits_for_flush_and_reports_refusal_without_retry() {
        struct Probe(flume::Sender<Vec<u8>>);
        impl Write for Probe {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.send(bytes.to_vec()).unwrap();
                match bytes {
                    b"full" => Err(io::ErrorKind::WouldBlock.into()),
                    b"large" => Err(io::ErrorKind::InvalidInput.into()),
                    b"closed" => Err(io::ErrorKind::BrokenPipe.into()),
                    _ => Ok(bytes.len()),
                }
            }
            fn flush(&mut self) -> io::Result<()> {
                self.0.send(b"flush".to_vec()).unwrap();
                Ok(())
            }
        }

        let (writes, seen) = flume::unbounded();
        let mut slot = WriterSlot { writer: Some(Box::new(Probe(writes))), input_limit: Some(1024) };
        use InputAdmission::{Accepted, Closed, Full, TooLarge};
        for (packet, expected) in [
            (&b"\x1b[A"[..], Accepted), (b"full", Full), (b"large", TooLarge), (b"closed", Closed),
        ] {
            assert_eq!(slot.submit(packet), expected);
            assert_eq!(seen.try_recv().unwrap(), packet);
            assert!(seen.is_empty(), "no retries and no flush on the caller");
        }
        slot.input_limit = None;
        assert_eq!(slot.submit(b"key"), Accepted);
        assert_eq!(seen.try_recv().unwrap(), b"key");
        assert_eq!(seen.try_recv().unwrap(), b"flush", "legacy streams still flush");
    }

    #[test]
    fn pending_serial_never_replays_and_delivery_failure_precedes_exit() {
        struct Gate;
        impl SessionControl for Gate {
            fn resize(&self, _: u16, _: u16) {}
            fn close(&self) {}
            fn is_closed(&self) -> bool { true }
            fn wait_closed(&self, _: Duration) -> bool { true }
            fn input_limit(&self) -> Option<usize> { Some(128) }
            fn input_failed(&self) -> bool { true }
        }

        let (ready, gate) = flume::bounded(1);
        let (finish, wait) = flume::bounded(1);
        let (trace, seen) = flume::unbounded();
        let connect = Box::new(move || {
            gate.recv_timeout(WAIT).unwrap();
            Ok(SessionParts {
                reader: Box::new(Reader { trace, closed: wait }),
                writer: Box::new(io::sink()),
                control: Arc::new(Gate),
            })
        });
        let mut pane = Session::spawn_remote_with_limit(
            "offline fixture".into(), connect, INITIAL, test_options(1), Some(128),
        );
        assert_eq!(pane.max_input_bytes(), Some(128));
        assert_eq!(pane.write(b"before connection"), InputAdmission::Closed);
        assert!(!pane.reports_protocol_focus());
        ready.send(()).unwrap();
        assert!(matches!(pane.events.recv_timeout(WAIT), Ok(SessionEvent::Wakeup)));
        assert!(matches!(pane.events.recv_timeout(WAIT), Ok(SessionEvent::RemoteStart(RemoteStart::Connected))));
        assert_eq!(seen.recv_timeout(WAIT), Ok(Trace::Read));
        assert_eq!(pane.write(b"packet"), InputAdmission::Accepted);
        finish.send(()).unwrap();
        assert!(matches!(pane.events.recv_timeout(WAIT), Ok(SessionEvent::InputFailed)));
        assert!(matches!(pane.events.recv_timeout(WAIT), Ok(SessionEvent::Exited)));
    }

    #[test]
    fn dropping_pending_pane_closes_late_transport_without_using_it() {
        let (pane, allow, trace) = pending(None);
        let events = pane.events.clone();
        drop(pane);
        allow.send(()).unwrap();

        assert_eq!(trace.recv_timeout(WAIT), Ok(Trace::Close));
        assert_eq!(trace.recv_timeout(WAIT), Ok(Trace::ReaderDropped));
        assert_eq!(trace.recv_timeout(WAIT), Err(flume::RecvTimeoutError::Disconnected));
        assert!(events.try_iter().all(|ev| !matches!(ev, SessionEvent::RemoteStart(_))));
    }

    #[test]
    fn pane_can_close_while_initial_resize_is_waiting() {
        let (finish_resize, resize_gate) = flume::bounded(1);
        let (pane, allow, trace) = pending(Some(resize_gate));
        allow.send(()).unwrap();
        assert_eq!(trace.recv_timeout(WAIT), Ok(Trace::Resize(80, 24)));

        let (dropped, done) = flume::bounded(1);
        let closer = std::thread::spawn(move || {
            drop(pane);
            let _ = dropped.send(());
        });
        let drop_before_resize_finishes = done.recv_timeout(Duration::from_secs(2));
        let _ = finish_resize.send(());
        closer.join().unwrap();

        assert_eq!(drop_before_resize_finishes, Ok(()));
        assert_eq!(trace.recv_timeout(WAIT), Ok(Trace::Close));
        assert_eq!(trace.recv_timeout(WAIT), Ok(Trace::ReaderDropped));
        assert_eq!(trace.recv_timeout(WAIT), Err(flume::RecvTimeoutError::Disconnected));
    }

    #[test]
    fn ready_is_not_published_until_transport_installation() {
        let (finish_resize, resize_gate) = flume::bounded(1);
        let (pane, allow, trace) = pending(Some(resize_gate));
        allow.send(()).unwrap();
        assert_eq!(trace.recv_timeout(WAIT), Ok(Trace::Resize(80, 24)));
        assert!(pane.events.try_iter().all(|ev| !matches!(ev, SessionEvent::RemoteStart(_))));
        assert!(pane.writer.lock().unwrap().writer.is_none());

        finish_resize.send(()).unwrap();
        let ev = pane.events.recv_timeout(WAIT).unwrap();
        assert!(matches!(ev, SessionEvent::RemoteStart(RemoteStart::Connected)));
        assert!(pane.writer.lock().unwrap().writer.is_some());
        assert!(matches!(pane.resizer.lock().unwrap().as_ref(), Some(Resizer::Remote(_))));
        drop(pane);
    }

    #[test]
    fn failed_connector_has_only_a_failure_result_and_keeps_terminal_message() {
        let pane = Session::spawn_remote(
            "fake failure".into(), Box::new(|| Err("fixture refused".into())), INITIAL, test_options(10),
        );
        assert!(matches!(pane.events.recv_timeout(WAIT), Ok(SessionEvent::Wakeup)));
        assert!(matches!(pane.events.recv_timeout(WAIT), Ok(SessionEvent::Wakeup)));
        assert!(matches!(pane.events.recv_timeout(WAIT), Ok(SessionEvent::RemoteStart(RemoteStart::Failed))));
        // The term retains a sender, but this connector never installs a
        // writer or sends a fabricated success/exit after reporting failure.
        assert!(pane.events.try_recv().is_err());
        assert!(pane.writer.lock().unwrap().writer.is_none());
        assert!(tests::screen_text_pub(&pane.term).contains("fixture refused"));
    }

    #[test]
    fn retaining_an_ended_session_releases_the_controller_once() {
        let (trace, observed) = flume::unbounded();
        let (closed, closed_rx) = flume::unbounded();
        let connect = Box::new(move || Ok(SessionParts {
            reader: Box::new(io::Cursor::new(b"Final output".to_vec())),
            writer: Box::new(io::sink()),
            control: Arc::new(Control {
                trace,
                closed,
                closed_rx,
                first_resize_gate: Mutex::new(None),
            }),
        }));
        let mut session = Session::spawn_remote("fake EOF".into(), connect, INITIAL, test_options(10));
        let mut saw_ready = false;
        loop {
            match session.events.recv_timeout(WAIT).unwrap() {
                SessionEvent::RemoteStart(RemoteStart::Connected) => {
                    assert!(!saw_ready);
                    saw_ready = true;
                }
                SessionEvent::Exited => break,
                _ => {}
            }
        }
        assert!(saw_ready, "even an immediate EOF follows the installed result");
        assert_eq!(observed.recv_timeout(WAIT), Ok(Trace::Resize(80, 24)));
        let term = session.term.clone();
        let baseline: String = (0..12).map(|col| {
            term.lock().unwrap().grid()[alacritty_terminal::index::Line(1)]
                [alacritty_terminal::index::Column(col)].c
        }).collect();
        assert_eq!(baseline, "Final output");
        session.retire_after_eof();
        assert!(session.writer.lock().unwrap().writer.is_none());
        assert!(session.resizer.lock().unwrap().is_none());
        session.write(b"ignored");
        session.resize(RESIZED, 8, 16);
        session.retire_after_eof();
        drop(session);
        assert_eq!(observed.recv_timeout(WAIT), Ok(Trace::Close));
        assert_eq!(observed.recv_timeout(WAIT), Err(flume::RecvTimeoutError::Disconnected));
    }

    #[test]
    fn live_pane_keeps_latest_size_and_closes_transport_once() {
        let (mut pane, allow, trace) = pending(None);
        pane.resize(RESIZED, 8, 16);
        allow.send(()).unwrap();
        assert_eq!(trace.recv_timeout(WAIT), Ok(Trace::Resize(103, 31)));
        assert_eq!(trace.recv_timeout(WAIT), Ok(Trace::Read));

        // A resize after publication takes the same control path as other live panes.
        pane.resize(INITIAL, 8, 16);
        assert_eq!(trace.recv_timeout(WAIT), Ok(Trace::Resize(80, 24)));
        drop(pane);
        assert_eq!(trace.recv_timeout(WAIT), Ok(Trace::Close));
        assert_eq!(trace.recv_timeout(WAIT), Ok(Trace::ReaderDropped));
        assert_eq!(trace.recv_timeout(WAIT), Err(flume::RecvTimeoutError::Disconnected));
    }
}
