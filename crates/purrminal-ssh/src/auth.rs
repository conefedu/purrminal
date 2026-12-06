use crate::SshError;
use russh::client::{Handle, KeyboardInteractiveAuthResponse};
use russh::keys::agent::client::AgentClient;
use russh::keys::agent::AgentIdentity;
use russh::keys::{load_secret_key, PrivateKeyWithHashAlg};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone)]
pub enum AuthMethod {
    Password(String),
    /// Answers every keyboard-interactive prompt that does not echo with
    /// this password (the common PAM setup).
    KeyboardInteractive(String),
    KeyFile {
        path: PathBuf,
        passphrase: Option<String>,
    },
    Key(Arc<russh::keys::PrivateKey>),
    /// Every identity offered by ssh-agent.
    Agent,
}

impl std::fmt::Debug for AuthMethod {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label())
    }
}

impl AuthMethod {
    pub fn key_file(path: impl Into<PathBuf>, passphrase: Option<String>) -> Self {
        Self::KeyFile {
            path: path.into(),
            passphrase,
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Password(_) => "password".into(),
            Self::KeyboardInteractive(_) => "keyboard-interactive".into(),
            Self::KeyFile { path, .. } => format!("key {}", path.display()),
            Self::Key(_) => "key".into(),
            Self::Agent => "agent".into(),
        }
    }
}

/// `~/.ssh/id_ed25519`, `id_ecdsa`, `id_rsa` that exist.
pub(crate) fn key_paths(home: Option<&Path>) -> Vec<PathBuf> {
    let Some(home) = home.filter(|path| path.is_absolute()) else {
        return vec![];
    };
    let dir = home.join(".ssh");
    ["id_ed25519", "id_ecdsa", "id_rsa"]
        .iter()
        .map(|n| dir.join(n))
        .filter(|p| p.is_file())
        .collect()
}

/// Tries `methods` in order. Returns Ok(()) on success.
pub(crate) async fn authenticate<H: russh::client::Handler>(
    handle: &mut Handle<H>,
    user: &str,
    methods: &[AuthMethod],
    agent_socket: Option<&std::path::Path>,
) -> Result<(), SshError> {
    let mut tried = vec![];
    let mut last_key_error = None;
    for m in methods {
        tried.push(m.label());
        let ok = match m {
            AuthMethod::Password(p) => handle.authenticate_password(user, p).await?.success(),
            AuthMethod::KeyboardInteractive(p) => keyboard_interactive(handle, user, p).await?,
            AuthMethod::KeyFile { path, passphrase } => {
                match load_secret_key(path, passphrase.as_deref()) {
                    Ok(k) => publickey(handle, user, Arc::new(k)).await?,
                    Err(source) => {
                        log::debug!("skipping key {}: {source}", path.display());
                        last_key_error = Some(SshError::Key {
                            path: path.clone(),
                            source,
                        });
                        false
                    }
                }
            }
            AuthMethod::Key(k) => publickey(handle, user, k.clone()).await?,
            AuthMethod::Agent => match agent(handle, user, agent_socket).await {
                Ok(ok) => ok,
                Err(e) => {
                    log::debug!("agent auth unavailable: {e}");
                    false
                }
            },
        };
        if ok {
            return Ok(());
        }
    }
    // If the only thing tried was an unreadable key, that's the useful error.
    if methods.len() == 1 {
        if let Some(e) = last_key_error {
            return Err(e);
        }
    }
    Err(SshError::AuthFailed { tried })
}

async fn publickey<H: russh::client::Handler>(
    handle: &mut Handle<H>,
    user: &str,
    key: Arc<russh::keys::PrivateKey>,
) -> Result<bool, SshError> {
    let hash = handle.best_supported_rsa_hash().await?.flatten();
    Ok(handle
        .authenticate_publickey(user, PrivateKeyWithHashAlg::new(key, hash))
        .await?
        .success())
}

async fn keyboard_interactive<H: russh::client::Handler>(
    handle: &mut Handle<H>,
    user: &str,
    password: &str,
) -> Result<bool, SshError> {
    let mut resp = handle
        .authenticate_keyboard_interactive_start(user, None::<String>)
        .await?;
    for _ in 0..8 {
        match resp {
            KeyboardInteractiveAuthResponse::Success => return Ok(true),
            KeyboardInteractiveAuthResponse::Failure { .. } => return Ok(false),
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                let answers = prompts
                    .iter()
                    .map(|p| {
                        if p.echo {
                            String::new()
                        } else {
                            password.to_string()
                        }
                    })
                    .collect();
                resp = handle
                    .authenticate_keyboard_interactive_respond(answers)
                    .await?;
            }
        }
    }
    Ok(false)
}

async fn agent<H: russh::client::Handler>(
    handle: &mut Handle<H>,
    user: &str,
    socket: Option<&std::path::Path>,
) -> Result<bool, SshError> {
    let mut client = match socket {
        Some(p) => AgentClient::connect_uds(p)
            .await
            .map_err(|e| SshError::Agent(e.to_string()))?
            .dynamic(),
        None => AgentClient::connect_env()
            .await
            .map_err(|e| SshError::Agent(e.to_string()))?
            .dynamic(),
    };
    let ids = client
        .request_identities()
        .await
        .map_err(|e| SshError::Agent(e.to_string()))?;
    for id in ids {
        let AgentIdentity::PublicKey { key, .. } = id else {
            continue;
        };
        let hash = handle.best_supported_rsa_hash().await?.flatten();
        match handle
            .authenticate_publickey_with(user, key, hash, &mut client)
            .await
        {
            Ok(r) if r.success() => return Ok(true),
            Ok(_) => {}
            Err(e) => log::debug!("agent signing failed: {e:?}"),
        }
    }
    Ok(false)
}

/// One key held by ssh-agent, for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentKey {
    pub algorithm: String,
    pub comment: String,
    /// `SHA256:…`
    pub fingerprint: String,
    pub certificate: bool,
}

/// Lists the identities in ssh-agent (`socket`, else `$SSH_AUTH_SOCK`).
pub async fn agent_keys(socket: Option<&std::path::Path>) -> Result<Vec<AgentKey>, SshError> {
    let mut client = match socket {
        Some(p) => AgentClient::connect_uds(p).await.map_err(|e| SshError::Agent(e.to_string()))?.dynamic(),
        None => AgentClient::connect_env().await.map_err(|e| SshError::Agent(e.to_string()))?.dynamic(),
    };
    let ids = client.request_identities().await.map_err(|e| SshError::Agent(e.to_string()))?;
    Ok(ids
        .into_iter()
        .map(|id| match id {
            AgentIdentity::PublicKey { key, comment } => AgentKey {
                algorithm: key.algorithm().to_string(),
                comment,
                fingerprint: crate::hostkeys::fingerprint(&key),
                certificate: false,
            },
            AgentIdentity::Certificate { certificate, comment } => {
                let key = russh::keys::PublicKey::from(certificate.public_key().clone());
                AgentKey { algorithm: key.algorithm().to_string(), comment, fingerprint: crate::hostkeys::fingerprint(&key), certificate: true }
            }
        })
        .collect())
}
