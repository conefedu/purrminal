//! Encrypted secret store for purrminal, modelled on Tabby's vault
//! (`tabby-core/src/services/vault.service.ts`).
//!
//! * Content is Tabby's `{ config, secrets: [{ type, key, value }] }`;
//!   lookups use Tabby's rule: every field of the query key must equal the
//!   stored key's field (`keyMatches`).
//! * **Format v1** is Tabby's exactly: PBKDF2-HMAC-SHA512 (100 000 rounds,
//!   8-byte salt) → AES-256-CBC. It is read (and can be written, for
//!   round-tripping into Tabby) but has no integrity check.
//! * **Format v2** (default for new vaults) keeps the same JSON envelope but
//!   uses AES-256-GCM (authenticated) with a 16-byte salt and 600 000 rounds.
//! * With the `keyring` feature, [`KeyringStore`] stores secrets in the OS
//!   keychain under the same service/account names Tabby uses with keytar.
//!
//! Passphrases and decrypted values are zeroized on drop.

use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use aes_gcm::aead::{Aead, KeyInit};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use zeroize::{Zeroize, Zeroizing};

#[cfg(feature = "keyring")]
mod keyring_store;
#[cfg(feature = "keyring")]
pub use keyring_store::KeyringStore;

/// Tabby's secret type for SSH passwords; key `{user, host, port}`.
pub const SSH_PASSWORD: &str = "ssh:password";
/// Tabby's secret type for private key passphrases; key `{hash}`.
pub const SSH_KEY_PASSPHRASE: &str = "ssh:key-passphrase";
/// Tabby's secret type for stored files; key `{id, description}`, value base64.
pub const FILE: &str = "file";

const V1_ITERATIONS: u32 = 100_000;
const V2_ITERATIONS: u32 = 600_000;

#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("wrong passphrase or corrupted vault")]
    BadPassphrase,
    #[error("unsupported vault format version {0}")]
    UnsupportedVersion(u32),
    #[error("malformed vault: {0}")]
    Malformed(String),
    #[error("vault is locked")]
    Locked,
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("keychain: {0}")]
    Keychain(String),
}

type Result<T> = std::result::Result<T, VaultError>;

/// The encrypted envelope, field-compatible with Tabby's `StoredVault`
/// (as found under `vault:` in Tabby's config.yaml).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredVault {
    pub version: u32,
    /// base64 ciphertext (v2: includes the 16-byte GCM tag).
    pub contents: String,
    /// hex
    pub key_salt: String,
    /// hex
    pub iv: String,
    /// PBKDF2 rounds; absent means the version's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kdf_iterations: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Secret {
    #[serde(rename = "type")]
    pub kind: String,
    pub key: Value,
    pub value: String,
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}

/// Decrypted vault content.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VaultContent {
    /// Tabby can keep an encrypted copy of its config here; preserved as-is.
    #[serde(default)]
    pub config: Value,
    #[serde(default)]
    pub secrets: Vec<Secret>,
}

/// Tabby's `keyMatches`: every field of `query` equals the secret's field.
/// Non-object keys compare by equality.
pub fn key_matches(query: &Value, stored: &Value) -> bool {
    match (query, stored) {
        (Value::Object(q), Value::Object(s)) => q.iter().all(|(k, v)| s.get(k) == Some(v)),
        _ => query == stored,
    }
}

impl VaultContent {
    pub fn get(&self, kind: &str, key: &Value) -> Option<&str> {
        self.secrets
            .iter()
            .find(|s| s.kind == kind && key_matches(key, &s.key))
            .map(|s| s.value.as_str())
    }

    /// Adds or replaces (Tabby's `addSecret`).
    pub fn set(&mut self, kind: &str, key: Value, value: impl Into<String>) {
        self.secrets
            .retain(|s| s.kind != kind || !key_matches(&key, &s.key));
        self.secrets.push(Secret {
            kind: kind.into(),
            key,
            value: value.into(),
        });
    }

    pub fn remove(&mut self, kind: &str, key: &Value) -> bool {
        let before = self.secrets.len();
        self.secrets
            .retain(|s| s.kind != kind || !key_matches(key, &s.key));
        before != self.secrets.len()
    }
}

/// `{user, host, port}` as Tabby builds it (port omitted when unset).
pub fn ssh_password_key(user: &str, host: &str, port: Option<u16>) -> Value {
    let mut m = serde_json::Map::new();
    m.insert("user".into(), user.into());
    m.insert("host".into(), host.into());
    if let Some(p) = port {
        m.insert("port".into(), p.into());
    }
    Value::Object(m)
}

pub fn ssh_key_passphrase_key(hash: &str) -> Value {
    serde_json::json!({ "hash": hash })
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("OS randomness");
    b
}

fn derive(passphrase: &str, salt: &[u8], rounds: u32) -> Zeroizing<[u8; 32]> {
    let mut key = Zeroizing::new([0u8; 32]);
    pbkdf2::pbkdf2_hmac::<sha2::Sha512>(passphrase.as_bytes(), salt, rounds, key.as_mut());
    key
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// Encrypts with format v2 (AES-256-GCM, 600 000 PBKDF2 rounds).
pub fn encrypt(content: &VaultContent, passphrase: &str) -> StoredVault {
    encrypt_with_iterations(content, passphrase, V2_ITERATIONS)
}

/// [`encrypt`] with a custom PBKDF2 round count (recorded in the envelope).
pub fn encrypt_with_iterations(
    content: &VaultContent,
    passphrase: &str,
    rounds: u32,
) -> StoredVault {
    let salt: [u8; 16] = random();
    let iv: [u8; 12] = random();
    let key = derive(passphrase, &salt, rounds);
    let plain = Zeroizing::new(serde_json::to_vec(content).expect("serialisable"));
    let cipher = aes_gcm::Aes256Gcm::new_from_slice(key.as_ref()).unwrap();
    let ct = cipher
        .encrypt(aes_gcm::Nonce::from_slice(&iv), plain.as_slice())
        .expect("encrypt");
    StoredVault {
        version: 2,
        contents: b64().encode(ct),
        key_salt: hex::encode(salt),
        iv: hex::encode(iv),
        kdf_iterations: Some(rounds),
    }
}

/// Encrypts in Tabby's own v1 format (for writing a vault Tabby can open).
pub fn encrypt_tabby_v1(content: &VaultContent, passphrase: &str) -> StoredVault {
    let salt: [u8; 8] = random();
    let iv: [u8; 16] = random();
    let key = derive(passphrase, &salt, V1_ITERATIONS);
    let plain = Zeroizing::new(serde_json::to_vec(content).expect("serialisable"));
    let ct = cbc::Encryptor::<aes::Aes256>::new(key.as_ref().into(), &iv.into())
        .encrypt_padded_vec_mut::<Pkcs7>(&plain);
    StoredVault {
        version: 1,
        contents: b64().encode(ct),
        key_salt: hex::encode(salt),
        iv: hex::encode(iv),
        kdf_iterations: None,
    }
}

pub fn decrypt(stored: &StoredVault, passphrase: &str) -> Result<VaultContent> {
    let bad = |m: &str| VaultError::Malformed(m.to_string());
    let salt = hex::decode(&stored.key_salt).map_err(|_| bad("keySalt is not hex"))?;
    let iv = hex::decode(&stored.iv).map_err(|_| bad("iv is not hex"))?;
    let ct = b64()
        .decode(stored.contents.trim())
        .map_err(|_| bad("contents is not base64"))?;
    let plain = Zeroizing::new(match stored.version {
        1 => {
            let iv: [u8; 16] = iv.try_into().map_err(|_| bad("v1 iv must be 16 bytes"))?;
            let key = derive(
                passphrase,
                &salt,
                stored.kdf_iterations.unwrap_or(V1_ITERATIONS),
            );
            cbc::Decryptor::<aes::Aes256>::new(key.as_ref().into(), &iv.into())
                .decrypt_padded_vec_mut::<Pkcs7>(&ct)
                .map_err(|_| VaultError::BadPassphrase)?
        }
        2 => {
            if iv.len() != 12 {
                return Err(bad("v2 iv must be 12 bytes"));
            }
            let key = derive(
                passphrase,
                &salt,
                stored.kdf_iterations.unwrap_or(V2_ITERATIONS),
            );
            let cipher = aes_gcm::Aes256Gcm::new_from_slice(key.as_ref()).unwrap();
            cipher
                .decrypt(aes_gcm::Nonce::from_slice(&iv), ct.as_slice())
                .map_err(|_| VaultError::BadPassphrase)?
        }
        v => return Err(VaultError::UnsupportedVersion(v)),
    });
    // CBC has no MAC: a wrong passphrase occasionally yields valid padding,
    // in which case the JSON parse fails instead.
    serde_json::from_slice(&plain).map_err(|_| VaultError::BadPassphrase)
}

/// Reads the `vault:` section of a Tabby `config.yaml`, if present.
pub fn stored_vault_from_tabby_yaml(text: &str) -> Result<Option<StoredVault>> {
    let v: serde_yaml::Value =
        serde_yaml::from_str(text).map_err(|e| VaultError::Malformed(e.to_string()))?;
    match v.get("vault") {
        None | Some(serde_yaml::Value::Null) => Ok(None),
        Some(x) => serde_yaml::from_value(x.clone())
            .map(Some)
            .map_err(|e| VaultError::Malformed(e.to_string())),
    }
}

/// Storage backend for profile secrets.
pub trait SecretStore {
    fn get_secret(&self, kind: &str, key: &Value) -> Result<Option<String>>;
    fn set_secret(&mut self, kind: &str, key: Value, value: &str) -> Result<()>;
    fn delete_secret(&mut self, kind: &str, key: &Value) -> Result<bool>;

    fn ssh_password(&self, user: &str, host: &str, port: u16) -> Result<Option<String>> {
        self.get_secret(SSH_PASSWORD, &ssh_password_key(user, host, Some(port)))
    }
    fn set_ssh_password(
        &mut self,
        user: &str,
        host: &str,
        port: u16,
        password: &str,
    ) -> Result<()> {
        self.set_secret(
            SSH_PASSWORD,
            ssh_password_key(user, host, Some(port)),
            password,
        )
    }
}

/// An open vault, optionally backed by a file (saved after every change).
pub struct UnlockedVault {
    path: Option<PathBuf>,
    passphrase: Zeroizing<String>,
    content: VaultContent,
    /// Keep writing Tabby's v1 format (when the vault came from Tabby and
    /// should stay readable by it). Default false → v2.
    pub write_tabby_format: bool,
    /// PBKDF2 rounds for v2 saves (default 600 000).
    pub kdf_iterations: u32,
}

/// Default location: next to purrminal's config (`.../purrminal/vault.json`).
pub fn default_vault_path() -> Option<PathBuf> {
    purrminal_config_dir().map(|d| d.join("vault.json"))
}

fn purrminal_config_dir() -> Option<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let base = if cfg!(windows) {
        env("APPDATA")
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Application Support"))
    } else {
        env("XDG_CONFIG_HOME").or_else(|| env("HOME").map(|h| h.join(".config")))
    };
    base.map(|b| b.join("purrminal"))
}

impl UnlockedVault {
    /// New empty vault (written immediately if `path` is given).
    pub fn create(path: Option<&Path>, passphrase: &str) -> Result<Self> {
        Self::create_with_iterations(path, passphrase, V2_ITERATIONS)
    }

    pub fn create_with_iterations(
        path: Option<&Path>,
        passphrase: &str,
        rounds: u32,
    ) -> Result<Self> {
        let mut v = Self {
            path: path.map(Into::into),
            passphrase: Zeroizing::new(passphrase.into()),
            content: VaultContent::default(),
            write_tabby_format: false,
            kdf_iterations: V2_ITERATIONS,
        };
        v.kdf_iterations = rounds;
        v.save()?;
        Ok(v)
    }

    pub fn open(path: &Path, passphrase: &str) -> Result<Self> {
        let text = std::fs::read_to_string(path).map_err(|source| VaultError::Io {
            path: path.into(),
            source,
        })?;
        let stored: StoredVault =
            serde_json::from_str(&text).map_err(|e| VaultError::Malformed(e.to_string()))?;
        let mut v = Self::unlock(&stored, passphrase)?;
        v.path = Some(path.into());
        Ok(v)
    }

    /// Unlocks an envelope (e.g. from Tabby's config.yaml) without a file.
    pub fn unlock(stored: &StoredVault, passphrase: &str) -> Result<Self> {
        Ok(Self {
            path: None,
            passphrase: Zeroizing::new(passphrase.into()),
            content: decrypt(stored, passphrase)?,
            write_tabby_format: stored.version == 1,
            kdf_iterations: stored
                .kdf_iterations
                .filter(|_| stored.version == 2)
                .unwrap_or(V2_ITERATIONS),
        })
    }

    pub fn content(&self) -> &VaultContent {
        &self.content
    }

    pub fn set_path(&mut self, path: Option<PathBuf>) {
        self.path = path;
    }

    pub fn to_stored(&self) -> StoredVault {
        if self.write_tabby_format {
            encrypt_tabby_v1(&self.content, &self.passphrase)
        } else {
            encrypt_with_iterations(&self.content, &self.passphrase, self.kdf_iterations)
        }
    }

    pub fn save(&self) -> Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let io = |source| VaultError::Io {
            path: path.clone(),
            source,
        };
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(io)?;
        }
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(&self.to_stored()).unwrap();
        write_private(&tmp, text.as_bytes()).map_err(io)?;
        std::fs::rename(&tmp, path).map_err(io)
    }

    pub fn change_passphrase(&mut self, new: &str) -> Result<()> {
        self.passphrase = Zeroizing::new(new.into());
        self.save()
    }
}

fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    f.write_all(data)?;
    f.sync_all()
}

impl SecretStore for UnlockedVault {
    fn get_secret(&self, kind: &str, key: &Value) -> Result<Option<String>> {
        Ok(self.content.get(kind, key).map(String::from))
    }
    fn set_secret(&mut self, kind: &str, key: Value, value: &str) -> Result<()> {
        self.content.set(kind, key, value);
        self.save()
    }
    fn delete_secret(&mut self, kind: &str, key: &Value) -> Result<bool> {
        let removed = self.content.remove(kind, key);
        if removed {
            self.save()?;
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests;
