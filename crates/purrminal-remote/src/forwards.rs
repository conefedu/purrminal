//! Port forward specs as typed in the profile editor, OpenSSH style:
//! `L [bind:]port:host:hostport`, `R [bind:]port:host:hostport`,
//! `D [bind:]port` (a leading `-` is accepted: `-L 8080:db:5432`).

use purrminal_config::{ForwardedPort, PortForwardType};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardError(pub String);

impl std::fmt::Display for ForwardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn port(s: &str, what: &str, allow_zero: bool) -> Result<u16, ForwardError> {
    match s.trim().parse::<u16>() {
        Ok(0) if !allow_zero => Err(ForwardError(format!("{what} port must be 1-65535"))),
        Ok(p) => Ok(p),
        Err(_) => Err(ForwardError(format!("{what} port \"{s}\" is not a number"))),
    }
}

/// Splits on ':' but keeps `[v6]` together.
fn fields(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut depth = 0;
    for c in s.chars() {
        match c {
            '[' => depth += 1,
            ']' => depth -= 1,
            ':' if depth == 0 => {
                out.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        if c != '[' && c != ']' {
            cur.push(c);
        }
    }
    out.push(cur);
    out
}

pub fn parse(spec: &str) -> Result<ForwardedPort, ForwardError> {
    let s = spec.trim();
    let s = s.strip_prefix('-').unwrap_or(s);
    let (k, rest) = s.split_at(s.chars().next().map(char::len_utf8).unwrap_or(0));
    let kind = match k.to_ascii_uppercase().as_str() {
        "L" => PortForwardType::Local,
        "R" => PortForwardType::Remote,
        "D" => PortForwardType::Dynamic,
        _ => return Err(ForwardError("start with L (local), R (remote) or D (SOCKS)".into())),
    };
    let (rest, description) = match rest.split_once('#') {
        Some((r, d)) => (r, d.trim().to_string()),
        None => (rest, String::new()),
    };
    let f = fields(rest.trim());
    let default_bind = "127.0.0.1".to_string();
    let fp = |host: String, p: u16, th: String, tp: u16| ForwardedPort { kind, host, port: p, target_address: th, target_port: tp, description: description.clone() };
    match (kind, f.len()) {
        (PortForwardType::Dynamic, 1) => Ok(fp(default_bind, port(&f[0], "listen", true)?, String::new(), 0)),
        (PortForwardType::Dynamic, 2) => Ok(fp(f[0].clone(), port(&f[1], "listen", true)?, String::new(), 0)),
        (PortForwardType::Dynamic, _) => Err(ForwardError("SOCKS forward is D [bind:]port".into())),
        (_, 3) => Ok(fp(default_bind, port(&f[0], "listen", true)?, nonempty(&f[1])?, port(&f[2], "target", false)?)),
        (_, 4) => Ok(fp(f[0].clone(), port(&f[1], "listen", true)?, nonempty(&f[2])?, port(&f[3], "target", false)?)),
        _ => Err(ForwardError("expected [bind:]port:host:hostport".into())),
    }
}

fn nonempty(h: &str) -> Result<String, ForwardError> {
    let h = h.trim();
    if h.is_empty() {
        Err(ForwardError("target host is empty".into()))
    } else {
        Ok(h.into())
    }
}

fn host(h: &str) -> String {
    if h.contains(':') { format!("[{h}]") } else { h.to_string() }
}

/// Back to the editable spec form (inverse of [`parse`]).
pub fn format(f: &ForwardedPort) -> String {
    let bind = if f.host == "127.0.0.1" || f.host.is_empty() { String::new() } else { format!("{}:", host(&f.host)) };
    let mut s = match f.kind {
        PortForwardType::Dynamic => format!("D {bind}{}", f.port),
        k => format!("{} {bind}{}:{}:{}", if k == PortForwardType::Local { "L" } else { "R" }, f.port, host(&f.target_address), f.target_port),
    };
    if !f.description.is_empty() {
        s.push_str(&format!(" # {}", f.description));
    }
    s
}

/// One-line human description with an arrow (`:8080 → db:5432`).
pub fn describe(f: &ForwardedPort) -> String {
    let listen = format!("{}:{}", host(&f.host), if f.port == 0 { "auto".to_string() } else { f.port.to_string() });
    match f.kind {
        PortForwardType::Local => format!("local {listen} → {}:{}", host(&f.target_address), f.target_port),
        PortForwardType::Remote => format!("remote {listen} → {}:{}", host(&f.target_address), f.target_port),
        PortForwardType::Dynamic => format!("socks {listen}"),
    }
}

/// Listen-address conflicts between forwards of the same side (index pairs).
pub fn conflicts(list: &[ForwardedPort]) -> Vec<(usize, usize)> {
    let side = |k: PortForwardType| k == PortForwardType::Remote;
    let mut out = vec![];
    for i in 0..list.len() {
        for j in i + 1..list.len() {
            let (a, b) = (&list[i], &list[j]);
            if a.port != 0 && a.port == b.port && side(a.kind) == side(b.kind) && a.host == b.host {
                out.push((i, j));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openssh_forms() {
        let f = parse("L 8080:db:5432").unwrap();
        assert_eq!((f.kind, f.host.as_str(), f.port, f.target_address.as_str(), f.target_port), (PortForwardType::Local, "127.0.0.1", 8080, "db", 5432));
        let f = parse("-L 0.0.0.0:8080:localhost:80 # web").unwrap();
        assert_eq!((f.host.as_str(), f.description.as_str()), ("0.0.0.0", "web"));
        let f = parse("r 9000:localhost:3000").unwrap();
        assert_eq!(f.kind, PortForwardType::Remote);
        let f = parse("D 1080").unwrap();
        assert_eq!((f.kind, f.port, f.target_port), (PortForwardType::Dynamic, 1080, 0));
        let f = parse("L [::1]:8080:[fe80::2]:22").unwrap();
        assert_eq!((f.host.as_str(), f.target_address.as_str()), ("::1", "fe80::2"));
        let f = parse("L 0:db:5432").unwrap();
        assert_eq!(f.port, 0, "0 = ephemeral listen port");
    }

    #[test]
    fn rejects_bad_specs() {
        assert!(parse("X 1:2:3").is_err());
        assert!(parse("").is_err());
        assert_eq!(parse("L 8080:db").unwrap_err().0, "expected [bind:]port:host:hostport");
        assert_eq!(parse("L 8080::5432").unwrap_err().0, "target host is empty");
        assert_eq!(parse("L 8080:db:0").unwrap_err().0, "target port must be 1-65535");
        assert_eq!(parse("L x:db:1").unwrap_err().0, "listen port \"x\" is not a number");
        assert!(parse("D 1:2:3").is_err());
    }

    #[test]
    fn format_roundtrips() {
        for s in ["L 8080:db:5432", "R 0.0.0.0:9000:localhost:3000", "D 1080", "L [::1]:80:[fe80::2]:8080 # v6", "D 0.0.0.0:1080"] {
            assert_eq!(format(&parse(s).unwrap()), s);
        }
        assert_eq!(describe(&parse("L 0:db:5432").unwrap()), "local 127.0.0.1:auto → db:5432");
        assert_eq!(describe(&parse("D 1080").unwrap()), "socks 127.0.0.1:1080");
    }

    #[test]
    fn finds_conflicts() {
        let l = vec![parse("L 8080:a:1").unwrap(), parse("D 8080").unwrap(), parse("R 8080:b:2").unwrap(), parse("L 0:c:3").unwrap(), parse("L 0:d:4").unwrap()];
        assert_eq!(conflicts(&l), vec![(0, 1)]);
    }
}
