//! OS keychain backend (Secret Service / kernel keyring on Linux, Keychain
//! on macOS, Credential Manager on Windows) using Tabby's keytar names:
//! SSH passwords under service `ssh@HOST:PORT`, account = user; key
//! passphrases under `ssh-private-key:HASH`, account `user`. Other types
//! use service `purrminal:TYPE` and the JSON key as account.
use crate::{Result, SecretStore, VaultError, SSH_KEY_PASSPHRASE, SSH_PASSWORD};
use serde_json::Value;

#[derive(Default)]
pub struct KeyringStore;

fn names(kind: &str, key: &Value) -> (String, String) {
    let s = |k: &str| {
        key.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    match kind {
        SSH_PASSWORD => {
            let host = s("host");
            let service = match key.get("port").and_then(Value::as_u64) {
                Some(p) => format!("ssh@{host}:{p}"),
                None => format!("ssh@{host}"),
            };
            (service, s("user"))
        }
        SSH_KEY_PASSPHRASE => (format!("ssh-private-key:{}", s("hash")), "user".into()),
        other => (format!("purrminal:{other}"), key.to_string()),
    }
}

fn entry(kind: &str, key: &Value) -> Result<keyring::Entry> {
    let (service, account) = names(kind, key);
    keyring::Entry::new(&service, &account).map_err(|e| VaultError::Keychain(e.to_string()))
}

impl SecretStore for KeyringStore {
    fn get_secret(&self, kind: &str, key: &Value) -> Result<Option<String>> {
        match entry(kind, key)?.get_password() {
            Ok(p) => Ok(Some(p)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(VaultError::Keychain(e.to_string())),
        }
    }
    fn set_secret(&mut self, kind: &str, key: Value, value: &str) -> Result<()> {
        entry(kind, &key)?
            .set_password(value)
            .map_err(|e| VaultError::Keychain(e.to_string()))
    }
    fn delete_secret(&mut self, kind: &str, key: &Value) -> Result<bool> {
        match entry(kind, key)?.delete_credential() {
            Ok(()) => Ok(true),
            Err(keyring::Error::NoEntry) => Ok(false),
            Err(e) => Err(VaultError::Keychain(e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keytar_compatible_names() {
        let k = crate::ssh_password_key("bob", "srv", Some(2200));
        assert_eq!(
            names(SSH_PASSWORD, &k),
            ("ssh@srv:2200".into(), "bob".into())
        );
        assert_eq!(
            names(SSH_KEY_PASSPHRASE, &crate::ssh_key_passphrase_key("ab")),
            ("ssh-private-key:ab".into(), "user".into())
        );
    }

    /// Needs a usable keychain (on Linux: the kernel keyring); skipped otherwise.
    #[test]
    fn round_trip_through_os_keychain() {
        let mut s = KeyringStore;
        let host = format!("purrminal-vault-test-{}", std::process::id());
        if let Err(e) = s.set_ssh_password("tester", &host, 22, "kc-secret") {
            eprintln!("skipping: no keychain available ({e})");
            return;
        }
        assert_eq!(
            s.ssh_password("tester", &host, 22).unwrap().as_deref(),
            Some("kc-secret")
        );
        assert!(s
            .delete_secret(
                SSH_PASSWORD,
                &crate::ssh_password_key("tester", &host, Some(22))
            )
            .unwrap());
        assert_eq!(s.ssh_password("tester", &host, 22).unwrap(), None);
    }
}
