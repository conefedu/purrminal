use crate::forward::{ActiveForward, Forwards, PortForward, RemoteMap};
use crate::handler::ClientHandler;
use crate::hostkeys::Verdict;
use crate::proxy::{self, BoxedIo};
use crate::{auth, SshConfig, SshError};
use russh::client::{self, Handle};
use russh::{ChannelMsg, Disconnect};
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::mpsc as std_mpsc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

enum Cmd {
    Input(Vec<u8>),
    Resize(u16, u16),
    Eof,
    Close,
}

#[derive(Default)]
struct State {
    exit_status: Option<u32>,
    exit_signal: Option<String>,
    closed: bool,
}

/// Before a session is published there is no consumer for channel output.
/// Limit the combined stdout/stderr captured across all startup requests.
const STARTUP_OUTPUT_LIMIT: usize = 1024 * 1024;

#[derive(Default)]
struct Startup {
    output: Vec<u8>,
    state: State,
}

impl Startup {
    fn push_output(&mut self, bytes: &[u8]) -> Result<(), SshError> {
        if bytes.len() > STARTUP_OUTPUT_LIMIT - self.output.len() {
            return Err(SshError::Protocol(russh::Error::IO(io::Error::new(
                io::ErrorKind::InvalidData,
                "SSH channel output exceeded 1 MiB before session startup was accepted",
            ))));
        }
        self.output.extend_from_slice(bytes);
        Ok(())
    }

    /// A request reply is interleaved with ordinary channel messages. Do
    /// not lose the first prompt, stderr or a fast command's exit status.
    async fn expect_reply(
        &mut self,
        read: &mut russh::ChannelReadHalf,
        what: &'static str,
    ) -> Result<(), SshError> {
        loop {
            match read.wait().await {
                Some(ChannelMsg::Success) => return Ok(()),
                Some(ChannelMsg::Failure) => return Err(SshError::Refused(what)),
                Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                    self.push_output(&data)?;
                }
                Some(ChannelMsg::ExitStatus { exit_status }) => {
                    self.state.exit_status = Some(exit_status);
                }
                Some(ChannelMsg::ExitSignal { signal_name, .. }) => {
                    self.state.exit_signal = Some(format!("{signal_name:?}"));
                }
                Some(ChannelMsg::Close) | None => {
                    return Err(SshError::Protocol(russh::Error::Disconnect));
                }
                Some(_) => {}
            }
        }
    }
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    cv: Condvar,
    negotiated: Mutex<Option<crate::Negotiated>>,
    bytes_in: AtomicU64,
    bytes_out: AtomicU64,
}

/// A live session. Split it with [`SshSession::into_parts`] or use the
/// accessors; the background task keeps running until the channel closes
/// or [`SshControl::close`] is called.
pub struct SshSession {
    reader: Option<SshReader>,
    writer: SshWriter,
    control: SshControl,
    /// `(algorithm, SHA256 fingerprint)` of the server's host key.
    pub server_key: Option<(String, String)>,
    /// Pre-auth banner, if the server sent one.
    pub banner: Option<String>,
    /// Port forwards set up at connect time (from [`SshConfig::forwards`]).
    pub forwards: Vec<ActiveForward>,
    /// Forwards that could not be set up (the session itself still works).
    pub forward_errors: Vec<String>,
}

impl SshSession {
    /// The output stream; can be taken once.
    pub fn take_reader(&mut self) -> Option<SshReader> {
        self.reader.take()
    }
    pub fn writer(&self) -> SshWriter {
        self.writer.clone()
    }
    pub fn control(&self) -> SshControl {
        self.control.clone()
    }
    /// PTY-style split: boxed reader/writer plus a control handle.
    pub fn into_parts(
        mut self,
    ) -> (
        Box<dyn io::Read + Send>,
        Box<dyn io::Write + Send>,
        SshControl,
    ) {
        let r = self.reader.take().expect("reader already taken");
        (Box::new(r), Box::new(self.writer), self.control)
    }
    /// The same split in the shape shared with serial/telnet sessions.
    pub fn into_session_parts(self) -> purrminal_session::SessionParts {
        let (reader, writer, control) = self.into_parts();
        purrminal_session::SessionParts {
            reader,
            writer,
            control: Arc::new(control),
        }
    }
}

/// Blocking reader of everything the remote side prints (stdout and
/// stderr, interleaved like a PTY). Returns `Ok(0)` once the channel closes.
pub struct SshReader {
    rx: std_mpsc::Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
}

impl io::Read for SshReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while self.pos >= self.buf.len() {
            match self.rx.recv() {
                Ok(chunk) => {
                    self.buf = chunk;
                    self.pos = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

impl SshReader {
    /// Non-blocking poll for one chunk (`None` if nothing is ready yet or
    /// the stream ended; see [`SshControl::is_closed`]).
    pub fn try_recv(&mut self) -> Option<Vec<u8>> {
        if self.pos < self.buf.len() {
            let v = self.buf[self.pos..].to_vec();
            self.pos = self.buf.len();
            return Some(v);
        }
        self.rx.try_recv().ok()
    }
}

/// Sends keyboard input. Cheap to clone; writes never block.
#[derive(Clone)]
pub struct SshWriter {
    tx: mpsc::UnboundedSender<Cmd>,
}

impl io::Write for SshWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tx
            .send(Cmd::Input(buf.to_vec()))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "ssh channel closed"))?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone)]
pub struct SshControl {
    tx: mpsc::UnboundedSender<Cmd>,
    shared: Arc<Shared>,
    forwards: Arc<Forwards>,
}

impl SshControl {
    /// Sends a window-change request (cols × rows).
    pub fn resize(&self, cols: u16, rows: u16) {
        let _ = self.tx.send(Cmd::Resize(cols, rows));
    }
    /// Half-closes our side (like Ctrl-D on a pipe).
    pub fn send_eof(&self) {
        let _ = self.tx.send(Cmd::Eof);
    }
    /// Closes the channel and disconnects.
    pub fn close(&self) {
        let _ = self.tx.send(Cmd::Close);
    }
    pub fn is_closed(&self) -> bool {
        self.shared.state.lock().unwrap().closed
    }
    pub fn exit_status(&self) -> Option<u32> {
        self.shared.state.lock().unwrap().exit_status
    }
    pub fn exit_signal(&self) -> Option<String> {
        self.shared.state.lock().unwrap().exit_signal.clone()
    }
    /// Blocks until the session ends or `timeout` passes; returns whether it ended.
    pub fn wait_closed(&self, timeout: Duration) -> bool {
        let g = self.shared.state.lock().unwrap();
        let (g, _) = self
            .shared
            .cv
            .wait_timeout_while(g, timeout, |s| !s.closed)
            .unwrap();
        g.closed
    }

    /// Algorithms agreed for this connection (kex, cipher, MAC, host key).
    pub fn negotiated(&self) -> Option<crate::Negotiated> {
        self.shared.negotiated.lock().unwrap().clone()
    }

    /// Shell-channel payload bytes `(received, sent)` so far.
    pub fn traffic(&self) -> (u64, u64) {
        (self.shared.bytes_in.load(Ordering::Relaxed), self.shared.bytes_out.load(Ordering::Relaxed))
    }

    /// Round trip of an SSH-level ping (a global request the server must answer).
    pub async fn ping_async(&self) -> Result<Duration, SshError> {
        let h = self.forwards.handle.clone();
        on_runtime(async move {
            let t = std::time::Instant::now();
            h.send_ping().await?;
            Ok(t.elapsed())
        })
        .await
    }

    /// Opens a new session channel on the same connection and starts
    /// `subsystem` on it (e.g. `"sftp"`), returning the raw byte stream.
    /// Tasks driving the stream live on [`crate::runtime()`].
    pub async fn open_subsystem_async(&self, subsystem: &str) -> Result<BoxedIo, SshError> {
        let h = self.forwards.handle.clone();
        let name = subsystem.to_string();
        on_runtime(async move {
            let mut ch = h.channel_open_session().await?;
            ch.request_subsystem(true, name.as_str()).await?;
            loop {
                match ch.wait().await {
                    Some(ChannelMsg::Success) => break,
                    Some(ChannelMsg::Failure) | Some(ChannelMsg::Close) | None => {
                        return Err(SshError::Refused("subsystem"))
                    }
                    Some(_) => continue,
                }
            }
            Ok(Box::new(ch.into_stream()) as BoxedIo)
        })
        .await
    }

    /// Runs `command` on the same connection without a PTY and returns its
    /// stdout and exit status (for small helpers such as `realpath`).
    pub async fn exec_async(&self, command: &str) -> Result<(Vec<u8>, Option<u32>), SshError> {
        let h = self.forwards.handle.clone();
        let cmd = command.to_string();
        on_runtime(async move {
            let mut ch = h.channel_open_session().await?;
            ch.exec(true, cmd.as_bytes()).await?;
            let mut out = vec![];
            let mut status = None;
            while let Some(msg) = ch.wait().await {
                match msg {
                    ChannelMsg::Data { data } => out.extend_from_slice(&data),
                    ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
                    ChannelMsg::Failure => return Err(SshError::Refused("exec")),
                    ChannelMsg::Close => break,
                    _ => {}
                }
            }
            Ok((out, status))
        })
        .await
    }

    /// Active port forwards.
    pub fn forwards(&self) -> Vec<ActiveForward> {
        self.forwards.list()
    }
    /// Adds a port forward to the live connection.
    pub async fn add_forward_async(&self, f: PortForward) -> Result<ActiveForward, SshError> {
        let fw = self.forwards.clone();
        on_runtime(async move { fw.add(f).await }).await
    }
    /// Stops a port forward; returns whether it existed.
    pub async fn remove_forward_async(&self, id: u64) -> bool {
        let fw = self.forwards.clone();
        on_runtime(async move { Ok(fw.remove(id).await) })
            .await
            .unwrap_or(false)
    }
    /// Blocking [`Self::add_forward_async`]; don't call from async code.
    pub fn add_forward(&self, f: PortForward) -> Result<ActiveForward, SshError> {
        let fw = self.forwards.clone();
        block_on_runtime(async move { fw.add(f).await })
    }
    /// Blocking [`Self::remove_forward_async`]; don't call from async code.
    pub fn remove_forward(&self, id: u64) -> bool {
        let fw = self.forwards.clone();
        block_on_runtime(async move { Ok(fw.remove(id).await) }).unwrap_or(false)
    }
}

fn block_on_runtime<T: Send + 'static>(
    fut: impl Future<Output = Result<T, SshError>> + Send + 'static,
) -> Result<T, SshError> {
    let (tx, rx) = std_mpsc::channel();
    crate::runtime().spawn(async move {
        let _ = tx.send(fut.await);
    });
    rx.recv()
        .unwrap_or_else(|_| Err(SshError::Protocol(russh::Error::Disconnect)))
}

impl purrminal_session::SessionControl for SshControl {
    fn resize(&self, cols: u16, rows: u16) {
        SshControl::resize(self, cols, rows)
    }
    fn close(&self) {
        SshControl::close(self)
    }
    fn is_closed(&self) -> bool {
        SshControl::is_closed(self)
    }
    fn wait_closed(&self, timeout: Duration) -> bool {
        SshControl::wait_closed(self, timeout)
    }
    fn exit_status(&self) -> Option<u32> {
        SshControl::exit_status(self)
    }
}

fn verdict_error(cfg: &SshConfig, v: Option<Verdict>) -> Option<SshError> {
    let host = format!("{}:{}", cfg.host, cfg.port);
    Some(match v? {
        Verdict::Accepted => return None,
        Verdict::Unknown(fingerprint) => SshError::UnknownHostKey { host, fingerprint },
        Verdict::Changed { line, fingerprint } => SshError::HostKeyChanged {
            host,
            line,
            fingerprint,
        },
        Verdict::Rejected => SshError::HostKeyRejected { host },
        Verdict::Error(e) => SshError::KnownHosts(russh::keys::Error::IO(io::Error::other(e))),
    })
}

/// An authenticated connection plus the jump connections under it.
pub(crate) struct Connected {
    pub handle: Handle<ClientHandler>,
    /// Outermost first; must outlive `handle`.
    pub jumps: Vec<Handle<ClientHandler>>,
    pub server_key: Option<(String, String)>,
    pub banner: Option<String>,
    pub remote_map: RemoteMap,
    pub negotiated: Option<crate::Negotiated>,
}

/// Opens the transport (jump host / proxy / direct), does the handshake,
/// host-key check and authentication. Recursive for jump chains.
pub(crate) fn connect_authenticated(
    cfg: SshConfig,
) -> Pin<Box<dyn Future<Output = Result<Connected, SshError>> + Send>> {
    Box::pin(async move {
        if matches!(&cfg.host_key_policy, crate::HostKeyPolicy::Unconfigured) {
            return Err(SshError::MissingKnownHostsPath);
        }
        let addr = format!("{}:{}", cfg.host, cfg.port);
        let mut jumps = vec![];
        let io: BoxedIo = if let Some(j) = &cfg.jump {
            let via = format!("{}@{}:{}", j.user, j.host, j.port);
            let jc = connect_authenticated((**j).clone())
                .await
                .map_err(|e| SshError::Jump {
                    via: via.clone(),
                    source: Box::new(e),
                })?;
            let ch = jc
                .handle
                .channel_open_direct_tcpip(cfg.host.clone(), cfg.port as u32, "127.0.0.1", 0)
                .await
                .map_err(|e| SshError::Jump {
                    via: via.clone(),
                    source: Box::new(SshError::Forward(format!(
                        "cannot reach {addr} from the jump host: {e}"
                    ))),
                })?;
            cfg.report(crate::ConnectStep::Transport { host: cfg.host.clone(), port: cfg.port });
            jumps = jc.jumps;
            jumps.push(jc.handle);
            Box::new(ch.into_stream())
        } else {
            cfg.report(crate::ConnectStep::Transport { host: cfg.host.clone(), port: cfg.port });
            tokio::time::timeout(
                cfg.connect_timeout,
                proxy::open(&cfg.transport, &cfg.host, cfg.port, &cfg.proxy_env_remove),
            )
            .await
            .map_err(|_| SshError::Timeout(addr.clone()))?
            .map_err(|source| SshError::Connect {
                addr: addr.clone(),
                source,
            })?
        };

        let verdict = Arc::new(Mutex::new(None));
        let server_key = Arc::new(Mutex::new(None));
        let banner = Arc::new(Mutex::new(None));
        let remote_map: RemoteMap = Default::default();
        let negotiated = Arc::new(Mutex::new(None));
        let agent_sock = cfg
            .agent_socket
            .clone()
            .or_else(|| std::env::var_os("SSH_AUTH_SOCK").map(Into::into));
        let handler = ClientHandler {
            host: cfg.host.clone(),
            port: cfg.port,
            policy: cfg.host_key_policy.clone(),
            verdict: verdict.clone(),
            server_key: server_key.clone(),
            banner: banner.clone(),
            agent_forward_to: if cfg.agent_forward {
                agent_sock.clone()
            } else {
                None
            },
            remote_forwards: remote_map.clone(),
            negotiated: negotiated.clone(),
        };
        let mut rc = client::Config::default();
        if !cfg.keepalive_interval.is_zero() {
            rc.keepalive_interval = Some(cfg.keepalive_interval);
            rc.keepalive_max = cfg.keepalive_max;
        }
        rc.nodelay = true;
        cfg.report(crate::ConnectStep::Handshake { host: cfg.host.clone() });
        let handshake = tokio::time::timeout(
            cfg.connect_timeout,
            client::connect_stream(Arc::new(rc), io, handler),
        );
        let mut handle: Handle<ClientHandler> = match handshake.await {
            Err(_) => return Err(SshError::Timeout(addr)),
            Ok(Ok(h)) => h,
            Ok(Err(e)) => {
                return Err(verdict_error(&cfg, verdict.lock().unwrap().take())
                    .unwrap_or(SshError::Protocol(e)))
            }
        };
        if let Some(e) = verdict_error(&cfg, verdict.lock().unwrap().take()) {
            return Err(e);
        }
        cfg.report(crate::ConnectStep::Authenticating {
            host: cfg.host.clone(),
            methods: cfg.auth.iter().map(|m| m.label()).collect(),
        });
        auth::authenticate(&mut handle, &cfg.user, &cfg.auth, agent_sock.as_deref()).await?;
        let server_key = server_key.lock().unwrap().clone();
        let banner = banner.lock().unwrap().clone();
        let negotiated = negotiated.lock().unwrap().clone();
        Ok(Connected {
            handle,
            jumps,
            server_key,
            banner,
            remote_map,
            negotiated,
        })
    })
}

/// Runs `fut` on the crate runtime (so spawned tasks outlive the caller's
/// executor) and awaits it from wherever we are.
pub(crate) async fn on_runtime<T: Send + 'static>(
    fut: impl Future<Output = Result<T, SshError>> + Send + 'static,
) -> Result<T, SshError> {
    match tokio::runtime::Handle::try_current() {
        Ok(h) if h.id() == crate::runtime().handle().id() => fut.await,
        _ => crate::runtime()
            .spawn(fut)
            .await
            .map_err(|e| SshError::Protocol(russh::Error::IO(io::Error::other(e))))?,
    }
}

pub(crate) async fn connect(cfg: SshConfig) -> Result<SshSession, SshError> {
    on_runtime(connect_inner(cfg)).await
}

async fn connect_inner(cfg: SshConfig) -> Result<SshSession, SshError> {
    {
        let Connected {
            handle,
            jumps,
            server_key,
            banner,
            remote_map,
            negotiated,
            ..
        } = connect_authenticated(cfg.clone()).await?;
        let handle = Arc::new(handle);
        let forwards = Arc::new(Forwards::new(handle.clone(), remote_map));
        let mut forward_errors = vec![];
        for f in &cfg.forwards {
            if let Err(e) = forwards.add(f.clone()).await {
                log::warn!("{e}");
                forward_errors.push(e.to_string());
            }
        }
        cfg.report(crate::ConnectStep::OpeningShell);
        let channel = handle.channel_open_session().await?;
        let (mut read, write) = channel.split();
        let mut startup = Startup::default();
        if cfg.agent_forward {
            write.agent_forward(true).await?;
            match startup.expect_reply(&mut read, "agent forwarding").await {
                // An explicit refusal is nonfatal. A closed channel or failed
                // startup buffer is not: no usable session can be published.
                Err(SshError::Refused(what)) => log::warn!("server refused {what}"),
                result => result?,
            }
        }
        for (k, v) in &cfg.env {
            // Servers commonly refuse env vars (AcceptEnv); not fatal.
            write.set_env(false, k.clone(), v.clone()).await?;
        }
        if cfg.pty {
            write
                .request_pty(true, &cfg.term, cfg.cols as u32, cfg.rows as u32, 0, 0, &[])
                .await?;
            startup.expect_reply(&mut read, "pty").await?;
        }
        match &cfg.command {
            Some(cmd) => write.exec(true, cmd.as_bytes()).await?,
            None => write.request_shell(true).await?,
        }
        let request = if cfg.command.is_some() { "exec" } else { "shell" };
        startup.expect_reply(&mut read, request).await?;

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<Cmd>();
        let (out_tx, out_rx) = std_mpsc::channel::<Vec<u8>>();
        let shared = Arc::new(Shared {
            state: Mutex::new(startup.state),
            negotiated: Mutex::new(negotiated),
            bytes_in: AtomicU64::new(startup.output.len() as u64),
            ..Default::default()
        });
        let task_shared = shared.clone();
        let task_forwards = forwards.clone();
        tokio::spawn(async move {
            let handle = handle; // keep the connection alive
            let task_forwards = task_forwards;
            let mut input_open = true;
            loop {
                tokio::select! {
                    cmd = cmd_rx.recv(), if input_open => match cmd {
                        Some(Cmd::Input(b)) => {
                            task_shared.bytes_out.fetch_add(b.len() as u64, Ordering::Relaxed);
                            if write.data_bytes(b).await.is_err() { break }
                        }
                        Some(Cmd::Resize(c, r)) => { let _ = write.window_change(c as u32, r as u32, 0, 0).await; }
                        Some(Cmd::Eof) => { let _ = write.eof().await; }
                        Some(Cmd::Close) => { let _ = write.close().await; break }
                        // All writers/controls dropped: keep reading output.
                        None => input_open = false,
                    },
                    msg = read.wait() => match msg {
                        Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                            task_shared.bytes_in.fetch_add(data.len() as u64, Ordering::Relaxed);
                            let _ = out_tx.send(data.to_vec());
                        }
                        Some(ChannelMsg::ExitStatus { exit_status }) => {
                            task_shared.state.lock().unwrap().exit_status = Some(exit_status);
                        }
                        Some(ChannelMsg::ExitSignal { signal_name, .. }) => {
                            task_shared.state.lock().unwrap().exit_signal = Some(format!("{signal_name:?}"));
                        }
                        Some(ChannelMsg::Close) | None => break,
                        Some(_) => {}
                    },
                }
            }
            drop(out_tx);
            task_forwards.abort_all();
            let _ = handle.disconnect(Disconnect::ByApplication, "", "en").await;
            for j in jumps.iter().rev() {
                let _ = j.disconnect(Disconnect::ByApplication, "", "en").await;
            }
            task_shared.state.lock().unwrap().closed = true;
            task_shared.cv.notify_all();
        });

        Ok(SshSession {
            reader: Some(SshReader {
                rx: out_rx,
                buf: startup.output,
                pos: 0,
            }),
            writer: SshWriter { tx: cmd_tx.clone() },
            control: SshControl {
                tx: cmd_tx,
                shared,
                forwards: forwards.clone(),
            },
            server_key,
            banner,
            forwards: forwards.list(),
            forward_errors,
        })
    }
}

#[cfg(test)]
mod startup_tests {
    use super::*;

    #[test]
    fn startup_output_limit_applies_across_chunks_and_never_silently_truncates() {
        let mut startup = Startup::default();
        startup.push_output(&vec![42; STARTUP_OUTPUT_LIMIT - 2]).unwrap();
        startup.push_output(b"ok").unwrap();
        startup.push_output(b"").unwrap();
        assert!(matches!(
            startup.push_output(b"x"),
            Err(SshError::Protocol(russh::Error::IO(e))) if e.kind() == io::ErrorKind::InvalidData
        ));
        assert_eq!(startup.output.len(), STARTUP_OUTPUT_LIMIT);
        assert!(startup.output.ends_with(b"ok"));
    }
}
