//! Offline converter checks; no host, agent, listener or proxy is ever opened.
use purrminal_config::{Config, PortForwardType, ProfileKind, Severity};
use std::{fs, path::Path, process::{Command, Output}};

fn convert(dir: &Path, dest: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(dir).args(["--force", "source.yaml", dest]).output().unwrap()
}

fn document(options: &str) -> String {
    format!("version: 8\nprofiles:\n  - {{id: earlier, type: local}}\n  - id: server\n    name: PRIVATE_NAME\n    type: ssh\n    options: {{host: PRIVATE_HOST.invalid, {options}}}\n")
}

fn rejects(options: &str, field: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let src = document(options);
    let original = b"# existing file must not be replaced\n";
    fs::write(dir.join("source.yaml"), &src).unwrap();
    fs::write(dir.join("keep.toml"), original).unwrap();
    for dest in ["-", "new/config.toml", "keep.toml"] {
        let out = convert(dir, dest);
        assert_eq!(out.status.code(), Some(1), "accepted {options}");
        assert!(out.stdout.is_empty(), "{field}");
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(err.contains("source row 2") && err.contains(field), "{err}");
        assert!(!err.contains("PRIVATE"), "unexpected source details: {err}");
    }
    assert_eq!(fs::read(dir.join("keep.toml")).unwrap(), original);
    assert_eq!(fs::read_to_string(dir.join("source.yaml")).unwrap(), src);
    assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
}

#[test]
fn malformed_proxy_ports_neither_default_nor_overwrite() {
    for (host, port) in [("socksProxyHost", "socksProxyPort"), ("httpProxyHost", "httpProxyPort")] {
        for bad in ["65558", "'65536'", "-1", "1080.5", "0", "false", "'PRIVATE_TEXT'", "{}", "[]", ".inf"] {
            rejects(&format!("{host}: PRIVATE_PROXY.invalid, {port}: {bad}"), port);
        }
        // A malformed saved port may not turn into a valid route later just
        // because the profile's optional host is temporarily absent.
        rejects(&format!("{port}: 'PRIVATE_TEXT'"), port);
    }
}

#[test]
fn invalid_forward_numbers_do_not_wrap_truncate_or_create_an_ephemeral_listener() {
    let prefix = "forwardedPorts: [{type: Dynamic, port: 1234}, ";
    for kind in ["Local", "Remote", "Dynamic"] {
        for field in ["port", "targetPort"] {
            let good = if field == "port" { "targetPort: 80" } else { "port: 1234" };
            for bad in ["65558", "-1", "22.5", "'PRIVATE_TEXT'", "true", "[123]"] {
                rejects(&format!("{prefix}{{type: {kind}, {good}, {field}: {bad}}}]"),
                    &format!("forwardedPorts[1].{field}"));
            }
        }
        for absent in ["", ", port: null"] {
            rejects(&format!("{prefix}{{type: {kind}, targetPort: 80{absent}}}]"), "forwardedPorts[1].port");
        }
        if kind != "Dynamic" {
            for absent_or_zero in ["", ", targetPort: null", ", targetPort: 0"] {
                rejects(&format!("{prefix}{{type: {kind}, port: 1234{absent_or_zero}}}]"), "forwardedPorts[1].targetPort");
            }
        }
    }
}

#[test]
fn malformed_forward_tables_cannot_be_dropped_to_emit_a_partial_profile() {
    rejects("forwardedPorts: {port: 2345}", "options.forwardedPorts");
    rejects("forwardedPorts: [{type: Dynamic, port: 1234}, {type: PRIVATE_TYPE, port: 2048}]", "forwardedPorts[1].type");
    rejects("forwardedPorts: [{port: 2048}]", "forwardedPorts[0].type");
}

#[test]
fn legal_boundaries_and_explicit_listener_zero_round_trip_without_warnings() {
    let tmp = tempfile::tempdir().unwrap();
    let opts = "socksProxyHost: proxy.invalid, socksProxyPort: '65535', httpProxyPort: 1.0, forwardedPorts: [{type: Local, port: 0, targetAddress: dest.invalid, targetPort: '1'}, {type: Remote, port: 65535.0, targetAddress: dest.invalid, targetPort: '65535'}, {type: Dynamic, port: '1'}, {type: Dynamic, port: 2048, targetPort: null}, {type: Dynamic, port: 4096, targetPort: 0}, {type: Dynamic, port: 8192, targetPort: 80}]";
    fs::write(tmp.path().join("source.yaml"), document(opts)).unwrap();
    let out = convert(tmp.path(), "-");
    assert!(out.status.success(), "{:?}", out.stderr);
    assert!(out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
    let cfg = Config::from_toml_str(std::str::from_utf8(&out.stdout).unwrap()).unwrap();
    let ProfileKind::Ssh(o) = &cfg.profile("server").unwrap().kind else { panic!() };
    assert_eq!((o.socks_proxy_port, o.http_proxy_port), (Some(65535), Some(1)));
    assert_eq!(o.forwarded_ports.iter().map(|f| (f.kind, f.port, f.target_port)).collect::<Vec<_>>(), [
        (PortForwardType::Local, 0, 1), (PortForwardType::Remote, 65535, 65535),
        (PortForwardType::Dynamic, 1, 0), (PortForwardType::Dynamic, 2048, 0),
        (PortForwardType::Dynamic, 4096, 0), (PortForwardType::Dynamic, 8192, 80),
    ]);
    assert!(!cfg.validate().iter().any(|i| i.severity == Severity::Error));
}

#[test]
fn only_absent_or_null_proxy_ports_use_native_transport_defaults() {
    for optional in ["", ", socksProxyPort: null, httpProxyPort: null"] {
        let src = document(&format!("socksProxyHost: socks.invalid, httpProxyHost: http.invalid{optional}"));
        let cfg = purrminal_config::import::import_tabby_yaml(&src).unwrap().config;
        let ProfileKind::Ssh(o) = &cfg.profile("server").unwrap().kind else { panic!() };
        assert_eq!((o.socks_proxy_port, o.http_proxy_port), (None, None));
    }
}
