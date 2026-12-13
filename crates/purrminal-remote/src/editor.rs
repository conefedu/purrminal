//! Profile editor model for remote profiles: string fields as typed, with
//! per-field validation, jump host candidates and forward specs.

use crate::forwards;
use purrminal_config::stop_bits::StopBits;
use purrminal_config::{Config, Parity, Profile, ProfileKind, SerialOptions, SshAuth, SshOptions, TelnetInputMode, TelnetOptions, TelnetOutputMode};

pub const BAUD_PRESETS: [u32; 15] = [
    110, 150, 300, 1200, 2400, 4800, 9600, 19200, 38400, 57600, 115_200, 230_400, 460_800, 921_600, 1_500_000,
];

pub fn cycle_baud_preset(text: &str, delta: i32) -> u32 {
    let index = text.trim().parse().ok()
        .and_then(|rate| BAUD_PRESETS.binary_search(&rate).ok())
        .unwrap_or_else(|| BAUD_PRESETS.binary_search(&SerialOptions::default().baudrate).unwrap_or(0));
    let count = BAUD_PRESETS.len();
    BAUD_PRESETS[(index + delta.rem_euclid(count as i32) as usize) % count]
}

const DATA_BITS: [&str; 4] = ["5", "6", "7", "8"];

pub fn cycle_data_bits(text: &str, delta: i32) -> &str {
    if delta == 0 {
        return text;
    }
    let count = DATA_BITS.len();
    let current = text.trim();
    let start = DATA_BITS.iter().position(|&bits| bits == current)
        .unwrap_or(if delta > 0 { count - 1 } else { 0 });
    DATA_BITS[(start + delta.rem_euclid(count as i32) as usize) % count]
}

pub fn cycle_serial_parity(current: Parity, delta: i32) -> Parity {
    use Parity::{Even, Mark, None, Odd, Space};
    const CHOICES: [Parity; 3] = [None, Even, Odd];
    let start = match current {
        None => 0,
        Even => 1,
        Odd => 2,
        Mark | Space if delta == 0 => return current,
        Mark | Space if delta > 0 => 2,
        Mark | Space => 0,
    };
    CHOICES[(start + delta.rem_euclid(3) as usize) % 3]
}

pub fn cycle_stop_bits(current: StopBits, delta: i32) -> StopBits {
    use StopBits::{One, OnePointFive, Two};
    let start = match current {
        One => 0,
        Two => 1,
        OnePointFive if delta == 0 => return current,
        OnePointFive => usize::from(delta < 0),
    };
    [One, Two][(start + delta.rem_euclid(2) as usize) % 2]
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SerialFlow {
    rtscts: bool,
    xon: bool,
    xoff: bool,
}

impl SerialFlow {
    const OFF: Self = Self { rtscts: false, xon: false, xoff: false };
    const HARDWARE: Self = Self { rtscts: true, xon: false, xoff: false };
    const SOFTWARE: Self = Self { rtscts: false, xon: true, xoff: true };

    pub fn flags(self) -> (bool, bool, bool) {
        (self.rtscts, self.xon, self.xoff)
    }

    pub fn step(self, delta: i32) -> Self {
        const CHOICES: [SerialFlow; 3] = [SerialFlow::OFF, SerialFlow::HARDWARE, SerialFlow::SOFTWARE];
        if delta == 0 {
            return self;
        }
        // From a nonstandard combination, Right offers the backend's current effective mode.
        let start = match self {
            Self::OFF => 0,
            Self::HARDWARE => 1,
            Self::SOFTWARE => 2,
            _ => usize::from(!self.rtscts) + usize::from(delta < 0),
        };
        CHOICES[(start + delta.rem_euclid(3) as usize) % 3]
    }
}

/// Step through the same Telnet choices in the editor and Quick Connect.
pub fn cycle_telnet_input_mode(mode: TelnetInputMode, delta: i32) -> TelnetInputMode {
    use TelnetInputMode::{LocalEcho, Normal, Readline, ReadlineHex};
    const MODES: [TelnetInputMode; 4] = [Normal, LocalEcho, Readline, ReadlineHex];
    let pos = match mode { Normal => 0, LocalEcho => 1, Readline => 2, ReadlineHex => 3 };
    MODES[(pos + delta.rem_euclid(MODES.len() as i32) as usize) % MODES.len()]
}

pub fn cycle_telnet_output_mode(mode: TelnetOutputMode, delta: i32) -> TelnetOutputMode {
    if delta % 2 == 0 {
        return mode;
    }
    match mode {
        TelnetOutputMode::Normal => TelnetOutputMode::Hex,
        TelnetOutputMode::Hex => TelnetOutputMode::Normal,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    Name,
    Group,
    Tags,
    Host,
    Port,
    User,
    Auth,
    Keys,
    JumpHost,
    Forwards,
    SerialPort,
    Baud,
    DataBits,
    StopBits,
    Parity,
    FlowControl,
    TelnetInputMode,
    TelnetOutputMode,
}

impl Field {
    pub fn label(self) -> &'static str {
        match self {
            Field::Name => "Name",
            Field::Group => "Group",
            Field::Tags => "Tags",
            Field::Host => "Host",
            Field::Port => "Port",
            Field::User => "User",
            Field::Auth => "Auth",
            Field::Keys => "Private keys",
            Field::JumpHost => "Jump host",
            Field::Forwards => "Port forwards",
            Field::SerialPort => "Device",
            Field::Baud => "Baud",
            Field::DataBits => "Data bits",
            Field::StopBits => "Stop bits",
            Field::Parity => "Parity",
            Field::FlowControl => "Flow control",
            Field::TelnetInputMode => "Input mode",
            Field::TelnetOutputMode => "Receive display",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftKind {
    Ssh,
    Serial,
    Telnet,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    /// `None` for a new profile.
    pub id: Option<String>,
    pub kind: DraftKind,
    pub name: String,
    /// Group id ("" = none).
    pub group: String,
    /// Comma separated.
    pub tags: String,
    pub favorite: bool,
    pub host: String,
    pub port: String,
    pub user: String,
    pub auth: Option<SshAuth>,
    /// One path per line.
    pub keys: String,
    /// Profile id ("" = direct).
    pub jump_host: String,
    /// One forward spec per line (see [`forwards::parse`]).
    pub forwards: String,
    pub serial_port: String,
    pub baud: String,
    pub databits: String,
    pub stopbits: StopBits,
    pub parity: Parity,
    pub serial_flow: SerialFlow,
    pub telnet_input_mode: TelnetInputMode,
    pub telnet_output_mode: TelnetOutputMode,
    /// Untouched options carried over from the original profile.
    base: Option<Profile>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldError {
    pub field: Field,
    pub message: String,
}

impl Draft {
    pub fn new(kind: DraftKind) -> Draft {
        Draft {
            id: None,
            kind,
            name: String::new(),
            group: String::new(),
            tags: String::new(),
            favorite: false,
            host: String::new(),
            port: match kind {
                DraftKind::Ssh => "22".into(),
                DraftKind::Telnet => "23".into(),
                DraftKind::Serial => String::new(),
            },
            user: crate::quick::local_user(),
            auth: None,
            keys: String::new(),
            jump_host: String::new(),
            forwards: String::new(),
            serial_port: String::new(),
            baud: "115200".into(),
            databits: "8".into(),
            stopbits: SerialOptions::default().stopbits,
            parity: Parity::None,
            serial_flow: SerialFlow::default(),
            telnet_input_mode: TelnetOptions::default().input_mode,
            telnet_output_mode: TelnetOutputMode::default(),
            base: None,
        }
    }

    pub fn from_profile(p: &Profile) -> Option<Draft> {
        let mut d = match &p.kind {
            ProfileKind::Local(_) => return None,
            ProfileKind::Ssh(o) => Draft {
                host: o.host.clone(),
                port: o.port.to_string(),
                user: o.user.clone(),
                auth: o.auth,
                keys: o.private_keys.join("\n"),
                jump_host: o.jump_host.clone().unwrap_or_default(),
                forwards: o.forwarded_ports.iter().map(forwards::format).collect::<Vec<_>>().join("\n"),
                ..Draft::new(DraftKind::Ssh)
            },
            ProfileKind::Serial(o) => Draft {
                serial_port: o.port.clone(),
                baud: o.baudrate.to_string(),
                databits: o.databits.to_string(),
                stopbits: o.stopbits,
                parity: o.parity,
                serial_flow: SerialFlow { rtscts: o.rtscts, xon: o.xon, xoff: o.xoff },
                ..Draft::new(DraftKind::Serial)
            },
            ProfileKind::Telnet(o) => Draft {
                host: o.host.clone(),
                port: o.port.to_string(),
                telnet_input_mode: o.input_mode,
                telnet_output_mode: o.output_mode,
                ..Draft::new(DraftKind::Telnet)
            },
        };
        d.id = Some(p.id.clone());
        d.name = p.name.clone();
        d.group = p.group.clone().unwrap_or_default();
        d.tags = p.tags.join(", ");
        d.favorite = p.favorite;
        d.base = Some(p.clone());
        Some(d)
    }

    pub fn fields(&self) -> Vec<Field> {
        let mut f = vec![Field::Name, Field::Group, Field::Tags];
        match self.kind {
            DraftKind::Ssh => f.extend([Field::Host, Field::Port, Field::User, Field::Auth, Field::Keys, Field::JumpHost, Field::Forwards]),
            DraftKind::Telnet => f.extend([Field::Host, Field::Port, Field::TelnetInputMode, Field::TelnetOutputMode]),
            DraftKind::Serial => f.extend([Field::SerialPort, Field::Baud, Field::DataBits, Field::StopBits, Field::Parity, Field::FlowControl]),
        }
        f
    }

    /// Text-valued fields for generic editing.
    pub fn text_mut(&mut self, f: Field) -> Option<&mut String> {
        Some(match f {
            Field::Name => &mut self.name,
            Field::Tags => &mut self.tags,
            Field::Host => &mut self.host,
            Field::Port => &mut self.port,
            Field::User => &mut self.user,
            Field::Keys => &mut self.keys,
            Field::Forwards => &mut self.forwards,
            Field::SerialPort => &mut self.serial_port,
            Field::Baud => &mut self.baud,
            Field::DataBits => &mut self.databits,
            Field::Group | Field::Auth | Field::JumpHost | Field::StopBits | Field::Parity | Field::FlowControl | Field::TelnetInputMode | Field::TelnetOutputMode => return None,
        })
    }

    pub fn text(&self, f: Field) -> Option<&str> {
        Some(match f {
            Field::Name => &self.name,
            Field::Tags => &self.tags,
            Field::Host => &self.host,
            Field::Port => &self.port,
            Field::User => &self.user,
            Field::Keys => &self.keys,
            Field::Forwards => &self.forwards,
            Field::SerialPort => &self.serial_port,
            Field::Baud => &self.baud,
            Field::DataBits => &self.databits,
            Field::Group | Field::Auth | Field::JumpHost | Field::StopBits | Field::Parity | Field::FlowControl | Field::TelnetInputMode | Field::TelnetOutputMode => return None,
        })
    }

    pub fn tag_list(&self) -> Vec<String> {
        // An untouched draft may come from a manually written profile with
        // tags that cannot be round-tripped through the editor's delimiters.
        if let Some(base) = &self.base {
            if self.tags == base.tags.join(", ") {
                return base.tags.clone();
            }
        }
        let mut tags = Vec::new();
        let mut previous_folded = String::new();
        for tag in self.tags.split([',', ' ']) {
            let tag = tag.trim().trim_start_matches('#');
            if tag.is_empty() {
                continue;
            }
            let folded = tag.to_lowercase();
            if folded != previous_folded {
                tags.push(tag.to_owned());
                previous_folded = folded;
            }
        }
        tags
    }

    fn parsed_forwards(&self) -> Vec<(usize, Result<purrminal_config::ForwardedPort, forwards::ForwardError>)> {
        self.forwards.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()).map(|(i, l)| (i + 1, forwards::parse(l))).collect()
    }

    pub fn validate(&self, config: &Config) -> Vec<FieldError> {
        let mut e = vec![];
        let mut err = |field, message: String| e.push(FieldError { field, message });
        if self.name.trim().is_empty() {
            err(Field::Name, "give the connection a name".into());
        }
        if !self.group.is_empty() && !config.groups.iter().any(|g| g.id == self.group) {
            err(Field::Group, "group no longer exists".into());
        }
        let port_ok = |p: &str| p.trim().parse::<u16>().is_ok_and(|p| p > 0);
        match self.kind {
            DraftKind::Ssh | DraftKind::Telnet => {
                let h = self.host.trim();
                if h.is_empty() {
                    err(Field::Host, "required".into());
                } else if h.contains(char::is_whitespace) || h.contains('/') || h.contains('@') {
                    err(Field::Host, "host only — put the user in the User field".into());
                }
                if !port_ok(&self.port) {
                    err(Field::Port, "1-65535".into());
                }
            }
            DraftKind::Serial => {
                if self.serial_port.trim().is_empty() {
                    err(Field::SerialPort, "required, e.g. /dev/ttyUSB0 or COM3".into());
                }
                if !self.baud.trim().parse::<u32>().is_ok_and(|b| b > 0) {
                    err(Field::Baud, "a positive number".into());
                }
                if !DATA_BITS.contains(&self.databits.trim()) {
                    err(Field::DataBits, "5, 6, 7 or 8".into());
                }
            }
        }
        if self.kind == DraftKind::Ssh {
            if self.user.trim().is_empty() {
                err(Field::User, "required".into());
            }
            if !self.jump_host.is_empty() {
                let me = self.id.as_deref().unwrap_or("");
                if self.jump_host == me {
                    err(Field::JumpHost, "a profile cannot jump through itself".into());
                } else if !jump_candidates(config, self.id.as_deref()).iter().any(|(id, _)| *id == self.jump_host) {
                    err(Field::JumpHost, "would create a jump loop or is not an SSH profile".into());
                }
            }
            let parsed = self.parsed_forwards();
            for (line, r) in &parsed {
                if let Err(fe) = r {
                    err(Field::Forwards, format!("line {line}: {fe}"));
                }
            }
            let ok: Vec<_> = parsed.iter().filter_map(|(_, r)| r.as_ref().ok().cloned()).collect();
            for (a, b) in forwards::conflicts(&ok) {
                err(Field::Forwards, format!("forwards {} and {} listen on the same port", a + 1, b + 1));
            }
        }
        e
    }

    /// Builds the profile (call after `validate` returned nothing).
    pub fn to_profile(&self, config: &Config) -> Profile {
        let kind = match self.kind {
            DraftKind::Ssh => {
                let mut o = match self.base.as_ref().map(|p| &p.kind) {
                    Some(ProfileKind::Ssh(o)) => o.clone(),
                    _ => SshOptions::default(),
                };
                o.host = self.host.trim().into();
                o.port = self.port.trim().parse().unwrap_or(22);
                o.user = self.user.trim().into();
                o.auth = self.auth;
                o.private_keys = self.keys.lines().map(str::trim).filter(|l| !l.is_empty()).map(Into::into).collect();
                o.jump_host = (!self.jump_host.is_empty()).then(|| self.jump_host.clone());
                o.forwarded_ports = self.parsed_forwards().into_iter().filter_map(|(_, r)| r.ok()).collect();
                ProfileKind::Ssh(o)
            }
            DraftKind::Telnet => {
                let mut o = match self.base.as_ref().map(|p| &p.kind) {
                    Some(ProfileKind::Telnet(o)) => o.clone(),
                    _ => TelnetOptions::default(),
                };
                o.host = self.host.trim().into();
                o.port = self.port.trim().parse().unwrap_or(23);
                o.input_mode = self.telnet_input_mode;
                o.output_mode = self.telnet_output_mode;
                ProfileKind::Telnet(o)
            }
            DraftKind::Serial => {
                let mut o = match self.base.as_ref().map(|p| &p.kind) {
                    Some(ProfileKind::Serial(o)) => o.clone(),
                    _ => SerialOptions::default(),
                };
                // Device names are literal paths. A trailing space can be part of a Unix name.
                o.port.clone_from(&self.serial_port);
                o.baudrate = self.baud.trim().parse().unwrap_or(115_200);
                o.databits = self.databits.trim().parse().unwrap_or(8);
                o.stopbits = self.stopbits;
                o.parity = self.parity;
                (o.rtscts, o.xon, o.xoff) = self.serial_flow.flags();
                ProfileKind::Serial(o)
            }
        };
        let prefix = match self.kind {
            DraftKind::Ssh => "ssh",
            DraftKind::Serial => "serial",
            DraftKind::Telnet => "telnet",
        };
        let id = self.id.clone().unwrap_or_else(|| config.fresh_profile_id(&format!("{prefix}:{}", slug(&self.name))));
        let mut p = match &self.base {
            Some(b) if b.type_name() == prefix => {
                let mut p = b.clone();
                p.kind = kind;
                p
            }
            _ => Profile::new(&id, &self.name, kind),
        };
        p.id = id;
        p.name = self.name.trim().into();
        p.group = (!self.group.is_empty()).then(|| self.group.clone());
        p.tags = self.tag_list();
        p.favorite = self.favorite;
        p
    }
}

fn slug(s: &str) -> String {
    let s: String = s.trim().to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
    let s = s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    if s.is_empty() { "host".into() } else { s }
}

/// SSH profiles usable as a jump host for `me` without creating a loop.
pub fn jump_candidates<'a>(config: &'a Config, me: Option<&str>) -> Vec<(&'a str, &'a str)> {
    config
        .profiles
        .iter()
        .filter(|p| matches!(p.kind, ProfileKind::Ssh(_)) && Some(p.id.as_str()) != me)
        .filter(|p| {
            // Walk p's chain; it must not reach `me`.
            let mut cur: Option<&Profile> = Some(*p);
            let mut steps = 0;
            while let Some(c) = cur {
                if Some(c.id.as_str()) == me || steps > config.profiles.len() {
                    return false;
                }
                steps += 1;
                cur = match &c.kind {
                    ProfileKind::Ssh(o) => o.jump_host.as_deref().and_then(|j| config.profile(j)),
                    _ => None,
                };
            }
            true
        })
        .map(|p| (p.id.as_str(), p.name.as_str()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        let mut c = Config::default();
        let mut a = Profile::new("ssh:a", "A", ProfileKind::Ssh(SshOptions { host: "a".into(), ..Default::default() }));
        let b = Profile::new("ssh:b", "B", ProfileKind::Ssh(SshOptions { host: "b".into(), jump_host: Some("ssh:a".into()), ..Default::default() }));
        a.tags = vec!["edge".into()];
        c.profiles.extend([a, b]);
        c.groups.push(purrminal_config::ProfileGroup { id: "g".into(), name: "G".into(), ..Default::default() });
        c
    }

    #[test]
    fn new_ssh_profile_roundtrip() {
        let c = cfg();
        let mut d = Draft::new(DraftKind::Ssh);
        d.name = "Prod DB".into();
        d.host = "10.0.0.5".into();
        d.port = "2222".into();
        d.user = "ops".into();
        d.tags = "#db, prod prod".into();
        d.group = "g".into();
        d.jump_host = "ssh:b".into();
        d.forwards = "L 5433:localhost:5432\n\nD 1080 # socks".into();
        d.keys = "~/.ssh/id_ed25519\n".into();
        assert_eq!(d.validate(&c), vec![]);
        let p = d.to_profile(&c);
        assert_eq!(p.id, "ssh:prod-db");
        assert_eq!(p.tags, vec!["db", "prod"]);
        let ProfileKind::Ssh(o) = &p.kind else { panic!() };
        assert_eq!((o.port, o.user.as_str(), o.jump_host.as_deref()), (2222, "ops", Some("ssh:b")));
        assert_eq!(o.forwarded_ports.len(), 2);
        assert_eq!(o.private_keys, vec!["~/.ssh/id_ed25519"]);
        let back = Draft::from_profile(&p).unwrap();
        assert_eq!(back.forwards, "L 5433:localhost:5432\nD 1080 # socks");
        assert_eq!(back.to_profile(&c), p);
    }

    #[test]
    fn tags_preserve_display_text_without_changing_case_insensitive_dedup() {
        let c = cfg();
        let mut d = Draft::new(DraftKind::Ssh);
        d.tags = "#Recent, recent PROD prod, Étage étage Recent".into();
        let p = d.to_profile(&c);
        assert_eq!(p.tags, vec!["Recent", "PROD", "Étage", "Recent"]);

        let mut p = p;
        p.tags = vec!["MiXeD".into(), "two words".into(), "with,comma".into(), "MiXeD".into()];
        let mut reopened = Draft::from_profile(&p).unwrap();
        reopened.name = "an unrelated edit".into();
        assert_eq!(reopened.to_profile(&c).tags, p.tags);
        reopened.tags = "NewTag newtag".into();
        assert_eq!(reopened.to_profile(&c).tags, vec!["NewTag"]);
    }

    #[test]
    fn validation_messages() {
        let c = cfg();
        let mut d = Draft::new(DraftKind::Ssh);
        d.host = "me@host".into();
        d.port = "0".into();
        d.forwards = "L 80:x:1\nQ nope\nL 80:y:2".into();
        d.group = "missing".into();
        let fields: Vec<Field> = d.validate(&c).iter().map(|e| e.field).collect();
        assert_eq!(fields, vec![Field::Name, Field::Group, Field::Host, Field::Port, Field::Forwards, Field::Forwards]);
        let mut s = Draft::new(DraftKind::Serial);
        s.name = "uart".into();
        s.baud = "fast".into();
        s.databits = "9".into();
        let fields: Vec<Field> = s.validate(&c).iter().map(|e| e.field).collect();
        assert_eq!(fields, vec![Field::SerialPort, Field::Baud, Field::DataBits]);
    }

    #[test]
    fn jump_loops_are_prevented() {
        let c = cfg();
        // A may not jump through B (B already jumps through A).
        let cands: Vec<&str> = jump_candidates(&c, Some("ssh:a")).iter().map(|x| x.0).collect();
        assert_eq!(cands, Vec::<&str>::new());
        let cands: Vec<&str> = jump_candidates(&c, Some("ssh:b")).iter().map(|x| x.0).collect();
        assert_eq!(cands, vec!["ssh:a"]);
        let mut d = Draft::from_profile(c.profile("ssh:a").unwrap()).unwrap();
        d.jump_host = "ssh:b".into();
        assert_eq!(d.validate(&c)[0].field, Field::JumpHost);
        d.jump_host = "ssh:a".into();
        assert_eq!(d.validate(&c)[0].message, "a profile cannot jump through itself");
    }

    #[test]
    fn edits_keep_untouched_options() {
        let mut c = cfg();
        if let ProfileKind::Ssh(o) = &mut c.profiles[1].kind {
            o.keepalive_interval = 1234;
            o.agent_forward = true;
        }
        c.profiles[1].color = Some("#ff0".into());
        let mut d = Draft::from_profile(&c.profiles[1]).unwrap();
        d.port = "2200".into();
        let p = d.to_profile(&c);
        let ProfileKind::Ssh(o) = &p.kind else { panic!() };
        assert_eq!((o.keepalive_interval, o.agent_forward, o.port), (1234, true, 2200));
        assert_eq!(p.color.as_deref(), Some("#ff0"));
        assert_eq!(p.id, "ssh:a");
    }

    #[test]
    fn baud_arrows_cover_tabby_numeric_presets_in_both_directions() {
        let expected = [110, 150, 300, 1200, 2400, 4800, 9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600, 1500000];
        for (i, rate) in expected.iter().enumerate() {
            let value = rate.to_string();
            assert_eq!(cycle_baud_preset(&value, 1), expected[(i + 1) % expected.len()]);
            assert_eq!(cycle_baud_preset(&value, -1), expected[(i + expected.len() - 1) % expected.len()]);
        }
    }

    #[test]
    fn baud_arrows_anchor_custom_or_incomplete_text_at_the_default() {
        for text in ["", "fast", "12345", "4294967296", " 115200 "] {
            assert_eq!(cycle_baud_preset(text, -1), 57_600);
            assert_eq!(cycle_baud_preset(text, 1), 230_400);
        }
    }

    #[test]
    fn data_bits_allow_manual_input_and_arrows_only_step_through_supported_widths() {
        let mut draft = Draft::new(DraftKind::Serial);
        assert_eq!(draft.text(Field::DataBits), Some("8"));
        *draft.text_mut(Field::DataBits).unwrap() = " 7 ".into();
        assert_eq!(cycle_data_bits(&draft.databits, 1), "8");
        for (current, left, right) in [("5", "8", "6"), ("6", "5", "7"), ("7", "6", "8"), ("8", "7", "5")] {
            assert_eq!(cycle_data_bits(current, -1), left);
            assert_eq!(cycle_data_bits(current, 1), right);
        }
        for text in ["", "0", "9", " 255 ", "07", "7x", "７"] {
            assert_eq!(cycle_data_bits(text, 0), text);
            assert_eq!(cycle_data_bits(text, -1), "8");
            assert_eq!(cycle_data_bits(text, 1), "5");
            for delta in [i32::MIN, -4, 4, i32::MAX] {
                assert!(matches!(cycle_data_bits(text, delta), "5" | "6" | "7" | "8"));
            }
        }
    }

    #[test]
    fn parity_preserves_imports_but_steps_only_through_openable_values() {
        use Parity::{Even, Mark, None, Odd, Space};
        for (current, left, right) in [
            (None, Odd, Even), (Even, None, Odd), (Odd, Even, None),
            (Mark, Odd, None), (Space, Odd, None),
        ] {
            assert_eq!(cycle_serial_parity(current, 0), current);
            assert_eq!(cycle_serial_parity(current, -1), left);
            assert_eq!(cycle_serial_parity(current, 1), right);
            for delta in [i32::MIN, -3, 3, i32::MAX] {
                assert!(matches!(cycle_serial_parity(current, delta), None | Even | Odd));
            }
        }
    }

    #[test]
    fn stop_bits_are_a_serial_only_choice_with_two_openable_steps() {
        use StopBits::{One, OnePointFive, Two};
        let mut draft = Draft::new(DraftKind::Serial);
        assert_eq!(draft.stopbits, One);
        assert!(draft.fields().contains(&Field::StopBits));
        assert!(draft.text(Field::StopBits).is_none() && draft.text_mut(Field::StopBits).is_none());
        for kind in [DraftKind::Ssh, DraftKind::Telnet] {
            assert!(!Draft::new(kind).fields().contains(&Field::StopBits));
        }
        for (bits, left, right) in [(One, Two, Two), (Two, One, One), (OnePointFive, One, Two)] {
            assert_eq!(cycle_stop_bits(bits, 0), bits);
            assert_eq!(cycle_stop_bits(bits, -1), left);
            assert_eq!(cycle_stop_bits(bits, 1), right);
        }
    }

    #[test]
    fn flow_control_only_offers_native_modes_and_keeps_other_flags_until_edited() {
        let mut draft = Draft::new(DraftKind::Serial);
        assert_eq!(draft.serial_flow, SerialFlow::OFF);
        assert!(draft.fields().contains(&Field::FlowControl));
        assert!(draft.text(Field::FlowControl).is_none() && draft.text_mut(Field::FlowControl).is_none());
        for kind in [DraftKind::Ssh, DraftKind::Telnet] {
            assert!(!Draft::new(kind).fields().contains(&Field::FlowControl));
        }
        let c = cfg();
        for flags in 0..8 {
            let (rtscts, xon, xoff) = (flags & 4 != 0, flags & 2 != 0, flags & 1 != 0);
            let p = Profile::new("serial:flow", "Bench", ProfileKind::Serial(SerialOptions {
                port: "fixture".into(), rtscts, xon, xoff, ..Default::default()
            }));
            let mut draft = Draft::from_profile(&p).unwrap();
            let original = draft.serial_flow;
            assert_eq!(original.step(0).flags(), (rtscts, xon, xoff));
            assert_eq!(draft.to_profile(&c), p);
            let native = [SerialFlow::OFF, SerialFlow::HARDWARE, SerialFlow::SOFTWARE];
            let right = match flags { 0 | 5..=7 => native[1], 4 | 1 | 2 => native[2], _ => native[0] };
            assert_eq!(original.step(1), right);
            for direction in [-1, 1] {
                for n in 1..=3 {
                    draft.serial_flow = original.step(direction * n);
                    assert!(native.contains(&draft.serial_flow));
                    let ProfileKind::Serial(options) = draft.to_profile(&c).kind else { unreachable!() };
                    assert_eq!((options.rtscts, options.xon, options.xoff), draft.serial_flow.flags());
                    assert_eq!(original.step(direction * (n + 1)), draft.serial_flow.step(direction));
                }
            }
        }
    }

    #[test]
    fn serial_and_telnet_drafts() {
        let c = cfg();
        let mut s = Draft::new(DraftKind::Serial);
        s.name = "Bench".into();
        s.serial_port = "/dev/ttyUSB0".into();
        s.baud = "9600".into();
        s.parity = Parity::Even;
        assert!(s.validate(&c).is_empty());
        let p = s.to_profile(&c);
        let ProfileKind::Serial(o) = &p.kind else { panic!() };
        assert_eq!((o.baudrate, o.parity), (9600, Parity::Even));
        assert_eq!(p.id, "serial:bench");
        let mut t = Draft::new(DraftKind::Telnet);
        t.name = "SW".into();
        t.host = "sw1".into();
        assert!(t.validate(&c).is_empty());
        let ProfileKind::Telnet(options) = t.to_profile(&c).kind else { panic!() };
        assert_eq!(options.input_mode, TelnetInputMode::LocalEcho);
        assert_eq!(options.output_mode, TelnetOutputMode::Normal);
        assert_eq!(t.fields(), [Field::Name, Field::Group, Field::Tags, Field::Host, Field::Port, Field::TelnetInputMode, Field::TelnetOutputMode]);
        assert!(t.text(Field::TelnetInputMode).is_none() && t.text_mut(Field::TelnetInputMode).is_none());
        assert!(!s.fields().contains(&Field::TelnetInputMode));
        assert!(!Draft::new(DraftKind::Ssh).fields().contains(&Field::TelnetInputMode));
        assert!(Draft::from_profile(&Profile::default_local()).is_none());
    }

    #[test]
    fn serial_device_paths_survive_saved_and_edited_profiles_literally() {
        use purrminal_config::Newlines;
        let mut c = cfg();
        let manual = "/dev/serial/by-id/purrminal-fixture-if00-port0";
        let chosen = "/dev/rfcomm-A 中文 @bench ";
        let profile = Profile::new("serial:exact", "Fixture", ProfileKind::Serial(SerialOptions {
            port: manual.into(), baudrate: 9_600, input_newlines: Newlines::Lf,
            output_newlines: Newlines::Cr, ..Default::default()
        }));
        let mut draft = Draft::from_profile(&profile).unwrap();
        draft.baud = "19200".into();
        let mut expected = profile;
        let ProfileKind::Serial(o) = &mut expected.kind else { unreachable!() };
        o.baudrate = 19_200;
        assert_eq!(draft.to_profile(&c), expected);

        *draft.text_mut(Field::SerialPort).unwrap() = chosen.into();
        assert!(draft.validate(&c).is_empty());
        let ProfileKind::Serial(o) = &mut expected.kind else { unreachable!() };
        o.port = chosen.into();
        let saved = draft.to_profile(&c);
        assert_eq!(saved, expected);
        c.profiles.push(saved);
        let reopened = Config::from_toml_str(&c.to_toml_string().unwrap()).unwrap();
        let reread = reopened.profile("serial:exact").unwrap();
        assert_eq!(Draft::from_profile(reread).unwrap().serial_port, chosen);
        assert_eq!(reread, &expected);
    }

    #[test]
    fn telnet_exposes_separate_send_and_receive_selectors() {
        for kind in [DraftKind::Telnet, DraftKind::Ssh, DraftKind::Serial] {
            let mut draft = Draft::new(kind);
            let choices: Vec<_> = draft.fields().into_iter()
                .filter(|f| matches!(f.label(), "Input mode" | "Receive display"))
                .collect();
            if kind == DraftKind::Telnet {
                assert_eq!(choices.iter().map(|f| f.label()).collect::<Vec<_>>(), ["Input mode", "Receive display"]);
                for field in choices {
                    assert!(draft.text(field).is_none() && draft.text_mut(field).is_none());
                }
            } else {
                assert!(choices.is_empty());
            }
        }
    }

    #[test]
    fn telnet_choices_wrap_in_both_directions() {
        use TelnetInputMode::{LocalEcho, Normal, Readline, ReadlineHex};
        for (before, after) in [(Normal, LocalEcho), (LocalEcho, Readline), (Readline, ReadlineHex), (ReadlineHex, Normal)] {
            assert_eq!(cycle_telnet_input_mode(before, 1), after);
            assert_eq!(cycle_telnet_input_mode(after, -1), before);
            assert_eq!(cycle_telnet_input_mode(before, 0), before);
            assert_eq!(cycle_telnet_input_mode(after, i32::MAX), before);
            assert_eq!(cycle_telnet_input_mode(before, i32::MIN), before);
        }
    }

    #[test]
    fn telnet_receive_choices_wrap_in_both_directions() {
        use TelnetOutputMode::{Hex, Normal};
        for (before, after) in [(Normal, Hex), (Hex, Normal)] {
            for step in [1, -1, i32::MAX] {
                assert_eq!(cycle_telnet_output_mode(before, step), after);
            }
            for step in [0, 2, -2, i32::MIN] {
                assert_eq!(cycle_telnet_output_mode(before, step), before);
            }
        }
    }

    #[test]
    fn telnet_edits_round_trip_mode_without_changing_newlines_or_profile_metadata() {
        use purrminal_config::Newlines;
        let c = cfg();
        let modes = [TelnetInputMode::Normal, TelnetInputMode::LocalEcho, TelnetInputMode::Readline, TelnetInputMode::ReadlineHex];
        for mode in modes {
            let mut profile = Profile::new("telnet:fixture", "Fixture", ProfileKind::Telnet(TelnetOptions {
                host: "localhost".into(), port: 2323, input_mode: mode,
                output_mode: purrminal_config::TelnetOutputMode::Hex,
                input_newlines: Newlines::Lf, output_newlines: Newlines::Cr,
            }));
            profile.favorite = true;
            profile.tags = vec!["two words".into()];
            let mut draft = Draft::from_profile(&profile).unwrap();
            assert_eq!(draft.telnet_input_mode, mode);
            assert_eq!(draft.to_profile(&c), profile);

            // Editing only the endpoint must preserve an imported mode and both newline directions.
            draft.port = "4023".into();
            let ProfileKind::Telnet(o) = &mut profile.kind else { unreachable!() };
            o.port = 4023;
            assert_eq!(draft.to_profile(&c), profile);

            for next in modes {
                draft.telnet_input_mode = next;
                let ProfileKind::Telnet(o) = &mut profile.kind else { unreachable!() };
                o.input_mode = next;
                let saved = draft.to_profile(&c);
                assert_eq!(saved, profile);
                assert_eq!(Draft::from_profile(&saved).unwrap().telnet_input_mode, next);
            }
        }
    }
}
