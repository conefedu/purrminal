use super::*;

const FIXTURE: &str = include_str!("../tests/fixtures/tabby-vault.yaml");
const FIXTURE_PASS: &str = "tabby-test-passphrase";

#[test]
fn opens_vault_written_by_tabby() {
    let stored = stored_vault_from_tabby_yaml(FIXTURE)
        .unwrap()
        .expect("vault present");
    assert_eq!(stored.version, 1);
    let v = UnlockedVault::unlock(&stored, FIXTURE_PASS).unwrap();
    assert!(v.write_tabby_format);
    assert_eq!(
        v.ssh_password("deploy", "prod.example.com", 2222)
            .unwrap()
            .as_deref(),
        Some("fixture-pw-1")
    );
    // Tabby's keyMatches: a partial query key matches.
    assert_eq!(
        v.content().get(SSH_KEY_PASSPHRASE, &serde_json::json!({})),
        Some("keypass")
    );
    assert_eq!(
        v.content()
            .get(SSH_KEY_PASSPHRASE, &ssh_key_passphrase_key("abc123")),
        Some("keypass")
    );
    assert_eq!(
        v.content()
            .get(SSH_KEY_PASSPHRASE, &ssh_key_passphrase_key("other")),
        None
    );
    assert_eq!(v.content().config["hotkeys"], serde_json::json!({}));
    assert!(matches!(
        UnlockedVault::unlock(&stored, "wrong"),
        Err(VaultError::BadPassphrase)
    ));
}

#[test]
fn v1_and_v2_round_trip_and_reject_wrong_passphrase() {
    let mut c = VaultContent::default();
    c.set(SSH_PASSWORD, ssh_password_key("u", "h", Some(22)), "pw");
    for stored in [
        encrypt_with_iterations(&c, "pass", 1000),
        encrypt_tabby_v1(&c, "pass"),
    ] {
        assert_eq!(decrypt(&stored, "pass").unwrap(), c);
        for wrong in ["Pass", "", "pass "] {
            assert!(
                matches!(decrypt(&stored, wrong), Err(VaultError::BadPassphrase)),
                "v{} {wrong:?}",
                stored.version
            );
        }
    }
    let v2 = encrypt_with_iterations(&c, "pass", 1000);
    assert_eq!(
        (
            v2.version,
            hex::decode(&v2.iv).unwrap().len(),
            hex::decode(&v2.key_salt).unwrap().len()
        ),
        (2, 12, 16)
    );
    // Ciphertext tampering is detected in v2.
    let mut ct = b64().decode(&v2.contents).unwrap();
    ct[0] ^= 1;
    let tampered = StoredVault {
        contents: b64().encode(ct),
        ..v2.clone()
    };
    assert!(matches!(
        decrypt(&tampered, "pass"),
        Err(VaultError::BadPassphrase)
    ));
    assert!(matches!(
        decrypt(&StoredVault { version: 9, ..v2 }, "pass"),
        Err(VaultError::UnsupportedVersion(9))
    ));
}

#[test]
fn tabby_v1_output_is_readable_by_tabbys_algorithm() {
    // Decrypt our v1 output with Node's crypto, exactly as Tabby does.
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipping: node not installed");
        return;
    }
    let mut c = VaultContent::default();
    c.set(
        SSH_PASSWORD,
        ssh_password_key("me", "example.org", None),
        "from-rust",
    );
    let s = encrypt_tabby_v1(&c, "p4ss");
    let script = format!(
        r#"const c=require("crypto");const k=c.pbkdf2Sync(Buffer.from("p4ss"),Buffer.from("{}","hex"),100000,32,"sha512");
const d=c.createDecipheriv("aes-256-cbc",k,Buffer.from("{}","hex"));
const t=d.update(Buffer.from("{}","base64"),undefined,"utf-8")+d.final("utf-8");console.log(JSON.parse(t).secrets[0].value)"#,
        s.key_salt, s.iv, s.contents
    );
    let out = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "from-rust",
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn file_vault_create_open_change_passphrase() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sub/vault.json");
    let mut v = UnlockedVault::create_with_iterations(Some(&path), "one", 1000).unwrap();
    v.set_ssh_password("alice", "10.0.0.1", 22, "hunter2")
        .unwrap();
    v.set_secret(
        FILE,
        serde_json::json!({"id": "k1", "description": "key"}),
        "YmFzZTY0",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        !text.contains("hunter2")
            && text.contains("\"version\": 2")
            && text.contains("\"kdfIterations\": 1000"),
        "{text}"
    );

    let mut v = UnlockedVault::open(&path, "one").unwrap();
    assert_eq!(
        v.ssh_password("alice", "10.0.0.1", 22).unwrap().as_deref(),
        Some("hunter2")
    );
    assert_eq!(v.ssh_password("alice", "10.0.0.1", 2222).unwrap(), None);
    v.change_passphrase("two").unwrap();
    assert!(matches!(
        UnlockedVault::open(&path, "one"),
        Err(VaultError::BadPassphrase)
    ));
    let mut v = UnlockedVault::open(&path, "two").unwrap();
    assert!(v
        .delete_secret(
            SSH_PASSWORD,
            &ssh_password_key("alice", "10.0.0.1", Some(22))
        )
        .unwrap());
    assert!(!v
        .delete_secret(
            SSH_PASSWORD,
            &ssh_password_key("alice", "10.0.0.1", Some(22))
        )
        .unwrap());
    assert_eq!(
        UnlockedVault::open(&path, "two")
            .unwrap()
            .content()
            .secrets
            .len(),
        1
    );
}

#[test]
fn set_replaces_matching_secret() {
    let mut c = VaultContent::default();
    c.set(SSH_PASSWORD, ssh_password_key("u", "h", Some(22)), "a");
    c.set(SSH_PASSWORD, ssh_password_key("u", "h", Some(22)), "b");
    c.set(SSH_PASSWORD, ssh_password_key("u", "h", Some(23)), "c");
    assert_eq!(c.secrets.len(), 2);
    assert_eq!(
        c.get(SSH_PASSWORD, &ssh_password_key("u", "h", Some(22))),
        Some("b")
    );
    assert!(stored_vault_from_tabby_yaml("version: 8\n")
        .unwrap()
        .is_none());
}
