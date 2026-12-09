//! Offline Tabby migration only: these fixtures never connect, open a key,
//! listen on a port, or run a proxy command.
use purrminal_config::{Config, PortForwardType, ProfileKind, SshOptions};
use std::{fs, path::Path, process::{Command, Output}};

fn run(dir: &Path, out: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_purrminal-config-import"))
        .current_dir(dir).args(["--force", "source.yaml", out]).output().unwrap()
}

fn import(yaml: &str) -> Config {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("source.yaml"), yaml).unwrap();
    let result = run(dir.path(), "-");
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    Config::from_toml_str(std::str::from_utf8(&result.stdout).unwrap()).unwrap()
}

fn ssh<'a>(cfg: &'a Config, id: &str) -> &'a SshOptions {
    let ProfileKind::Ssh(o) = &cfg.profile(id).unwrap().kind else { panic!("not an SSH fixture") };
    o
}

fn reject(yaml: &str, field: &str) {
    reject_with(yaml, &[field]);
}

fn reject_with(yaml: &str, required: &[&str]) {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fs::write(p.join("source.yaml"), yaml).unwrap();
    fs::write(p.join("out.toml"), b"keep\n").unwrap();
    for dst in ["-", "new/out.toml", "out.toml"] {
        let out = run(p, dst);
        assert!(!out.status.success(), "unexpectedly accepted fixture for {required:?}");
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(out.stdout.is_empty() && required.iter().all(|s| err.contains(s))
            && !err.contains("PRIVATE"), "{err}");
    }
    assert_eq!(fs::read(p.join("out.toml")).unwrap(), b"keep\n");
    assert_eq!(fs::read_to_string(p.join("source.yaml")).unwrap(), yaml);
    assert_eq!(fs::read_dir(p).unwrap().count(), 2);
}

#[test]
fn proxy_defaults_are_per_leaf_and_only_from_the_raw_direct_group() {
    let cfg = import(r#"version: 8
profileDefaults:
  ssh: {options: {host: target.invalid, socksProxyHost: global.invalid, socksProxyPort: 1081}}
groups:
  - {id: parent, name: Parent, defaults: {ssh: {options: {socksProxyHost: parent.invalid}}}}
  - {id: child, name: Child, parentGroupId: parent, defaults: {ssh: {options: {socksProxyPort: '1082'}}}}
  - {id: other, name: Other, defaults: {ssh: {options: {socksProxyHost: null, httpProxyHost: http.invalid, httpProxyPort: 8081}}}}
profiles:
  - {type: ssh, id: a, group: child}
  - {type: ssh, id: b, group: child, options: {socksProxyHost: own.invalid, socksProxyPort: null}}
  - {type: ssh, id: c, group: other, options: {httpProxyPort: 8082}}
  - {type: ssh, id: d, group: Child}
  - {type: ssh, id: e, options: {socksProxyHost: ''}}
"#);
    let proxy = |id| { let o = ssh(&cfg, id); (o.socks_proxy_host.as_deref(), o.socks_proxy_port) };
    assert_eq!(proxy("a"), (Some("global.invalid"), Some(1082)));
    assert_eq!(proxy("b"), (Some("own.invalid"), None));
    assert_eq!(proxy("d"), (Some("global.invalid"), Some(1081)));
    assert_eq!(proxy("e").0, None);
    let c = ssh(&cfg, "c");
    assert_eq!((c.socks_proxy_host.as_deref(), c.http_proxy_host.as_deref(), c.http_proxy_port),
               (None, Some("http.invalid"), Some(8082)));
}

#[test]
fn forwarding_defaults_replace_lists_without_concatenating_or_rewriting_addresses() {
    let cfg = import(r#"version: 8
profileDefaults: {ssh: {options: {host: peer.invalid, forwardedPorts: [{type: Dynamic, port: 0}]}}}
groups:
  - {id: g, defaults: {ssh: {options: {forwardedPorts: [{type: Local, host: '127.0.0.2', port: 2020, targetAddress: target.invalid, targetPort: '65535'}]}}}}
profiles:
  - {type: ssh, id: global}
  - {type: ssh, id: group, group: g}
  - {type: ssh, id: explicit, group: g, options: {forwardedPorts: [{type: Remote, port: 3030, targetAddress: localhost, targetPort: 80}]}}
  - {type: ssh, id: off, group: g, options: {forwardedPorts: []}}
  - {type: ssh, id: reset, group: g, options: {forwardedPorts: null}}
"#);
    let g = &ssh(&cfg, "group").forwarded_ports;
    assert_eq!(g.len(), 1);
    assert_eq!((g[0].kind, g[0].host.as_str(), g[0].port, g[0].target_address.as_str(), g[0].target_port),
        (PortForwardType::Local, "127.0.0.2", 2020, "target.invalid", 65535));
    let a = &ssh(&cfg, "global").forwarded_ports;
    assert_eq!((a.len(), a[0].kind, a[0].port), (1, PortForwardType::Dynamic, 0));
    let b = &ssh(&cfg, "explicit").forwarded_ports;
    assert_eq!((b.len(), b[0].kind), (1, PortForwardType::Remote));
    assert!(ssh(&cfg, "off").forwarded_ports.is_empty());
    assert!(ssh(&cfg, "reset").forwarded_ports.is_empty());
}

#[test]
fn inherited_jumps_must_terminate_via_explicit_source_ssh_ids() {
    let header = "version: 8\nprofileDefaults: {ssh: {options: {host: peer.invalid}}}\ngroups: [{id: clients, defaults: {ssh: {options: {jumpHost: first}}}}]\nprofiles:\n  - {type: ssh, id: target, group: clients}\n";
    let cfg = import(&format!("{header}  - {{type: ssh, id: first, options: {{jumpHost: second}}}}\n  - {{type: ssh, id: second}}\n"));
    let hops = cfg.jump_chain("target").unwrap();
    assert_eq!(hops.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["second", "first"]);
    for broken in [
        "",
        "  - {type: local, id: first}\n",
        "  - {type: ssh, id: first, options: {socksProxyHost: PRIVATE_SOCKS, httpProxyHost: PRIVATE_HTTP}}\n",
        "  - {type: ssh, id: first, options: {jumpHost: target}}\n",
        "  - {type: ssh, id: first, options: {jumpHost: PRIVATE_MISSING}}\n",
        "  - {type: ssh, id: first, options: {jumpHost: first}}\n",
    ] { reject(&format!("{header}{broken}"), "jumpHost") }
    // Refuse a command on the hop itself, not just on the profile using it.
    reject_with(&format!("{header}  - {{type: ssh, id: first, options: {{proxyCommand: PRIVATE_COMMAND}}}}"),
        &["source row 2", "options.proxyCommand"]);
    let generated = header.replace("jumpHost: first", "jumpHost: 'ssh:imported:1'");
    reject(&format!("{generated}  - {{type: ssh, options: {{host: unrelated.invalid}}}}\n"), "jumpHost");
    // Inherited old name references cannot be treated as modern literal IDs.
    reject(&format!("{}  - {{type: ssh, id: first, name: Wrong namesake}}", header.replace("version: 8", "version: 2")), "jumpHost");
}

fn with_defaults(options: &str, own: &str) -> String {
    format!("version: 8\nprofileDefaults: {{ssh: {{options: {{{options}}}}}}}\nprofiles: [{{type: ssh, id: p, options: {{host: target.invalid{own}}}}}]\n")
}

#[test]
fn active_tabby_proxy_commands_never_become_native_shell_commands() {
    let explicit = with_defaults("", ", proxyCommand: 'PRIVATE_HELPER fixture'");
    let competing = with_defaults("httpProxyHost: proxy.invalid", ", proxyCommand: PRIVATE_HELPER");
    let grouped = "version: 8\ngroups: [{id: g, defaults: {ssh: {options: {proxyCommand: PRIVATE_HELPER}}}}]\nprofiles: [{type: ssh, group: g}]";
    let global = with_defaults("proxyCommand: PRIVATE_HELPER", "");
    for yaml in [explicit.as_str(), competing.as_str(), grouped, global.as_str()] {
        reject_with(yaml, &["source row 1", "options.proxyCommand", "shell", "manually"]);
    }
    // Malformed or whitespace-only options are not permission to connect directly.
    for cmd in ["'   '", "false", "[PRIVATE_HELPER]", "{program: PRIVATE_HELPER}"] {
        reject(&with_defaults("", &format!(", proxyCommand: {cmd}")), "options.proxyCommand");
    }
}

#[test]
fn only_the_effective_command_is_checked_and_other_routes_are_preserved() {
    let cfg = import(r#"version: 8
profileDefaults: {ssh: {options: {proxyCommand: PRIVATE_GLOBAL, socksProxyHost: global.invalid}}}
groups:
  - {id: cleared, defaults: {ssh: {options: {proxyCommand: null}}}}
  - {id: overridden, defaults: {ssh: {options: {proxyCommand: PRIVATE_GROUP, socksProxyHost: null, httpProxyHost: group.invalid}}}}
profiles:
  - {id: group-reset, type: ssh, group: cleared}
  - {id: profile-reset, type: ssh, group: overridden, options: {proxyCommand: ''}}
  - {id: null-reset, type: ssh, group: overridden, options: {proxyCommand: null}}
"#);
    for id in ["group-reset", "profile-reset", "null-reset"] {
        let route = ssh(&cfg, id);
        assert!(route.proxy_command.is_none());
        if id == "group-reset" {
            assert_eq!(route.socks_proxy_host.as_deref(), Some("global.invalid"));
            assert!(route.http_proxy_host.is_none());
        } else {
            assert!(route.socks_proxy_host.is_none());
            assert_eq!(route.http_proxy_host.as_deref(), Some("group.invalid"));
        }
    }
    assert!(!cfg.to_toml_string().unwrap().contains("PRIVATE"));
}

#[test]
fn a_manually_configured_native_toml_proxy_command_still_round_trips() {
    let config = Config::from_toml_str(r#"
version = 1
[[profiles]]
id = "fixture"
name = "Fixture"
type = "ssh"
[profiles.options]
host = "target.invalid"
proxy_command = "fixture-helper %h %p"
"#).unwrap();
    let reread = Config::from_toml_str(&config.to_toml_string().unwrap()).unwrap();
    assert_eq!(ssh(&reread, "fixture").proxy_command.as_deref(), Some("fixture-helper %h %p"));
}

#[test]
fn unrepresentable_effective_defaults_fail_before_any_output_and_never_print_values() {
    for (defaults, own, field) in [
        ("socksProxyHost: PRIVATE_HOST, socksProxyPort: 65558", "", "socksProxyPort"),
        ("httpProxyPort: [8181]", "", "httpProxyPort"),
        ("jumpHost: {key: PRIVATE_ID}", "", "jumpHost"),
        ("socksProxyHost: [PRIVATE_HOST]", "", "socksProxyHost"),
        ("proxyCommand: PRIVATE_COMMAND", "", "proxyCommand"),
        ("jumpHost: PRIVATE_GATEWAY", ", socksProxyHost: proxy.invalid", "transport"),
        ("forwardedPorts: [{type: Local, port: 3000, targetAddress: PRIVATE_HOST, targetPort: 65558}]", "", "targetPort"),
        ("forwardedPorts: [{type: Remote, port: 0, targetPort: 80}]", "", "targetAddress"),
    ] { reject(&with_defaults(defaults, own), field); }
    let cfg = import(&with_defaults("proxyCommand: PRIVATE_COMMAND, forwardedPorts: [false], httpProxyPort: 65558",
        ", proxyCommand: null, forwardedPorts: [], httpProxyPort: 8080"));
    assert!(ssh(&cfg,"p").proxy_command.is_none());
    assert_eq!(ssh(&cfg,"p").http_proxy_port, Some(8080));
}

#[test]
fn unresolved_merge_keys_cannot_hide_a_default_route() {
    for yaml in [
        "profileDefaults: {<<: {ssh: {options: {jumpHost: PRIVATE}}}}",
        "profileDefaults: {ssh: {<<: {options: {jumpHost: PRIVATE}}}}",
        "profileDefaults: {ssh: {options: {<<: {jumpHost: PRIVATE}}}}",
        "groups: [{id: g, defaults: {<<: {ssh: {options: {jumpHost: PRIVATE}}}}}]",
        "groups: [{<<: {id: g, defaults: {ssh: {options: {jumpHost: PRIVATE}}}}}]",
    ] { reject(&format!("version: 8\n{yaml}\nprofiles: [{{type: ssh, id: p, group: g, options: {{host: p.invalid}}}}]"), "merge"); }
}
