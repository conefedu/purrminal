use crate::hostkeys::{self, HostKeyPolicy, Verdict};
use russh::client::{self, ChannelOpenHandle, Msg, Session};
use russh::keys::PublicKeyOrCertificate;
use russh::Channel;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub(crate) struct ClientHandler {
    pub host: String,
    pub port: u16,
    pub policy: HostKeyPolicy,
    pub verdict: Arc<Mutex<Option<Verdict>>>,
    pub server_key: Arc<Mutex<Option<(String, String)>>>,
    pub banner: Arc<Mutex<Option<String>>>,
    /// Socket to bridge forwarded agent channels to (None = refuse).
    pub agent_forward_to: Option<PathBuf>,
    /// Remote (`-R`) forwards: server port → local target.
    pub remote_forwards: crate::forward::RemoteMap,
    /// Algorithms agreed in the last key exchange.
    pub negotiated: Arc<Mutex<Option<crate::Negotiated>>>,
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let pk = match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            PublicKeyOrCertificate::Certificate(c) => {
                russh::keys::PublicKey::from(c.public_key().clone())
            }
        };
        *self.server_key.lock().unwrap() =
            Some((pk.algorithm().to_string(), hostkeys::fingerprint(&pk)));
        let v = hostkeys::verify(&self.policy, &self.host, self.port, &pk).await;
        let ok = matches!(v, Verdict::Accepted);
        *self.verdict.lock().unwrap() = Some(v);
        Ok(ok)
    }

    async fn kex_done(
        &mut self,
        _shared_secret: Option<&[u8]>,
        names: &russh::Names,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        *self.negotiated.lock().unwrap() = Some(crate::Negotiated {
            kex: names.kex.as_ref().to_string(),
            cipher: names.cipher.as_ref().to_string(),
            mac: names.client_mac.as_ref().to_string(),
            host_key: names.key.to_string(),
        });
        Ok(())
    }

    async fn auth_banner(
        &mut self,
        banner: &str,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        *self.banner.lock().unwrap() = Some(banner.to_string());
        Ok(())
    }

    async fn server_channel_open_agent_forward(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        let Some(sock) = self.agent_forward_to.clone() else {
            drop(reply); // rejects
            return Ok(());
        };
        reply.accept().await;
        tokio::spawn(async move {
            #[cfg(unix)]
            {
                match tokio::net::UnixStream::connect(&sock).await {
                    Ok(mut agent) => {
                        let mut stream = channel.into_stream();
                        if let Err(e) = tokio::io::copy_bidirectional(&mut stream, &mut agent).await
                        {
                            log::debug!("agent forward ended: {e}");
                        }
                    }
                    Err(e) => {
                        log::warn!("agent forwarding: cannot reach {}: {e}", sock.display());
                        let _ = channel.close().await;
                    }
                }
            }
            #[cfg(not(unix))]
            {
                let _ = (sock, channel.close().await);
            }
        });
        Ok(())
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: Channel<Msg>,
        connected_address: &str,
        connected_port: u32,
        originator_address: &str,
        originator_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        let target = self
            .remote_forwards
            .lock()
            .unwrap()
            .get(&connected_port)
            .cloned();
        let Some((host, port)) = target else {
            log::warn!("unexpected forwarded connection for {connected_address}:{connected_port}");
            drop(reply); // rejects
            return Ok(());
        };
        log::debug!("remote forward {connected_port} from {originator_address}:{originator_port} → {host}:{port}");
        match tokio::net::TcpStream::connect((host.as_str(), port)).await {
            Ok(mut sock) => {
                reply.accept().await;
                tokio::spawn(async move {
                    let mut stream = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut sock, &mut stream).await;
                });
            }
            Err(e) => {
                log::warn!("remote forward to {host}:{port}: {e}");
                reply.reject(russh::ChannelOpenFailure::ConnectFailed).await;
            }
        }
        Ok(())
    }
}
