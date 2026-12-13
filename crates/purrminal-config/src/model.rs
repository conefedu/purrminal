//! The configuration model. Field names follow Tabby's `config.yaml`
//! (converted to snake_case) so the import is a near 1:1 mapping.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const CURRENT_VERSION: u32 = 1;
pub const FONT_SIZE_MIN: f32 = 4.0;
pub const FONT_SIZE_MAX: f32 = 128.0;
pub const DEFAULT_FONT_SIZE: f32 = 14.0;
pub const MAX_SCROLLBACK_LINES: u32 = 1_000_000;
pub const DEFAULT_WORD_SEPARATOR: &str = " ()[]{}'\"";
pub const MAX_WORD_SEPARATOR_BYTES: usize = 256;

/// Runtime font sizing policy. Invalid input does not change the stored configuration.
pub fn effective_font_size(raw: f32) -> f32 {
    if raw.is_finite() {
        raw.clamp(FONT_SIZE_MIN, FONT_SIZE_MAX)
    } else {
        DEFAULT_FONT_SIZE
    }
}

pub(crate) fn valid_font_weight(raw: f64) -> bool {
    (100.0..=900.0).contains(&raw) && raw.fract() == 0.0
}

/// Step from the effective size, preserving any supported fractional part.
pub fn step_font_size(raw: f32, delta: i32) -> f32 {
    effective_font_size(effective_font_size(raw) + delta as f32)
}

/// Runtime history limit; zero disables scrollback.
pub fn effective_scrollback_lines(raw: u32) -> u32 {
    raw.min(MAX_SCROLLBACK_LINES)
}

/// Step from the effective history limit without overflowing either boundary.
pub fn step_scrollback_lines(raw: u32, delta: i32) -> u32 {
    effective_scrollback_lines(effective_scrollback_lines(raw).saturating_add_signed(delta))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Schema version of this file (not Tabby's).
    pub version: u32,
    /// Profile id opened for new tabs (`terminal.profile` in Tabby).
    pub default_profile: Option<String>,
    pub appearance: Appearance,
    pub terminal: TerminalOptions,
    pub ssh: SshGlobal,
    /// Overrides on top of the platform default keymap. An empty list
    /// unbinds the action, as in Tabby.
    pub hotkeys: BTreeMap<String, Vec<Hotkey>>,
    pub groups: Vec<ProfileGroup>,
    pub profiles: Vec<Profile>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            default_profile: Some("local:default".into()),
            appearance: Appearance::default(),
            terminal: TerminalOptions::default(),
            ssh: SshGlobal::default(),
            hotkeys: BTreeMap::new(),
            groups: vec![],
            profiles: vec![Profile::default_local()],
        }
    }
}

/// A single keystroke string (`"Ctrl-Shift-C"`) or a multi-stroke sequence
/// (`["Ctrl-K", "Ctrl-S"]`), exactly like Tabby's hotkey entries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Hotkey {
    Single(String),
    Sequence(Vec<String>),
}

impl Hotkey {
    pub fn strokes(&self) -> Vec<&str> {
        match self {
            Hotkey::Single(s) => vec![s.as_str()],
            Hotkey::Sequence(v) => v.iter().map(String::as_str).collect(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ColorSchemeMode {
    #[default]
    Dark,
    Light,
    /// Follow the OS light/dark setting.
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TabsLocation {
    #[default]
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum CursorShape {
    #[default]
    Block,
    Underline,
    Beam,
}

/// How the terminal cursor moves and blinks (Purrminal extension).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum CursorMotion {
    /// Hard on/off blink, no interpolation.
    Off,
    /// Blink fades in and out.
    #[default]
    Smooth,
    /// Smooth blink plus the cursor glides between cells.
    Glide,
}

impl CursorMotion {
    fn is_default(&self) -> bool {
        *self == CursorMotion::default()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    /// Interface language tag. Unknown tags are preserved; the UI falls back to English.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    pub font: String,
    pub fallback_font: Option<String>,
    pub font_size: f32,
    pub font_weight: u16,
    pub font_weight_bold: u16,
    pub line_padding: f32,
    pub ligatures: bool,
    /// Name of a built-in or custom color scheme for dark mode.
    pub color_scheme: String,
    /// Name of the scheme used in light mode.
    pub light_color_scheme: String,
    pub color_scheme_mode: ColorSchemeMode,
    pub custom_color_schemes: Vec<CustomColorScheme>,
    /// Window background opacity, 0.0..=1.0.
    pub opacity: f32,
    pub vibrancy: bool,
    pub tabs_location: TabsLocation,
    /// None preserves Purrminal's default: wrap switching, not reordering.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cycle_tabs: Option<bool>,
    pub cursor: CursorShape,
    pub cursor_blink: bool,
    pub hide_tab_index: bool,
    pub hide_close_button: bool,
    /// Collapse every interface animation to an instant change (Purrminal extension).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub reduced_motion: bool,
    /// Cursor blink and movement style (Purrminal extension).
    #[serde(skip_serializing_if = "CursorMotion::is_default")]
    pub cursor_motion: CursorMotion,
    /// System-wide hotkey for the dropdown (Quake) terminal, Tabby notation
    /// (`Ctrl-Alt-T`, `F12`). Unset = no global grab (Purrminal extension).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quake_hotkey: Option<String>,
    /// Reopen the last tabs, splits and working directories on launch
    /// (Purrminal extension).
    #[serde(skip_serializing_if = "is_true")]
    pub restore_session: bool,
    /// Glide and coast when scrolling history (Purrminal extension). Reduced
    /// motion turns it off regardless.
    #[serde(skip_serializing_if = "is_true")]
    pub smooth_scroll: bool,
}

fn is_true(v: &bool) -> bool {
    *v
}

impl Appearance {
    /// The terminal palette slot to use without a detected OS appearance.
    pub fn terminal_palette_uses_dark_slot(&self) -> bool {
        self.color_scheme_mode != ColorSchemeMode::Light
    }

    pub fn effective_font_size(&self) -> f32 {
        effective_font_size(self.font_size)
    }
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            language: None,
            font: default_font().into(),
            fallback_font: None,
            font_size: DEFAULT_FONT_SIZE,
            font_weight: 400,
            font_weight_bold: 700,
            line_padding: 0.0,
            ligatures: false,
            color_scheme: "Tabby Default".into(),
            light_color_scheme: "Tabby Default Light".into(),
            color_scheme_mode: ColorSchemeMode::Dark,
            custom_color_schemes: vec![],
            opacity: 1.0,
            vibrancy: false,
            tabs_location: TabsLocation::Top,
            cycle_tabs: None,
            cursor: CursorShape::Block,
            cursor_blink: true,
            hide_tab_index: false,
            hide_close_button: false,
            reduced_motion: false,
            quake_hotkey: None,
            restore_session: true,
            smooth_scroll: true,
            cursor_motion: CursorMotion::Smooth,
        }
    }
}

/// Tabby's per-platform default font.
pub fn default_font() -> &'static str {
    if cfg!(target_os = "macos") {
        "Menlo"
    } else if cfg!(windows) {
        "Consolas"
    } else {
        "Liberation Mono"
    }
}

/// A user-defined palette, colors as `#rrggbb` strings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomColorScheme {
    pub name: String,
    pub foreground: String,
    pub background: String,
    pub cursor: String,
    pub colors: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Bell {
    #[default]
    Off,
    Visual,
    Audible,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RightClick {
    #[default]
    Menu,
    Paste,
    Clipboard,
    Off,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalOptions {
    pub scrollback_lines: u32,
    /// Fraction of the enclosing split used by keyboard resizing. Keep TOML's
    /// native precision so direct writes and opaque-field merges agree.
    pub pane_resize_step: f64,
    pub bell: Bell,
    pub right_click: RightClick,
    pub paste_on_middle_click: bool,
    pub copy_on_select: bool,
    pub bracketed_paste: bool,
    pub alt_is_meta: bool,
    pub scroll_on_input: bool,
    pub word_separator: String,
    /// Old settings always stored a string, even when absent in the source.
    /// Only an explicit opt-in makes it a live selection preference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_word_separator: Option<bool>,
    pub warn_on_multiline_paste: bool,
    pub trim_whitespace_on_paste: bool,
    pub draw_bold_text_in_bright_colors: bool,
    pub minimum_contrast_ratio: f32,
    pub show_builtin_profiles: bool,
    pub recover_tabs: bool,
}

/// The slider range and default in Tabby v1.0.238.
pub const DEFAULT_PANE_RESIZE_STEP: f64 = 0.1;
pub fn valid_pane_resize_step(value: f64) -> bool {
    (0.1..=0.9).contains(&value)
}
impl TerminalOptions {
    pub fn effective_pane_resize_step(&self) -> f64 {
        if valid_pane_resize_step(self.pane_resize_step) { self.pane_resize_step } else { DEFAULT_PANE_RESIZE_STEP }
    }
    pub fn adjust_pane_resize_step(&mut self, increase: bool) {
        let step = self.effective_pane_resize_step();
        let delta = if increase { 5. } else { -5. };
        self.pane_resize_step = ((step * 100.).round() + delta).clamp(10., 90.) / 100.;
    }

    pub fn configured_word_separator(&self) -> Option<&str> {
        (self.use_word_separator == Some(true) && self.word_separator.len() <= MAX_WORD_SEPARATOR_BYTES)
            .then_some(self.word_separator.as_str())
    }

    pub fn effective_scrollback_lines(&self) -> u32 {
        effective_scrollback_lines(self.scrollback_lines)
    }
}

impl Default for TerminalOptions {
    fn default() -> Self {
        Self {
            scrollback_lines: 25_000,
            pane_resize_step: DEFAULT_PANE_RESIZE_STEP,
            bell: Bell::Off,
            right_click: RightClick::Menu,
            paste_on_middle_click: !cfg!(any(target_os = "linux", windows)),
            copy_on_select: cfg!(windows),
            bracketed_paste: true,
            alt_is_meta: false,
            scroll_on_input: true,
            word_separator: DEFAULT_WORD_SEPARATOR.into(),
            use_word_separator: None,
            warn_on_multiline_paste: true,
            trim_whitespace_on_paste: true,
            draw_bold_text_in_bright_colors: true,
            minimum_contrast_ratio: 4.0,
            show_builtin_profiles: true,
            recover_tabs: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SshGlobal {
    pub verify_host_keys: bool,
    /// Defaults to `~/.ssh/known_hosts` when unset.
    pub known_hosts_file: Option<String>,
    /// Agent socket; `None` means `$SSH_AUTH_SOCK`.
    pub agent_socket: Option<String>,
    pub warn_on_close: bool,
}

impl Default for SshGlobal {
    fn default() -> Self {
        Self {
            verify_host_keys: true,
            known_hosts_file: None,
            agent_socket: None,
            warn_on_close: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ProfileGroup {
    pub id: String,
    pub name: String,
    pub parent_group_id: Option<String>,
    pub icon: Option<String>,
    pub color: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SessionEndBehavior {
    #[default]
    Auto,
    Keep,
    Reconnect,
    Close,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    /// A generated shell is not a configured connection, regardless of ID.
    #[serde(skip)]
    pub(crate) builtin_local: bool,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default)]
    pub disable_dynamic_title: bool,
    #[serde(default)]
    pub behavior_on_session_end: SessionEndBehavior,
    #[serde(default)]
    pub weight: i32,
    /// Per-profile color scheme override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_scheme: Option<String>,
    /// Free-form labels for the connection manager (`prod`, `db`, ...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Pinned to the top of the connection manager.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub favorite: bool,
    #[serde(flatten)]
    pub kind: ProfileKind,
}

impl Profile {
    pub fn is_builtin_local(&self) -> bool {
        self.builtin_local
    }

    pub fn default_local() -> Self {
        Self::new(
            "local:default",
            "Default shell",
            ProfileKind::Local(LocalOptions::default()),
        )
    }

    pub fn new(id: &str, name: &str, kind: ProfileKind) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            group: None,
            icon: None,
            color: None,
            disable_dynamic_title: matches!(kind, ProfileKind::Ssh(_)),
            behavior_on_session_end: SessionEndBehavior::Auto,
            weight: 0,
            color_scheme: None,
            tags: vec![],
            favorite: false,
            builtin_local: false,
            kind,
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self.kind {
            ProfileKind::Local(_) => "local",
            ProfileKind::Ssh(_) => "ssh",
            ProfileKind::Serial(_) => "serial",
            ProfileKind::Telnet(_) => "telnet",
        }
    }
}

/// Profile type (`type = "ssh"`) with its options table (`[profiles.options]`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "options", rename_all = "lowercase")]
pub enum ProfileKind {
    Local(LocalOptions),
    Ssh(SshOptions),
    Serial(SerialOptions),
    Telnet(TelnetOptions),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct LocalOptions {
    /// Empty = the user's login shell.
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub env: BTreeMap<String, String>,
    pub pause_after_exit: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SshAuth {
    Password,
    PublicKey,
    Agent,
    KeyboardInteractive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PortForwardType {
    Local,
    Remote,
    Dynamic,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardedPort {
    #[serde(rename = "type")]
    pub kind: PortForwardType,
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub target_address: String,
    #[serde(default)]
    pub target_port: u16,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SshOptions {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// `None` tries agent, keys, then password, like Tabby's "auto".
    pub auth: Option<SshAuth>,
    pub private_keys: Vec<String>,
    /// Milliseconds, 0 disables keepalive.
    pub keepalive_interval: u32,
    pub keepalive_count_max: u32,
    pub ready_timeout: Option<u32>,
    pub agent_forward: bool,
    pub x11: bool,
    pub jump_host: Option<String>,
    pub proxy_command: Option<String>,
    /// SOCKS5 proxy for the TCP connection (Tabby `socksProxyHost/Port`).
    pub socks_proxy_host: Option<String>,
    pub socks_proxy_port: Option<u16>,
    /// HTTP CONNECT proxy (Tabby `httpProxyHost/Port`).
    pub http_proxy_host: Option<String>,
    pub http_proxy_port: Option<u16>,
    pub forwarded_ports: Vec<ForwardedPort>,
    pub term: String,
    pub cwd: Option<String>,
    pub skip_banner: bool,
}

impl Default for SshOptions {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 22,
            user: "root".into(),
            auth: None,
            private_keys: vec![],
            keepalive_interval: 5000,
            keepalive_count_max: 10,
            ready_timeout: None,
            agent_forward: false,
            x11: false,
            jump_host: None,
            proxy_command: None,
            socks_proxy_host: None,
            socks_proxy_port: None,
            http_proxy_host: None,
            http_proxy_port: None,
            forwarded_ports: vec![],
            term: "xterm-256color".into(),
            cwd: None,
            skip_banner: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Parity {
    #[default]
    None,
    Even,
    Odd,
    Mark,
    Space,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Newlines {
    #[default]
    Keep,
    Cr,
    Lf,
    Crlf,
    Strip,
    #[serde(alias = "implicit_cr")]
    ImplicitCr,
    #[serde(alias = "implicit_lf")]
    ImplicitLf,
    /// Legacy native value without a direction. Retain its pass-through behavior.
    Implicit,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SerialOptions {
    pub port: String,
    pub baudrate: u32,
    pub databits: u8,
    pub stopbits: stop_bits::StopBits,
    pub parity: Parity,
    pub rtscts: bool,
    pub xon: bool,
    pub xoff: bool,
    pub input_newlines: Newlines,
    pub output_newlines: Newlines,
    pub slow_send: bool,
}

impl Default for SerialOptions {
    fn default() -> Self {
        Self {
            port: String::new(),
            baudrate: 115_200,
            databits: 8,
            stopbits: stop_bits::StopBits::One,
            parity: Parity::None,
            rtscts: false,
            xon: false,
            xoff: false,
            input_newlines: Newlines::Keep,
            output_newlines: Newlines::Keep,
            slow_send: false,
        }
    }
}

pub mod stop_bits {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    /// Serial stop bits: 1, 1.5 or 2 (serialised as a number like Tabby).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum StopBits {
        One,
        OnePointFive,
        Two,
    }

    impl StopBits {
        pub fn from_f64(v: f64) -> Option<Self> {
            match v {
                1.0 => Some(Self::One),
                1.5 => Some(Self::OnePointFive),
                2.0 => Some(Self::Two),
                _ => None,
            }
        }
        pub fn as_f64(self) -> f64 {
            match self {
                Self::One => 1.0,
                Self::OnePointFive => 1.5,
                Self::Two => 2.0,
            }
        }
    }

    impl Serialize for StopBits {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            match self {
                Self::OnePointFive => s.serialize_f64(1.5),
                Self::One => s.serialize_i64(1),
                Self::Two => s.serialize_i64(2),
            }
        }
    }

    impl<'de> Deserialize<'de> for StopBits {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            #[derive(Deserialize)]
            #[serde(untagged)]
            enum N {
                I(i64),
                F(f64),
            }
            let v = match N::deserialize(d)? {
                N::I(i) => i as f64,
                N::F(f) => f,
            };
            Self::from_f64(v)
                .ok_or_else(|| serde::de::Error::custom(format!("invalid stop bits {v}")))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TelnetInputMode {
    #[default]
    LocalEcho,
    Normal,
    Readline,
    ReadlineHex,
}

impl TelnetInputMode {
    pub fn is_line_buffered(self) -> bool {
        matches!(self, Self::Readline | Self::ReadlineHex)
    }
}

/// Whether decoded peer data is sent to the terminal as-is or as a hex dump.
/// Independent from local echo, send-on-Enter and Telnet option negotiation.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum TelnetOutputMode {
    #[default]
    Normal,
    Hex,
}

impl TelnetOutputMode {
    fn is_normal(&self) -> bool { *self == Self::Normal }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TelnetOptions {
    pub host: String,
    pub port: u16,
    pub input_mode: TelnetInputMode,
    #[serde(skip_serializing_if = "TelnetOutputMode::is_normal")]
    pub output_mode: TelnetOutputMode,
    /// Decoded data from the peer → terminal. Keep preserves legacy native profiles.
    pub input_newlines: Newlines,
    /// Keyboard input from the terminal → peer.
    pub output_newlines: Newlines,
}

impl Default for TelnetOptions {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 23,
            input_mode: TelnetInputMode::LocalEcho,
            output_mode: TelnetOutputMode::Normal,
            input_newlines: Newlines::Keep,
            output_newlines: Newlines::Crlf,
        }
    }
}
