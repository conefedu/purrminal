//! Port forwarding over an established connection: local (`-L`), remote
//! (`-R`) and dynamic (`-D`, a SOCKS4/5 server on our side).

use crate::handler::ClientHandler;
use crate::proxy::{socks_accept, socks_reply};
use crate::SshError;
use russh::client::Handle;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::AbortHandle;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForwardKind {
    /// Listen locally, connect from the server to the target.
    Local,
    /// Listen on the server, connect from here to the target.
    Remote,
    /// Listen locally as a SOCKS proxy; targets chosen per connection.
    Dynamic,
}

/// One forwarding rule. Port 0 binds an ephemeral port (see
/// [`ActiveForward::bound_port`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortForward {
    pub kind: ForwardKind,
    pub bind_host: String,
    pub bind_port: u16,
    pub target_host: String,
    pub target_port: u16,
    pub description: String,
}

impl PortForward {
    pub fn local(bind_host: &str, bind_port: u16, target_host: &str, target_port: u16) -> Self {
        Self::new(
            ForwardKind::Local,
            bind_host,
            bind_port,
            target_host,
            target_port,
        )
    }
    pub fn remote(bind_host: &str, bind_port: u16, target_host: &str, target_port: u16) -> Self {
        Self::new(
            ForwardKind::Remote,
            bind_host,
            bind_port,
            target_host,
            target_port,
        )
    }
    pub fn dynamic(bind_host: &str, bind_port: u16) -> Self {
        Self::new(ForwardKind::Dynamic, bind_host, bind_port, "", 0)
    }
    fn new(kind: ForwardKind, bh: &str, bp: u16, th: &str, tp: u16) -> Self {
        Self {
            kind,
            bind_host: bh.into(),
            bind_port: bp,
            target_host: th.into(),
            target_port: tp,
            description: String::new(),
        }
    }
    pub fn from_config(f: &purrminal_config::ForwardedPort) -> Self {
        use purrminal_config::PortForwardType as T;
        let kind = match f.kind {
            T::Local => ForwardKind::Local,
            T::Remote => ForwardKind::Remote,
            T::Dynamic => ForwardKind::Dynamic,
        };
        let mut p = Self::new(kind, &f.host, f.port, &f.target_address, f.target_port);
        p.description = f.description.clone();
        p
    }
}

impl std::fmt::Display for PortForward {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.kind {
            ForwardKind::Local => write!(
                f,
                "L {}:{} → {}:{}",
                self.bind_host, self.bind_port, self.target_host, self.target_port
            ),
            ForwardKind::Remote => write!(
                f,
                "R {}:{} → {}:{}",
                self.bind_host, self.bind_port, self.target_host, self.target_port
            ),
            ForwardKind::Dynamic => write!(f, "D {}:{} (SOCKS)", self.bind_host, self.bind_port),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ActiveForward {
    pub id: u64,
    pub spec: PortForward,
    /// The port actually listening (local side for L/D, server side for R).
    pub bound_port: u16,
}

/// Remote-forward routing table shared with the handler: server port → target.
pub(crate) type RemoteMap = Arc<Mutex<HashMap<u32, (String, u16)>>>;

pub(crate) struct Forwards {
    pub handle: Arc<Handle<ClientHandler>>,
    pub remote: RemoteMap,
    active: Mutex<Vec<(ActiveForward, Option<AbortHandle>)>>,
    next: AtomicU64,
}

impl Forwards {
    pub fn new(handle: Arc<Handle<ClientHandler>>, remote: RemoteMap) -> Self {
        Self {
            handle,
            remote,
            active: Mutex::new(vec![]),
            next: AtomicU64::new(1),
        }
    }

    pub fn list(&self) -> Vec<ActiveForward> {
        self.active
            .lock()
            .unwrap()
            .iter()
            .map(|(a, _)| a.clone())
            .collect()
    }

    pub async fn add(&self, spec: PortForward) -> Result<ActiveForward, SshError> {
        let ferr = |e: std::io::Error| SshError::Forward(format!("{spec}: {e}"));
        let (bound_port, task) = match spec.kind {
            ForwardKind::Local | ForwardKind::Dynamic => {
                let l = TcpListener::bind((spec.bind_host.as_str(), spec.bind_port))
                    .await
                    .map_err(ferr)?;
                let port = l.local_addr().map_err(ferr)?.port();
                let h = self.handle.clone();
                let s = spec.clone();
                let t = tokio::spawn(async move {
                    loop {
                        let Ok((sock, peer)) = l.accept().await else {
                            break;
                        };
                        let h = h.clone();
                        let s = s.clone();
                        tokio::spawn(async move {
                            let r = if s.kind == ForwardKind::Local {
                                serve_local(&h, sock, peer, &s.target_host, s.target_port).await
                            } else {
                                serve_dynamic(&h, sock, peer).await
                            };
                            if let Err(e) = r {
                                log::debug!("forward {s}: {e}");
                            }
                        });
                    }
                });
                (port, Some(t.abort_handle()))
            }
            ForwardKind::Remote => {
                let got = self
                    .handle
                    .tcpip_forward(spec.bind_host.clone(), spec.bind_port as u32)
                    .await
                    .map_err(|e| SshError::Forward(format!("{spec}: server refused ({e})")))?;
                let port = if spec.bind_port == 0 {
                    got as u16
                } else {
                    spec.bind_port
                };
                self.remote
                    .lock()
                    .unwrap()
                    .insert(port as u32, (spec.target_host.clone(), spec.target_port));
                (port, None)
            }
        };
        let a = ActiveForward {
            id: self.next.fetch_add(1, Ordering::SeqCst),
            spec,
            bound_port,
        };
        self.active.lock().unwrap().push((a.clone(), task));
        Ok(a)
    }

    pub async fn remove(&self, id: u64) -> bool {
        let entry = {
            let mut v = self.active.lock().unwrap();
            let Some(i) = v.iter().position(|(a, _)| a.id == id) else {
                return false;
            };
            v.remove(i)
        };
        match entry {
            (_, Some(t)) => t.abort(),
            (a, None) => {
                self.remote.lock().unwrap().remove(&(a.bound_port as u32));
                let _ = self
                    .handle
                    .cancel_tcpip_forward(a.spec.bind_host.clone(), a.bound_port as u32)
                    .await;
            }
        }
        true
    }

    pub fn abort_all(&self) {
        for (_, t) in self.active.lock().unwrap().drain(..) {
            if let Some(t) = t {
                t.abort();
            }
        }
    }
}

// Startup may fail after local listeners have been installed but before the
// session's normal shutdown task exists. Dropping an AbortHandle on its own
// does not stop the task that owns the listening socket.
impl Drop for Forwards {
    fn drop(&mut self) {
        self.abort_all();
    }
}

async fn serve_local(
    h: &Handle<ClientHandler>,
    mut sock: TcpStream,
    peer: std::net::SocketAddr,
    host: &str,
    port: u16,
) -> Result<(), SshError> {
    let ch = h
        .channel_open_direct_tcpip(host, port as u32, peer.ip().to_string(), peer.port() as u32)
        .await?;
    let mut stream = ch.into_stream();
    let _ = tokio::io::copy_bidirectional(&mut sock, &mut stream).await;
    Ok(())
}

async fn serve_dynamic(
    h: &Handle<ClientHandler>,
    mut sock: TcpStream,
    peer: std::net::SocketAddr,
) -> Result<(), SshError> {
    let (host, port, ver) = socks_accept(&mut sock)
        .await
        .map_err(|e| SshError::Forward(e.to_string()))?;
    match h
        .channel_open_direct_tcpip(
            host.clone(),
            port as u32,
            peer.ip().to_string(),
            peer.port() as u32,
        )
        .await
    {
        Ok(ch) => {
            socks_reply(&mut sock, ver, true)
                .await
                .map_err(|e| SshError::Forward(e.to_string()))?;
            let mut stream = ch.into_stream();
            let _ = tokio::io::copy_bidirectional(&mut sock, &mut stream).await;
            Ok(())
        }
        Err(e) => {
            let _ = socks_reply(&mut sock, ver, false).await;
            Err(SshError::Forward(format!("SOCKS {host}:{port}: {e}")))
        }
    }
}
