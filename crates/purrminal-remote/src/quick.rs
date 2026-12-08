//! Quick connect bar parsing.
//!
//! Accepted forms (whitespace-trimmed):
//!
//! * `host`, `user@host`, `user@host:2222`, `host:2222`
//! * `[::1]`, `user@[fe80::1]:2222` (bracketed IPv6), bare `::1`
//! * `ssh://user@host:port`, `user@host -p 2222`
//! * `telnet://host[:port]`, `telnet host [port]`
//! * `serial:/dev/ttyUSB0[@115200]`, `COM3@9600`, `/dev/ttyS0`

use std::borrow::Cow;

use purrminal_config::{Profile, ProfileKind, SerialOptions, SshOptions, TelnetOptions};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuickTarget {
    Ssh { user: Option<String>, host: String, port: u16 },
    Telnet { host: String, port: u16 },
    Serial { port: String, baud: Option<u32> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuickError {
    Empty,
    BadPort(String),
    BadHost(String),
    BadBaud(String),
}

impl std::fmt::Display for QuickError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => f.write_str("type user@host:port"),
            Self::BadPort(p) => write!(f, "port \"{p}\" must be 1-65535"),
            Self::BadHost(h) => write!(f, "\"{h}\" is not a valid host"),
            Self::BadBaud(b) => write!(f, "baud rate \"{b}\" is not a number"),
        }
    }
}

fn port(s: &str) -> Result<u16, QuickError> {
    match s.parse::<u16>() {
        Ok(p) if p > 0 => Ok(p),
        _ => Err(QuickError::BadPort(s.into())),
    }
}

fn valid_host(h: &str) -> bool {
    !h.is_empty()
        && h.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '%'))
        && !h.starts_with('-')
}

/// Splits `host[:port]` with IPv6 support. Returns `(host, port)`.
fn host_port(s: &str, default: u16) -> Result<(String, u16), QuickError> {
    if let Some(rest) = s.strip_prefix('[') {
        let (h, tail) = rest.split_once(']').ok_or_else(|| QuickError::BadHost(s.into()))?;
        let p = match tail {
            "" => default,
            t => port(t.strip_prefix(':').ok_or_else(|| QuickError::BadHost(s.into()))?)?,
        };
        if !valid_host(h) {
            return Err(QuickError::BadHost(h.into()));
        }
        return Ok((h.into(), p));
    }
    // More than one ':' and no brackets: a bare IPv6 address.
    let (h, p) = match s.matches(':').count() {
        0 => (s, default),
        1 => {
            let (h, p) = s.split_once(':').unwrap();
            (h, port(p)?)
        }
        _ => (s, default),
    };
    if !valid_host(h) {
        return Err(QuickError::BadHost(h.into()));
    }
    Ok((h.into(), p))
}

/// `/dev/ttyUSB0`, `COM3`, or any absolute path (pty links such as
/// `/tmp/vport0` from socat): an SSH destination never starts with `/`.
fn looks_serial(s: &str) -> bool {
    let upper = s.to_ascii_uppercase();
    s.starts_with('/')
        || (upper.starts_with("COM") && upper[3..].split('@').next().is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())))
}

fn serial(s: &str) -> Result<QuickTarget, QuickError> {
    let (p, baud) = match s.rsplit_once('@') {
        Some((p, b)) => (p, Some(b.parse::<u32>().map_err(|_| QuickError::BadBaud(b.into()))?)),
        None => (s, None),
    };
    if p.is_empty() {
        return Err(QuickError::Empty);
    }
    Ok(QuickTarget::Serial { port: p.into(), baud })
}

pub fn parse_quick(input: &str) -> Result<QuickTarget, QuickError> {
    let s = input.trim();
    if s.is_empty() {
        return Err(QuickError::Empty);
    }
    if let Some(rest) = s.strip_prefix("serial:") {
        return serial(rest.trim());
    }
    if looks_serial(s) {
        return serial(s);
    }
    if let Some(rest) = s.strip_prefix("telnet://") {
        let (host, port) = host_port(rest.trim_end_matches('/'), 23)?;
        return Ok(QuickTarget::Telnet { host, port });
    }
    let words: Vec<&str> = s.split_whitespace().collect();
    if words.first() == Some(&"telnet") {
        let host = words.get(1).ok_or(QuickError::Empty)?;
        let (host, mut p) = host_port(host, 23)?;
        if let Some(w) = words.get(2) {
            p = port(w)?;
        }
        return Ok(QuickTarget::Telnet { host, port: p });
    }
    // ssh: optional "ssh" word, optional "-p N" anywhere, one destination.
    let mut dest = None;
    let mut explicit_port = None;
    let mut it = words.iter().copied().peekable();
    if it.peek() == Some(&"ssh") {
        it.next();
    }
    while let Some(w) = it.next() {
        if w == "-p" {
            explicit_port = Some(port(it.next().ok_or(QuickError::BadPort(String::new()))?)?);
        } else if let Some(p) = w.strip_prefix("-p") {
            explicit_port = Some(port(p)?);
        } else if dest.is_none() {
            dest = Some(w);
        } else {
            return Err(QuickError::BadHost(w.into()));
        }
    }
    let dest = dest.ok_or(QuickError::Empty)?;
    let dest = dest.strip_prefix("ssh://").unwrap_or(dest).trim_end_matches('/');
    let (user, hp) = match dest.rsplit_once('@') {
        Some((u, h)) if !u.is_empty() => (Some(u.to_string()), h),
        Some((_, h)) => (None, h),
        None => (None, dest),
    };
    let (host, p) = host_port(hp, 22)?;
    Ok(QuickTarget::Ssh { user, host, port: explicit_port.unwrap_or(p) })
}

// The parser stores hosts without brackets. Keep the literal spelling (including
// a zone suffix) but delimit colon-bearing hosts when showing an endpoint.
fn display_host(host: &str) -> Cow<'_, str> {
    if host.contains(':') { Cow::Owned(format!("[{host}]")) } else { Cow::Borrowed(host) }
}

impl QuickTarget {
    /// Short Quick Connect preview, with brackets delimiting IPv6 hosts.
    pub fn label(&self) -> String {
        match self {
            Self::Ssh { user, host, port } => {
                let h = display_host(host);
                let u = user.as_deref().map(|u| format!("{u}@")).unwrap_or_default();
                if *port == 22 { format!("{u}{h}") } else { format!("{u}{h}:{port}") }
            }
            Self::Telnet { host, port } => format!("telnet://{}:{port}", display_host(host)),
            Self::Serial { port, baud } => match baud {
                Some(b) => format!("{port}@{b}"),
                None => port.clone(),
            },
        }
    }

    /// An ad-hoc (unsaved) profile. `default_user` fills a missing SSH user.
    pub fn to_profile(&self, default_user: &str) -> Profile {
        // Telnet profile IDs and titles predate bracketed IPv6 previews.
        // Retain that spelling so existing Recents still refer to the same ID.
        let name = match self {
            Self::Telnet { host, port } => format!("telnet://{host}:{port}"),
            _ => self.label(),
        };
        let id = format!("quick:{name}");
        let kind = match self {
            Self::Ssh { user, host, port } => ProfileKind::Ssh(SshOptions {
                host: host.clone(),
                port: *port,
                user: user.clone().unwrap_or_else(|| default_user.to_string()),
                ..Default::default()
            }),
            Self::Telnet { host, port } => ProfileKind::Telnet(TelnetOptions { host: host.clone(), port: *port, ..Default::default() }),
            Self::Serial { port, baud } => {
                let mut o = SerialOptions { port: port.clone(), ..Default::default() };
                if let Some(b) = baud {
                    o.baudrate = *b;
                }
                ProfileKind::Serial(o)
            }
        };
        Profile::new(&id, &name, kind)
    }
}

/// The local user name, used when the quick connect input has none.
pub fn local_user() -> String {
    std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_else(|_| "root".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ssh(user: Option<&str>, host: &str, port: u16) -> QuickTarget {
        QuickTarget::Ssh { user: user.map(Into::into), host: host.into(), port }
    }

    #[test]
    fn absolute_paths_are_serial_ports() {
        assert_eq!(parse_quick("/tmp/vport0@9600"), Ok(QuickTarget::Serial { port: "/tmp/vport0".into(), baud: Some(9600) }));
        assert_eq!(parse_quick("/run/pty/a"), Ok(QuickTarget::Serial { port: "/run/pty/a".into(), baud: None }));
    }

    #[test]
    fn ssh_forms() {
        assert_eq!(parse_quick("example.com"), Ok(ssh(None, "example.com", 22)));
        assert_eq!(parse_quick("  root@10.0.0.2 "), Ok(ssh(Some("root"), "10.0.0.2", 22)));
        assert_eq!(parse_quick("deploy@box:2222"), Ok(ssh(Some("deploy"), "box", 2222)));
        assert_eq!(parse_quick("box:2200"), Ok(ssh(None, "box", 2200)));
        assert_eq!(parse_quick("ssh://me@h.io:2022/"), Ok(ssh(Some("me"), "h.io", 2022)));
        assert_eq!(parse_quick("ssh me@h -p 2201"), Ok(ssh(Some("me"), "h", 2201)));
        assert_eq!(parse_quick("-p2201 me@h"), Ok(ssh(Some("me"), "h", 2201)));
        assert_eq!(parse_quick("first.last@corp@bastion"), Ok(ssh(Some("first.last@corp"), "bastion", 22)));
        assert_eq!(parse_quick("@host"), Ok(ssh(None, "host", 22)));
    }

    #[test]
    fn ipv6() {
        assert_eq!(parse_quick("[::1]"), Ok(ssh(None, "::1", 22)));
        assert_eq!(parse_quick("u@[fe80::1%eth0]:2222"), Ok(ssh(Some("u"), "fe80::1%eth0", 2222)));
        assert_eq!(parse_quick("::1"), Ok(ssh(None, "::1", 22)));
        assert_eq!(parse_quick("[::1]:0"), Err(QuickError::BadPort("0".into())));
        assert!(parse_quick("[::1").is_err());
        assert_eq!(ssh(Some("u"), "::1", 2222).label(), "u@[::1]:2222");
    }

    #[test]
    fn ipv6_preview_round_trips_without_reinterpreting_the_endpoint() {
        for (input, preview, previous_name) in [
            ("telnet://[::1]:2323", "telnet://[::1]:2323", "telnet://::1:2323"),
            ("telnet ::1", "telnet://[::1]:23", "telnet://::1:23"),
            ("telnet://::1:2323", "telnet://[::1:2323]:23", "telnet://::1:2323:23"),
            ("telnet fe80::A%eth0 24", "telnet://[fe80::A%eth0]:24", "telnet://fe80::A%eth0:24"),
            ("telnet://[::ffff:192.0.2.1]:65535", "telnet://[::ffff:192.0.2.1]:65535", "telnet://::ffff:192.0.2.1:65535"),
            ("2001:db8::1", "[2001:db8::1]", "[2001:db8::1]"),
            ("ssh://u@[fe80::A%eth0]:2222", "u@[fe80::A%eth0]:2222", "u@[fe80::A%eth0]:2222"),
        ] {
            let target = parse_quick(input).unwrap();
            assert_eq!(target.label(), preview, "{input}");
            assert_eq!(parse_quick(preview).unwrap(), target, "{input}");
            let profile = target.to_profile("local");
            assert_eq!(profile.name, previous_name, "{input}");
            assert_eq!(profile.id, format!("quick:{previous_name}"), "{input}");
        }
    }

    #[test]
    fn ordinary_quick_labels_and_profile_ids_do_not_change() {
        for (input, label) in [
            ("telnet://router.invalid", "telnet://router.invalid:23"),
            ("telnet 192.0.2.1 2323", "telnet://192.0.2.1:2323"),
            ("deploy@router.invalid:2222", "deploy@router.invalid:2222"),
            ("192.0.2.1", "192.0.2.1"),
            ("serial:/dev/example", "/dev/example"),
            ("COM99@9600", "COM99@9600"),
        ] {
            let target = parse_quick(input).unwrap();
            assert_eq!(target.label(), label);
            assert_eq!(parse_quick(label).unwrap(), target);
            let profile = target.to_profile("local");
            assert_eq!(profile.name, label);
            assert_eq!(profile.id, format!("quick:{label}"));
        }
    }

    #[test]
    fn errors() {
        assert_eq!(parse_quick("   "), Err(QuickError::Empty));
        assert_eq!(parse_quick("h:99999"), Err(QuickError::BadPort("99999".into())));
        assert_eq!(parse_quick("h:abc"), Err(QuickError::BadPort("abc".into())));
        assert_eq!(parse_quick("u@"), Err(QuickError::BadHost("".into())));
        assert_eq!(parse_quick("a b"), Err(QuickError::BadHost("b".into())));
        assert_eq!(parse_quick("bad/host"), Err(QuickError::BadHost("bad/host".into())));
        assert_eq!(parse_quick("ssh h -p"), Err(QuickError::BadPort(String::new())));
    }

    #[test]
    fn telnet_and_serial() {
        assert_eq!(parse_quick("telnet://router"), Ok(QuickTarget::Telnet { host: "router".into(), port: 23 }));
        assert_eq!(parse_quick("telnet://router:2323"), Ok(QuickTarget::Telnet { host: "router".into(), port: 2323 }));
        assert_eq!(parse_quick("telnet sw1 2001"), Ok(QuickTarget::Telnet { host: "sw1".into(), port: 2001 }));
        assert_eq!(parse_quick("/dev/ttyUSB0@115200"), Ok(QuickTarget::Serial { port: "/dev/ttyUSB0".into(), baud: Some(115200) }));
        assert_eq!(parse_quick("serial:/dev/ttyS1"), Ok(QuickTarget::Serial { port: "/dev/ttyS1".into(), baud: None }));
        assert_eq!(parse_quick("COM3@9600"), Ok(QuickTarget::Serial { port: "COM3".into(), baud: Some(9600) }));
        assert_eq!(parse_quick("/dev/ttyS0@fast"), Err(QuickError::BadBaud("fast".into())));
        // "COMPANY" is a host, not a serial port.
        assert_eq!(parse_quick("company"), Ok(ssh(None, "company", 22)));
    }

    #[test]
    fn profiles() {
        let p = parse_quick("db:2222").unwrap().to_profile("jules");
        assert_eq!(p.id, "quick:db:2222");
        let ProfileKind::Ssh(o) = &p.kind else { panic!() };
        assert_eq!((o.user.as_str(), o.host.as_str(), o.port), ("jules", "db", 2222));
        let p = parse_quick("/dev/ttyACM0@57600").unwrap().to_profile("x");
        let ProfileKind::Serial(o) = &p.kind else { panic!() };
        assert_eq!(o.baudrate, 57600);
        let p = parse_quick("telnet://r1").unwrap().to_profile("x");
        assert_eq!(p.type_name(), "telnet");
    }
}
