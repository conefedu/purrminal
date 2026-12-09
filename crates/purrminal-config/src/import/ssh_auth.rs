//! Translate authentication configuration, not credentials. Tabby v1.0.238
//! merges provider → global → direct group, then the profile masks each leaf.
//! Arrays replace; never combine identities from different layers.
//! https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-core/src/services/profiles.service.ts#L405-L414
//! https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-ssh/src/session/ssh.ts#L164-L264
use super::{ConfigError, ProfileOptionFields, SshAuth, Value};

pub(super) const KEYS: &[&str] = &["auth", "privateKeys", "password"];

/// The Electron filesystem provider strips its seven-character prefix and
/// reads the rest literally: it does not percent-decode or expand tildes.
/// Copying a home-relative path would select a different file in native SSH.
/// https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-electron/src/services/fileProvider.service.ts#L32-L39
pub(super) fn literal_key_path(key: &Value) -> Option<&str> {
    let text = key.as_str()?;
    let path = text.strip_prefix("file://").unwrap_or(text);
    if path.chars().any(char::is_control)
        || path.contains("%h")
        || path.contains("%r")
        || (path == text && text.contains("://"))
    {
        return None;
    }
    // Keep both Unix and drive-absolute Windows paths for offline conversion
    // on a different platform; never guess a UNC host or a provider reference.
    let bytes = path.as_bytes();
    let unix = path.starts_with('/') && !path.starts_with("//") && !path.starts_with("/\\");
    let drive = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':' && matches!(bytes[2], b'/' | b'\\');
    (unix || drive).then_some(path)
}

impl ProfileOptionFields<'_> {
    /// Tabby asks for a missing/empty *effective* username and may resolve a
    /// leading '$' from the desktop's environment at connect time. Native SSH
    /// passes a literal username. Never read the converter's environment or
    /// turn an explicit reset into the provider's default account.
    /// https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-ssh/src/session/ssh.ts#L463-L482
    pub(super) fn ssh_username(&self, provider_default: String) -> Result<String, ConfigError> {
        match self.get("user") {
            None => Ok(provider_default),
            Some(Value::String(user)) if !user.is_empty() && !user.starts_with('$') => {
                Ok(user.clone())
            }
            _ => Err(ConfigError::InvalidSshAuthOption {
                row: self.row,
                field: "user",
                expected: "a fixed non-empty text username; the native SSH client cannot reproduce Tabby's username prompt or resolve an account from Tabby's launch environment",
            }),
        }
    }

    pub(super) fn ssh_auth(&self) -> Result<(Option<SshAuth>, Vec<String>), ConfigError> {
        let invalid = |field, expected| ConfigError::InvalidSshAuthOption { row: self.row, field, expected };
        let mode = match self.get("auth") {
            None | Some(Value::Null) => None,
            Some(value) => match value.as_str() {
                Some("") => None, // Tabby checks !options.auth
                Some("password") => Some(SshAuth::Password),
                Some("keyboardInteractive") => Some(SshAuth::KeyboardInteractive),
                Some("agent") => Some(SshAuth::Agent),
                Some("publicKey") => Some(SshAuth::PublicKey),
                _ => return Err(invalid("auth", "password, publicKey, agent, keyboardInteractive, or null for automatic authentication")),
            },
        };
        // An explicitly null list is not the built-in empty list. Tabby's
        // auth planner reads .length on it; don't silently enable discovery.
        let keys: &[Value] = match self.get("privateKeys") {
            None => &[],
            Some(Value::Sequence(keys)) => keys,
            _ => return Err(invalid("privateKeys", "a list of local key file paths (use [] if no key files are selected)")),
        };
        if !keys.is_empty() && matches!(mode, None | Some(SshAuth::Agent)) {
            // Tabby prioritizes selected .pub identities; the native agent
            // enumerates its own identities, irrespective of the file list.
            return Err(invalid("privateKeys", "migrated manually: native agent authentication cannot prioritize Tabby's selected identities; review the intended authentication method and key selection"));
        }
        let paths = keys.iter().map(|key| literal_key_path(key).map(str::to_owned)
            .ok_or_else(|| invalid("privateKeys", "literal absolute local key file paths; replace provider references, placeholders or relative paths with reviewed absolute paths"))).collect::<Result<_, _>>()?;
        Ok((mode, paths))
    }
}
