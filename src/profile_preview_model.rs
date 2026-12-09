//! Read-only projection of an in-memory saved profile. No connector, credentials,
//! filesystem access, logging, or launch arguments belong in this module.
use std::net::Ipv6Addr;

use purrminal_config::{Config, Parity, Profile, ProfileKind, SshOptions, TelnetInputMode, TelnetOutputMode, stop_bits::StopBits};

const LABEL_LIMIT: usize = 48;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PreviewError {
    DuplicateProfile,
    ProfileChanged,
    TargetPaneClosed,
    InvalidJumpRoute,
    InvalidTarget,
    InvalidJumpEndpoint,
    InvalidProxyEndpoint,
    EmptyProxyCommand,
    InvalidSerialDevice,
    UnsupportedSerialFraming,
}

impl PreviewError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::DuplicateProfile => "Duplicate ID · choose a unique profile",
            Self::ProfileChanged => "Profile changed · return to the list",
            Self::TargetPaneClosed => "Target pane closed",
            Self::InvalidJumpRoute => "Jump route invalid · review profile settings",
            Self::InvalidTarget => "Target host or port missing or invalid",
            Self::InvalidJumpEndpoint => "Jump host or port missing or invalid",
            Self::InvalidProxyEndpoint => "Proxy host or port missing or invalid",
            Self::EmptyProxyCommand => "Proxy command is empty",
            Self::InvalidSerialDevice => "Serial device or baud rate missing or invalid",
            Self::UnsupportedSerialFraming => "Saved serial framing is unsupported",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Placement {
    NewTab,
    SplitRight { tab_id: u64, pane_id: u64 },
}

/// Construct from a fresh lookup in the active tab's current pane tree. The
/// indices are one-based and are presentation only, never used as identity.
pub(crate) struct ResolvedSplit<'a> {
    pub(crate) tab_id: u64,
    pub(crate) pane_id: u64,
    pub(crate) tab_number: usize,
    pub(crate) pane_number: usize,
    pub(crate) tab_label: Option<&'a str>,
    pub(crate) would_restore_zoom: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PlacementView {
    NewTab,
    SplitRight {
        tab_number: usize,
        pane_number: usize,
        tab_label: Option<String>,
        would_restore_zoom: bool,
    },
}

/// Store only this stamp and display-safe projected data on the review screen.
/// Revalidate against current config/picker generations before rendering either.
/// Bump picker_generation for any query/filter/selection/placement change, even
/// if the same row becomes selected again. Do not capture a fresh stamp on retry.
pub(crate) struct PreviewOrigin {
    config_generation: u64,
    picker_generation: u64,
    row: usize,
    placement: Placement,
}

impl PreviewOrigin {
    pub(crate) fn new(
        config_generation: u64,
        picker_generation: u64,
        row: usize,
        placement: Placement,
    ) -> Self {
        Self { config_generation, picker_generation, row, placement }
    }

    pub(crate) fn placement(&self) -> Placement {
        self.placement
    }

    pub(crate) fn revalidate(
        &self,
        config_generation: u64,
        picker_generation: u64,
        selected_row: Option<usize>,
        resolved_split: Option<ResolvedSplit<'_>>,
    ) -> Result<PlacementView, PreviewError> {
        if self.config_generation != config_generation
            || self.picker_generation != picker_generation
            || Some(self.row) != selected_row
        {
            return Err(PreviewError::ProfileChanged);
        }
        match self.placement {
            Placement::NewTab => Ok(PlacementView::NewTab),
            Placement::SplitRight { tab_id, pane_id } => {
                let split = resolved_split
                    .filter(|split| {
                        split.tab_id == tab_id
                            && split.pane_id == pane_id
                            && split.tab_number > 0
                            && split.pane_number > 0
                    })
                    .ok_or(PreviewError::TargetPaneClosed)?;
                Ok(PlacementView::SplitRight {
                    tab_number: split.tab_number,
                    pane_number: split.pane_number,
                    tab_label: split.tab_label.and_then(|label| clean_label(label, None)),
                    would_restore_zoom: split.would_restore_zoom,
                })
            }
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct ConnectionPlan {
    pub(crate) name: String,
    pub(crate) profile_id: String,
    pub(crate) group: Option<String>,
    pub(crate) details: PlanDetails,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum PlanDetails {
    Local {
        configured_program: bool,
    },
    Ssh {
        /// Outermost SSH endpoint first, exact target last; only the first
        /// endpoint uses the separately described entry transport.
        hops: Vec<SshHop>,
        entry: EntryTransport,
        /// Saved policy only. No trust or reachability was tested.
        verify_host_keys: bool,
        agent_forwarding_configured: bool,
        target_port_forward_count: usize,
        ignored_proxy_count: usize,
    },
    Telnet {
        endpoint: String,
        input_mode: TelnetInputMode,
        output_mode: TelnetOutputMode,
    },
    Serial {
        device: SerialDevice,
        baudrate: u32,
    },
}

impl PlanDetails {
    pub(crate) fn type_label(&self) -> &'static str {
        match self {
            Self::Local { .. } => "Local",
            Self::Ssh { .. } => "SSH",
            Self::Telnet { .. } => "Telnet",
            Self::Serial { .. } => "Serial",
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct SshHop {
    pub(crate) name: String,
    pub(crate) endpoint: String,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum EntryTransport {
    Direct,
    Socks5 { endpoint: String },
    HttpConnect { endpoint: String },
    ProxyCommandHidden,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum SerialDevice {
    StandardName(String),
    PathHidden,
}

/// Pass only the currently visible selected row returned by ProfilePicker
/// (not user-entered text or a lookup by name). For duplicate-disabled rows,
/// the caller can render DuplicateProfile without obtaining a preview.
pub(crate) fn project(
    config: &Config,
    selected: &Profile,
) -> Result<ConnectionPlan, PreviewError> {
    let profile = match config.resolve_profile(&selected.id) {
        Err(_) => return Err(PreviewError::DuplicateProfile),
        Ok(Some(saved)) if saved == selected => saved,
        // The picker inserts the built-in default only when no saved row owns
        // its ID. A modified synthetic row or arbitrary absent ID is not valid.
        Ok(None) if matches!(selected.kind, ProfileKind::Local(_))
            && *selected == config.default_profile() => selected,
        _ => return Err(PreviewError::ProfileChanged),
    };
    let details = match &profile.kind {
        ProfileKind::Local(o) => PlanDetails::Local {
            configured_program: !o.command.trim().is_empty(),
        },
        ProfileKind::Telnet(o) => PlanDetails::Telnet {
            endpoint: endpoint_label(&o.host, o.port).ok_or(PreviewError::InvalidTarget)?,
            input_mode: o.input_mode,
            output_mode: o.output_mode,
        },
        ProfileKind::Serial(o) => {
            if o.port.trim().is_empty() || o.baudrate == 0 {
                return Err(PreviewError::InvalidSerialDevice);
            }
            if !(5..=8).contains(&o.databits) || o.stopbits == StopBits::OnePointFive
                || matches!(o.parity, Parity::Mark | Parity::Space)
            {
                return Err(PreviewError::UnsupportedSerialFraming);
            }
            PlanDetails::Serial { device: serial_device(&o.port), baudrate: o.baudrate }
        }
        ProfileKind::Ssh(target) => ssh_plan(config, profile, target)?,
    };
    let group = profile.group.as_deref().and_then(|id| {
        config.groups.iter().find(|g| g.id == id)
            .and_then(|group| clean_label(&group.name, None))
            .or_else(|| clean_label(id, None))
    });
    Ok(ConnectionPlan {
        name: clean_label(&profile.name, Some("Unnamed profile")).expect("static fallback"),
        profile_id: clean_label(&profile.id, Some("ID hidden")).expect("static fallback"),
        group,
        details,
    })
}

fn ssh_plan(config: &Config, profile: &Profile, target: &SshOptions) -> Result<PlanDetails, PreviewError> {
    let route = config.jump_chain(&profile.id).map_err(|_| PreviewError::InvalidJumpRoute)?;
    let mut hops = Vec::with_capacity(route.len() + 1);
    let mut entry = EntryTransport::Direct;
    let mut agent_forwarding_configured = false;
    let mut ignored_proxy_count = 0;
    for (index, node) in route.into_iter().chain(std::iter::once(profile)).enumerate() {
        let ProfileKind::Ssh(o) = &node.kind else { return Err(PreviewError::InvalidJumpRoute) };
        let endpoint = endpoint_label(&o.host, o.port).ok_or(if node.id == profile.id {
            PreviewError::InvalidTarget
        } else {
            PreviewError::InvalidJumpEndpoint
        })?;
        hops.push(SshHop {
            name: clean_label(&node.name, Some("Unnamed profile")).expect("static fallback"),
            endpoint,
        });
        agent_forwarding_configured |= o.agent_forward;
        if index == 0 {
            entry = entry_transport(o)?;
        } else if o.socks_proxy_host.is_some() || o.http_proxy_host.is_some() || o.proxy_command.is_some() {
            // Actual nested SSH opens direct-tcpip over the preceding
            // connection. Its private ignored settings never get projected.
            ignored_proxy_count += 1;
        }
    }
    Ok(PlanDetails::Ssh {
        hops,
        entry,
        verify_host_keys: config.ssh.verify_host_keys,
        agent_forwarding_configured,
        target_port_forward_count: target.forwarded_ports.len(),
        ignored_proxy_count,
    })
}

fn entry_transport(o: &SshOptions) -> Result<EntryTransport, PreviewError> {
    // Match SshConfig::build_profile, including a present but malformed
    // higher-priority value: never silently fall back to a different path.
    let endpoint = |host, port| endpoint_label(host, port).ok_or(PreviewError::InvalidProxyEndpoint);
    Ok(if let Some(host) = &o.socks_proxy_host {
        EntryTransport::Socks5 { endpoint: endpoint(host, o.socks_proxy_port.unwrap_or(1080))? }
    } else if let Some(host) = &o.http_proxy_host {
        EntryTransport::HttpConnect { endpoint: endpoint(host, o.http_proxy_port.unwrap_or(8080))? }
    } else if let Some(command) = &o.proxy_command {
        if command.trim().is_empty() { return Err(PreviewError::EmptyProxyCommand); }
        EntryTransport::ProxyCommandHidden
    } else {
        EntryTransport::Direct
    })
}

pub(crate) fn clean_label(raw: &str, fallback: Option<&str>) -> Option<String> {
    let displayable = |c: char| {
        !c.is_control()
            && !matches!(c, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{206f}' | '\u{2028}'..='\u{2029}')
    };
    // Strip outer blanks and hidden characters together, before the display budget:
    // padding inside direction markers must not consume the name or create a false ellipsis.
    let raw = raw.trim_matches(|c: char| c.is_whitespace() || !displayable(c));
    let mut chars = raw.chars().filter(|&c| displayable(c));
    let mut shown: String = chars.by_ref().take(LABEL_LIMIT).collect();
    if chars.next().is_some() {
        shown.pop();
        shown.push('…');
    }
    if shown.is_empty() { fallback.map(str::to_owned) } else { Some(shown) }
}

/// Accept IP literals and hostname-shaped text only. Malformed values are not
/// cleaned and echoed, which could otherwise leak a username, URL or path.
fn endpoint_label(host: &str, port: u16) -> Option<String> {
    if port == 0 || host.is_empty() || host.len() > 254 {
        return None;
    }
    if host.parse::<Ipv6Addr>().is_ok() {
        return Some(format!("[{host}]:{port}"));
    }
    let hostname = host.strip_suffix('.').unwrap_or(host);
    if hostname.len() > 253 || hostname.split('.').any(|label| {
        label.is_empty() || label.len() > 63
            || label.starts_with('-') || label.ends_with('-')
            || !label.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
    }) {
        return None;
    }
    Some(format!("{host}:{port}"))
}

fn serial_device(raw: &str) -> SerialDevice {
    let com = raw.get(..3).is_some_and(|prefix| prefix.eq_ignore_ascii_case("COM"))
        && raw.get(3..).is_some_and(|suffix| {
            !suffix.is_empty() && suffix.len() <= 5 && suffix.bytes().all(|b| b.is_ascii_digit())
        });
    if com {
        return SerialDevice::StandardName(raw.to_owned());
    }
    // Show only conventional numeric aliases. Arbitrary cu.usbserial-* and
    // tty* basenames, even directly below /dev, can include hardware IDs.
    let name = raw.strip_prefix("/dev/").unwrap_or(raw);
    let tty = name == "tty" || ["ttyUSB", "ttyACM", "ttyAMA", "ttyS", "tty"]
        .into_iter().any(|prefix| name.strip_prefix(prefix).is_some_and(|suffix| {
            !suffix.is_empty() && suffix.len() <= 5 && suffix.bytes().all(|b| b.is_ascii_digit())
        }));
    if tty { SerialDevice::StandardName(name.to_owned()) } else { SerialDevice::PathHidden }
}

#[cfg(test)]
mod tests {
    use super::*;
    use purrminal_config::{ForwardedPort, LocalOptions, PortForwardType, ProfileGroup, SerialOptions, TelnetOptions};

    fn ssh(id: &str, name: &str, host: &str, jump: Option<&str>) -> Profile {
        Profile::new(id, name, ProfileKind::Ssh(SshOptions {
            host: host.into(), jump_host: jump.map(str::to_owned), ..SshOptions::default()
        }))
    }

    fn ssh_options(profile: &mut Profile) -> &mut SshOptions {
        let ProfileKind::Ssh(o) = &mut profile.kind else { panic!("test expects SSH") };
        o
    }

    fn local(id: &str, name: &str) -> Profile {
        Profile::new(id, name, ProfileKind::Local(LocalOptions::default()))
    }

    #[test]
    fn identical_names_keep_exact_ids_and_stale_or_duplicate_never_resolve() {
        let a = local("local:a", "Shell");
        let b = local("local:b", "Shell");
        let mut c = Config { profiles: vec![a.clone(), b.clone()], ..Config::default() };
        assert_eq!(project(&c, &b).unwrap().profile_id, "local:b");
        assert_eq!(project(&c, &a).unwrap().profile_id, "local:a");
        c.profiles[1].name = "Edited after opening chooser".into();
        assert_eq!(project(&c, &b), Err(PreviewError::ProfileChanged));
        c.profiles[1] = a.clone();
        c.profiles[1].group = Some("filtered away".into());
        assert_eq!(project(&c, &a), Err(PreviewError::DuplicateProfile));
        assert_eq!(project(&c, &b), Err(PreviewError::ProfileChanged));
    }

    #[test]
    fn permits_only_the_exact_unsaved_builtin_default() {
        let remote = ssh("local:default", "Remote on reserved name", "never.invalid", None);
        let mut c = Config {
            profiles: vec![remote.clone(), remote.clone()],
            ..Config::default()
        };
        let synthetic = c.default_profile();
        assert_ne!(synthetic.id, remote.id);
        assert!(c.profile(&synthetic.id).is_none());
        assert!(matches!(project(&c, &synthetic).unwrap().details,
            PlanDetails::Local { configured_program: false }));
        let mut fake = synthetic.clone();
        fake.name = "Unsaved variant".into();
        assert_eq!(project(&c, &fake), Err(PreviewError::ProfileChanged));
        assert_eq!(project(&c, &remote), Err(PreviewError::DuplicateProfile));
        let absent = ssh("ssh:absent", "No remote fallback", "never.invalid", None);
        assert_eq!(project(&c, &absent), Err(PreviewError::ProfileChanged));
        c.profiles.pop();
        assert_eq!(project(&c, &synthetic), Err(PreviewError::ProfileChanged));
        assert!(matches!(project(&c, &remote).unwrap().details, PlanDetails::Ssh { .. }));
    }

    #[test]
    fn route_follows_outermost_first_and_reveals_only_intended_fields() {
        let mut outer = ssh("outer", "Gw\u{202e}甲\n", "gw.invalid", None);
        let outer_opts = ssh_options(&mut outer);
        outer_opts.socks_proxy_host = Some("entry.invalid".into());
        outer_opts.http_proxy_host = Some("SECRET-lower-precedence.invalid".into());
        outer_opts.proxy_command = Some("SECRET-proxy-command".into());
        let mut middle = ssh("middle", "Relay", "2001:db8::4", Some("outer"));
        ssh_options(&mut middle).agent_forward = true;
        let mut target = ssh("target", &"工".repeat(60), "target.invalid", Some("middle"));
        target.group = Some("g1".into());
        let target_opts = ssh_options(&mut target);
        target_opts.port = 2222;
        target_opts.user = "SECRET-user".into();
        target_opts.private_keys = vec!["SECRET-private-key".into()];
        target_opts.cwd = Some("SECRET-working-directory".into());
        target_opts.socks_proxy_host = Some("SECRET-unused-proxy".into());
        target_opts.forwarded_ports.push(ForwardedPort {
            kind: PortForwardType::Local, host: "SECRET-bind".into(), port: 8080,
            target_address: "SECRET-forward-target".into(), target_port: 80,
            description: "SECRET-forward-description".into(),
        });
        let mut c = Config {
            profiles: vec![target.clone(), middle, outer],
            groups: vec![ProfileGroup { id: "g1".into(), name: "测试\u{2067}组".into(), ..ProfileGroup::default() }],
            ..Config::default()
        };
        c.ssh.verify_host_keys = false;
        c.ssh.known_hosts_file = Some("SECRET-known-hosts".into());
        c.ssh.agent_socket = Some("SECRET-agent-socket".into());
        let actual = project(&c, &target).unwrap();
        assert_eq!(actual.name.chars().count(), LABEL_LIMIT);
        assert!(actual.name.ends_with('…'));
        assert_eq!(actual.group.as_deref(), Some("测试组"));
        assert_eq!(actual.details.type_label(), "SSH");
        assert_eq!(actual.details, PlanDetails::Ssh {
            hops: vec![
                SshHop { name: "Gw甲".into(), endpoint: "gw.invalid:22".into() },
                SshHop { name: "Relay".into(), endpoint: "[2001:db8::4]:22".into() },
                SshHop { name: actual.name.clone(), endpoint: "target.invalid:2222".into() },
            ],
            entry: EntryTransport::Socks5 { endpoint: "entry.invalid:1080".into() },
            verify_host_keys: false,
            agent_forwarding_configured: true,
            target_port_forward_count: 1,
            ignored_proxy_count: 1,
        });
        assert!(!format!("{actual:?}").contains("SECRET"));
    }

    #[test]
    fn priority_default_ports_and_malformed_preferred_proxy_do_not_fall_through() {
        let mut o = SshOptions::default();
        assert_eq!(entry_transport(&o), Ok(EntryTransport::Direct));
        o.proxy_command = Some("  ".into());
        assert_eq!(entry_transport(&o), Err(PreviewError::EmptyProxyCommand));
        o.proxy_command = Some("SECRET-cmd".into());
        assert_eq!(entry_transport(&o), Ok(EntryTransport::ProxyCommandHidden));
        o.http_proxy_host = Some("2001:db8::2".into());
        assert_eq!(entry_transport(&o), Ok(EntryTransport::HttpConnect { endpoint: "[2001:db8::2]:8080".into() }));
        o.http_proxy_port = Some(8081);
        assert_eq!(entry_transport(&o), Ok(EntryTransport::HttpConnect { endpoint: "[2001:db8::2]:8081".into() }));
        o.socks_proxy_host = Some("proxy.invalid".into());
        o.socks_proxy_port = Some(0);
        assert_eq!(entry_transport(&o), Err(PreviewError::InvalidProxyEndpoint));
        o.socks_proxy_port = Some(1081);
        o.socks_proxy_host = Some("secret@proxy.invalid".into());
        assert_eq!(entry_transport(&o), Err(PreviewError::InvalidProxyEndpoint));
    }

    #[test]
    fn all_invalid_jump_chains_have_the_same_redacted_error() {
        let a = ssh("target", "T", "target.invalid", Some("SECRET"));
        let bad: Vec<Vec<Profile>> = vec![
            vec![],
            vec![local("SECRET", "Not SSH")],
            vec![ssh("SECRET", "Cycle", "jump.invalid", Some("target"))],
            vec![ssh("SECRET", "One", "one.invalid", None), ssh("SECRET", "Two", "two.invalid", None)],
        ];
        for mut nodes in bad {
            nodes.push(a.clone());
            let c = Config { profiles: nodes, ..Config::default() };
            let error = project(&c, &a).unwrap_err();
            assert_eq!(error, PreviewError::InvalidJumpRoute);
            assert!(!error.message().contains("SECRET"));
        }
    }

    #[test]
    fn malformed_target_hop_and_bracketed_ipv6_are_distinguished() {
        for host in ["user@target.invalid", "https://target.invalid", "/home/private",
            "bad host", "target.invalid\t", "evil\u{202e}test", "9:99", "[not-ip]", "host..invalid"]
        {
            assert_eq!(endpoint_label(host, 22), None, "{host}");
        }
        assert_eq!(endpoint_label("[::1]", 22), None);
        assert_eq!(endpoint_label("::1", 22).as_deref(), Some("[::1]:22"));
        assert_eq!(endpoint_label("server.local.", 22).as_deref(), Some("server.local.:22"));
        assert_eq!(endpoint_label("target.invalid", 0), None);
        let mut target = ssh("target", "T", "target.invalid", Some("jump"));
        let jump = ssh("jump", "J", "", None);
        let mut c = Config { profiles: vec![target.clone(), jump], ..Config::default() };
        assert_eq!(project(&c, &target), Err(PreviewError::InvalidJumpEndpoint));
        ssh_options(&mut c.profiles[1]).host = "jump.invalid".into();
        ssh_options(&mut target).port = 0;
        c.profiles[0] = target.clone();
        assert_eq!(project(&c, &target), Err(PreviewError::InvalidTarget));
    }

    #[test]
    fn local_serial_and_telnet_do_not_show_private_options() {
        let mut local = local("local:custom", "Shell");
        let ProfileKind::Local(o) = &mut local.kind else { unreachable!() };
        o.command = "/private/SECRET-program".into();
        o.args = vec!["SECRET-arg".into()];
        o.cwd = Some("SECRET-cwd".into());
        o.env.insert("SECRET-env-key".into(), "SECRET-env-value".into());
        let mut serial = Profile::new("serial:custom", "Device", ProfileKind::Serial(SerialOptions {
            port: "/private/SECRET/ttySECRET".into(), ..SerialOptions::default()
        }));
        let telnet = Profile::new("telnet:lab", "Plaintext", ProfileKind::Telnet(TelnetOptions {
            host: "lab.invalid".into(), ..TelnetOptions::default()
        }));
        let mut c = Config { profiles: vec![local.clone(), serial.clone(), telnet.clone()], ..Config::default() };
        let local = project(&c, &local).unwrap();
        assert_eq!(local.details, PlanDetails::Local { configured_program: true });
        assert!(!format!("{local:?}").contains("SECRET"));
        let serial_plan = project(&c, &serial).unwrap();
        assert_eq!(serial_plan.details, PlanDetails::Serial { device: SerialDevice::PathHidden, baudrate: 115_200 });
        assert!(!format!("{serial_plan:?}").contains("SECRET"));
        let ProfileKind::Serial(o) = &mut serial.kind else { unreachable!() };
        o.baudrate = 0;
        c.profiles[1] = serial.clone();
        assert_eq!(project(&c, &serial), Err(PreviewError::InvalidSerialDevice));
        assert_eq!(project(&c, &telnet).unwrap().details, PlanDetails::Telnet {
            endpoint: "lab.invalid:23".into(), input_mode: TelnetInputMode::LocalEcho, output_mode: TelnetOutputMode::Normal,
        });
        let mut telnet_line = telnet.clone();
        let ProfileKind::Telnet(options) = &mut telnet_line.kind else { unreachable!() };
        options.input_mode = TelnetInputMode::ReadlineHex;
        options.output_mode = TelnetOutputMode::Hex;
        c.profiles[2] = telnet_line.clone();
        assert_eq!(project(&c, &telnet_line).unwrap().details, PlanDetails::Telnet {
            endpoint: "lab.invalid:23".into(), input_mode: TelnetInputMode::ReadlineHex, output_mode: TelnetOutputMode::Hex,
        });
        assert_eq!(serial_device("COM32"), SerialDevice::StandardName("COM32".into()));
        assert_eq!(serial_device("/dev/ttyUSB0"), SerialDevice::StandardName("ttyUSB0".into()));
        assert_eq!(serial_device("/dev/serial/by-id/SECRET"), SerialDevice::PathHidden);
        assert_eq!(serial_device("/dev/cu.usbserial-FIXTURE"), SerialDevice::PathHidden);
        assert_eq!(serial_device("/dev/ttyFIXTURE"), SerialDevice::PathHidden);
    }

    #[test]
    fn serial_preview_rejects_known_unsupported_framing_without_opening_a_device() {
        for options in [
            SerialOptions { databits: 9, ..SerialOptions::default() },
            SerialOptions { stopbits: StopBits::OnePointFive, ..SerialOptions::default() },
            SerialOptions { parity: Parity::Mark, ..SerialOptions::default() },
            SerialOptions { parity: Parity::Space, ..SerialOptions::default() },
        ] {
            let p = Profile::new("serial:lab", "Device", ProfileKind::Serial(SerialOptions {
                port: "COM4".into(), ..options
            }));
            let c = Config { profiles: vec![p.clone()], ..Config::default() };
            assert_eq!(project(&c, &p), Err(PreviewError::UnsupportedSerialFraming));
        }
    }

    #[test]
    fn generations_and_exact_split_identity_prevent_silent_retarget() {
        let origin = PreviewOrigin::new(4, 9, 2, Placement::SplitRight { tab_id: 7, pane_id: 10 });
        assert_eq!(origin.placement(), Placement::SplitRight { tab_id: 7, pane_id: 10 });
        let fresh = |tab_id, pane_id| Some(ResolvedSplit {
            tab_id, pane_id, tab_number: 3, pane_number: 2, tab_label: Some("项目\u{202e}"),
            would_restore_zoom: true,
        });
        for (config, picker, row) in [(5, 9, Some(2)), (4, 10, Some(2)), (4, 9, Some(3)), (4, 9, None)] {
            assert_eq!(origin.revalidate(config, picker, row, fresh(7, 10)), Err(PreviewError::ProfileChanged));
        }
        for split in [None, fresh(8, 10), fresh(7, 11)] {
            assert_eq!(origin.revalidate(4, 9, Some(2), split), Err(PreviewError::TargetPaneClosed));
        }
        assert_eq!(origin.revalidate(4, 9, Some(2), fresh(7, 10)), Ok(PlacementView::SplitRight {
            tab_number: 3, pane_number: 2, tab_label: Some("项目".into()), would_restore_zoom: true,
        }));
        let new_tab = PreviewOrigin::new(4, 9, 2, Placement::NewTab);
        assert_eq!(new_tab.revalidate(4, 9, Some(2), None), Ok(PlacementView::NewTab));
    }
}
