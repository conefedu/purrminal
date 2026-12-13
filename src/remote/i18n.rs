//! Chinese strings for the remote workflow views (manager, connect card,
//! editor, SFTP panel, alerts, status segments).
//!
//! English literals are the keys. `t("…")` returns the translation for the
//! owner's UI language; `tf("… {} …", &[&x])` translates a template then
//! fills `{}` in order. A test scans the remote sources and fails if any
//! `t("…")`/`tf("…")` literal lacks a translation.

use std::fmt::Display;
use crate::i18n::Locale;
use purrminal_config::{Parity, SshAuth, TelnetInputMode, TelnetOutputMode};
use purrminal_remote::catalog::CatalogSection;

/// A cheap, immutable language selector belonging to one UI owner.
#[derive(Clone, Copy)]
pub(super) struct Translator(pub(super) Locale);

impl Translator {
    pub(super) fn t(self, en: &str) -> &str {
        if self.0 != Locale::SimplifiedChinese {
            return en;
        }
        zh(en).unwrap_or(en)
    }

    /// Built-in catalog headings are translated and styled in caps. User group
    /// names are data rather than translation keys, including names like Recent.
    pub(super) fn catalog_header(self, section: &CatalogSection, title: &str) -> String {
        if matches!(section, CatalogSection::Named(_)) {
            return title.to_owned();
        }
        self.t(title).to_uppercase()
    }

    /// For runtime strings from the model crates (error titles, field and stage
    /// labels): exact match, else `"<title> (via host)"` translated piecewise.
    pub(super) fn td(self, s: &str) -> String {
        if self.0 != Locale::SimplifiedChinese {
            return s.to_string();
        }
        if let Some(z) = zh(s) {
            return z.to_string();
        }
        if let Some((head, via)) = s.split_once(" (via ") {
            if let Some(z) = zh(head) {
                return format!("{z}（经由 {}", via.replace(')', "）"));
            }
        }
        s.to_string()
    }

    pub(super) fn tf(self, template: &str, args: &[&dyn Display]) -> String {
        let mut out = String::new();
        let mut parts = self.t(template).split("{}");
        if let Some(first) = parts.next() {
            out.push_str(first);
        }
        for (i, part) in parts.enumerate() {
            if let Some(a) = args.get(i) {
                out.push_str(&a.to_string());
            }
            out.push_str(part);
        }
        out
    }

    /// App-owned values from the typed profile, not profile data or serialized keys.
    pub(super) fn ssh_auth_label(self, auth: SshAuth) -> &'static str {
        self.t(match auth {
            SshAuth::Password => "Password",
            SshAuth::PublicKey => "PublicKey",
            SshAuth::Agent => "Agent",
            SshAuth::KeyboardInteractive => "KeyboardInteractive",
        })
    }

    pub(super) fn ssh_auth_readout(self, auth: Option<SshAuth>) -> String {
        match auth {
            None => self.t("auto").into(),
            Some(auth) if self.0 == Locale::English => self.ssh_auth_label(auth).to_ascii_lowercase(),
            Some(auth) => self.ssh_auth_label(auth).into(),
        }
    }

    pub(super) fn serial_parity_label(self, parity: Parity) -> &'static str {
        self.t(match parity {
            Parity::None => "None",
            Parity::Even => "Even",
            Parity::Odd => "Odd",
            Parity::Mark => "Mark",
            Parity::Space => "Space",
        })
    }

    pub(super) fn serial_parity_help(self, parity: Parity) -> &'static str {
        self.t(match parity {
            Parity::Mark | Parity::Space => "Unsupported parity. Choose None, Even or Odd to connect.",
            Parity::None | Parity::Even | Parity::Odd => "Match the device’s parity.",
        })
    }

    pub(super) fn serial_flow_choice(self, mode: purrminal_remote::editor::SerialFlow) -> (&'static str, &'static str) {
        let (label, help) = match mode.flags() {
            (false, false, false) => ("Off", "No flow control."),
            (true, false, false) => ("RTS/CTS", "Hardware flow control."),
            (false, true, true) => ("XON/XOFF", "Software flow control in both directions."),
            (false, true, false) => ("XON", "XON alone is saved. Connections use XON/XOFF."),
            (false, false, true) => ("XOFF", "XOFF alone is saved. Connections use XON/XOFF."),
            (true, true, false) => ("Mixed", "RTS/CTS and XON are saved. Only RTS/CTS is used."),
            (true, false, true) => ("Mixed", "RTS/CTS and XOFF are saved. Only RTS/CTS is used."),
            (true, true, true) => ("Mixed", "RTS/CTS and XON/XOFF are saved. Only RTS/CTS is used."),
        };
        (self.t(label), self.t(help))
    }

    pub(super) fn telnet_mode_label(self, mode: TelnetInputMode) -> &'static str {
        self.t(match mode {
            TelnetInputMode::Normal => "Immediate",
            TelnetInputMode::LocalEcho => "Local echo",
            TelnetInputMode::Readline => "Send on Enter",
            TelnetInputMode::ReadlineHex => "Hex on Enter",
        })
    }

    pub(super) fn telnet_mode_hint(self, mode: TelnetInputMode) -> &'static str {
        self.t(match mode {
            TelnetInputMode::Normal => "Send now · no local echo",
            TelnetInputMode::LocalEcho => "Send now · auto local echo",
            TelnetInputMode::Readline => "Edit first · Enter sends",
            TelnetInputMode::ReadlineHex => "Hex pairs · Enter sends",
        })
    }

    pub(super) fn telnet_mode_help(self, mode: TelnetInputMode) -> &'static str {
        self.t(match mode {
            TelnetInputMode::Normal => "Send each key now. No local echo.",
            TelnetInputMode::LocalEcho => "Send each key now. Echo locally unless the peer takes over.",
            TelnetInputMode::Readline => "Edit locally. Press Enter to send the line.",
            TelnetInputMode::ReadlineHex => "Enter complete byte pairs, such as 41 FF. Enter sends the bytes without adding a newline.",
        })
    }

    pub(super) fn telnet_output_label(self, mode: TelnetOutputMode) -> &'static str {
        self.t(match mode {
            TelnetOutputMode::Normal => "Terminal text",
            TelnetOutputMode::Hex => "Hex bytes",
        })
    }

    pub(super) fn telnet_output_hint(self, mode: TelnetOutputMode) -> &'static str {
        self.t(match mode {
            TelnetOutputMode::Normal => "Show received text",
            TelnetOutputMode::Hex => "Show hex and ASCII",
        })
    }

    pub(super) fn telnet_output_help(self, mode: TelnetOutputMode) -> &'static str {
        self.t(match mode {
            TelnetOutputMode::Normal => "Display received text and interpret terminal controls. Sending is unchanged.",
            TelnetOutputMode::Hex => "Display received bytes in hex with printable ASCII alongside. Sending is unchanged.",
        })
    }

    /// Quick-connect parse errors.
    pub(super) fn quick_error(self, e: &purrminal_remote::quick::QuickError) -> String {
        use purrminal_remote::quick::QuickError as Q;
        match e {
            Q::Empty => self.t("type user@host:port").to_string(),
            Q::BadPort(p) => self.tf("port \"{}\" must be 1-65535", &[p]),
            Q::BadHost(h) => self.tf("\"{}\" is not a valid host", &[h]),
            Q::BadBaud(b) => self.tf("baud rate \"{}\" is not a number", &[b]),
        }
    }

    /// "3m ago" / "3 分钟前".
    pub(super) fn ago(self, secs: u64) -> String {
        if self.0 != Locale::SimplifiedChinese {
            return purrminal_remote::humanize::ago(secs);
        }
        match secs {
            0..=4 => "刚刚".into(),
            5..=59 => format!("{secs} 秒前"),
            60..=3599 => format!("{} 分钟前", secs / 60),
            3600..=86_399 => format!("{} 小时前", secs / 3600),
            _ => format!("{} 天前", secs / 86_400),
        }
    }
}

include!("i18n_zh.rs");

#[cfg(test)]
mod tests {
    use super::*;

    fn literals(src: &str) -> Vec<String> {
        let mut out = vec![];
        for pat in ["t(\"", "tf(\"", "caps(\"", "label(\"", "badge(\"", "readout(\"", "counter(\""] {
            let mut rest = src;
            while let Some(i) = rest.find(pat) {
                let ok_prefix = i == 0 || !rest.as_bytes()[i - 1].is_ascii_alphanumeric() && rest.as_bytes()[i - 1] != b'_';
                let body = &rest[i + pat.len()..];
                let mut end = 0;
                let b = body.as_bytes();
                while end < b.len() && !(b[end] == b'"' && (end == 0 || b[end - 1] != b'\\')) {
                    end += 1;
                }
                if ok_prefix {
                    out.push(body[..end].replace("\\\"", "\""));
                }
                rest = &body[end..];
            }
        }
        out
    }

    #[test]
    fn every_marked_string_has_a_translation() {
        let sources = [
            include_str!("view.rs"),
            include_str!("sftp_panel.rs"),
            include_str!("mod.rs"),
            include_str!("status.rs"),
            include_str!("style.rs"),
        ];
        let mut missing = vec![];
        for src in sources {
            for lit in literals(src) {
                if lit.is_empty() || lit.chars().all(|c| !c.is_alphabetic()) {
                    continue;
                }
                if zh(&lit).is_none() && !missing.contains(&lit) {
                    missing.push(lit);
                }
            }
        }
        assert!(missing.is_empty(), "untranslated: {missing:#?}");
    }

    /// Strings produced at runtime by `purrminal-remote` (catalog sections,
    /// editor fields, flow stages, error titles and hints).
    const RUNTIME: &[&str] = &[
        "Results", "Favorites", "Recent", "Ungrouped", "From ~/.ssh/config",
        "Name", "Group", "Tags", "Host", "Port", "User", "Auth", "Private keys", "Jump host", "Port forwards", "Device", "Baud", "Data bits", "Stop bits", "Parity", "Flow control", "Input mode", "Receive display",
        "LINK", "KEX", "TRUST", "AUTH", "SHELL", "SERIAL", "TELNET",
        "Session ended", "Connection refused", "Host did not answer", "Host not found", "Network unreachable", "Timed out", "No known_hosts file",
        "Unverified host", "Host key changed", "Host key rejected", "Authentication failed", "Key is locked", "Cannot load key", "ssh-agent unavailable",
        "Server refused request", "Connection dropped", "known_hosts unreadable", "Forward failed", "Profile problem",
        "Nothing is listening on that port. Check the port and that sshd is running.",
        "A firewall may be dropping packets. Check the address or try a jump host.",
        "The name did not resolve. Check spelling or DNS.",
        "Check the address, VPN and proxy settings.",
        "Raise the ready timeout in the profile, or check the network path.",
        "Verify the fingerprint with the server owner, then trust it.",
        "This can mean someone is intercepting the connection. If the server was reinstalled, remove the old line from known_hosts.",
        "Check the user name, or add a key / password to the profile.",
        "Check the key path in the profile.",
        "Start ssh-agent or pick another auth method.",
        "Owner", "Other", "Read", "Write", "Execute",
        "Name can't be empty", "Name can't contain /", "Name can't be . or ..", "Something with that name already exists here", "Same name as before",
        "give the connection a name", "group no longer exists", "required", "host only — put the user in the User field", "1-65535",
        "required, e.g. /dev/ttyUSB0 or COM3", "a positive number", "5, 6, 7 or 8", "a profile cannot jump through itself",
        "would create a jump loop or is not an SSH profile",
        "no agent (SSH_AUTH_SOCK unset)",
    ];

    #[test]
    fn catalog_header_only_translates_and_capitalizes_builtin_labels() {
        use CatalogSection::{Favorites, Imported, Named, Recent, Results, Ungrouped};
        for (section, en, zh) in [
            (Results, "Results", "结果"),
            (Favorites, "Favorites", "收藏"),
            (Recent, "Recent", "最近"),
            (Ungrouped, "Ungrouped", "未分组"),
            (Imported, "From ~/.ssh/config", "来自 ~/.ssh/config"),
        ] {
            assert_eq!(Translator(Locale::English).catalog_header(&section, en), en.to_uppercase());
            assert_eq!(Translator(Locale::SimplifiedChinese).catalog_header(&section, en), zh.to_uppercase());
            let named = Named(format!("§{}", en.to_lowercase()));
            assert_eq!(Translator(Locale::English).catalog_header(&named, en), en);
            assert_eq!(Translator(Locale::SimplifiedChinese).catalog_header(&named, en), en);
        }
        let named = Named("case-sensitive-demo".into());
        assert_eq!(Translator(Locale::SimplifiedChinese).catalog_header(&named, "MiXeD 工区"), "MiXeD 工区");
    }

    #[test]
    fn runtime_strings_have_translations() {
        let missing: Vec<_> = RUNTIME.iter().filter(|s| zh(s).is_none()).collect();
        assert!(missing.is_empty(), "untranslated: {missing:#?}");
        assert_eq!(Translator(Locale::SimplifiedChinese).td("Connection refused (via j@b:22)"), "连接被拒绝（经由 j@b:22）");
    }

    #[test]
    fn profile_choices_and_auth_readout_follow_the_owner_locale() {
        let en = Translator(Locale::English);
        let zh = Translator(Locale::SimplifiedChinese);
        for (auth, old_name, localized) in [
            (SshAuth::Password, "Password", "密码"),
            (SshAuth::PublicKey, "PublicKey", "公钥"),
            (SshAuth::Agent, "Agent", "SSH 代理"),
            (SshAuth::KeyboardInteractive, "KeyboardInteractive", "键盘交互"),
        ] {
            assert_eq!(en.ssh_auth_label(auth), old_name);
            assert_eq!(en.ssh_auth_readout(Some(auth)), old_name.to_ascii_lowercase());
            assert_eq!(zh.ssh_auth_label(auth), localized);
            assert_eq!(zh.ssh_auth_readout(Some(auth)), localized);
        }
        assert_eq!(en.ssh_auth_readout(None), "auto");
        assert_eq!(zh.ssh_auth_readout(None), "自动");
        for (mode, label, localized) in [
            (TelnetInputMode::Normal, "Immediate", "逐键发送"),
            (TelnetInputMode::LocalEcho, "Local echo", "本地回显"),
            (TelnetInputMode::Readline, "Send on Enter", "回车发送"),
            (TelnetInputMode::ReadlineHex, "Hex on Enter", "十六进制发送"),
        ] {
            assert_eq!(en.telnet_mode_label(mode), label);
            assert_eq!(zh.telnet_mode_label(mode), localized);
            assert_ne!(en.telnet_mode_help(mode), zh.telnet_mode_help(mode));
            assert_ne!(en.telnet_mode_hint(mode), zh.telnet_mode_hint(mode));
        }
        for (mode, label, localized) in [
            (TelnetOutputMode::Normal, "Terminal text", "终端文本"),
            (TelnetOutputMode::Hex, "Hex bytes", "十六进制字节"),
        ] {
            assert_eq!(en.telnet_output_label(mode), label);
            assert_eq!(zh.telnet_output_label(mode), localized);
            assert_ne!(en.telnet_output_help(mode), zh.telnet_output_help(mode));
            assert_ne!(en.telnet_output_hint(mode), zh.telnet_output_hint(mode));
        }
        for (parity, old_name, localized) in [
            (Parity::None, "None", "无校验"),
            (Parity::Even, "Even", "偶校验"),
            (Parity::Odd, "Odd", "奇校验"),
            (Parity::Mark, "Mark", "标记校验"),
            (Parity::Space, "Space", "空格校验"),
        ] {
            assert_eq!(en.serial_parity_label(parity), old_name);
            assert_eq!(zh.serial_parity_label(parity), localized);
            if matches!(parity, Parity::Mark | Parity::Space) {
                assert_eq!(en.serial_parity_help(parity), "Unsupported parity. Choose None, Even or Odd to connect.");
                assert_eq!(zh.serial_parity_help(parity), "不支持此校验方式。连接前请选择无校验、偶校验或奇校验。");
            } else {
                assert_eq!(en.serial_parity_help(parity), "Match the device’s parity.");
                assert_eq!(zh.serial_parity_help(parity), "请与设备的校验方式保持一致。");
            }
        }
    }

    #[test]
    fn serial_flow_previews_distinguish_saved_flags_from_effective_modes() {
        use purrminal_config::{Profile, ProfileKind, SerialOptions};
        use purrminal_remote::editor::Draft;
        let mut hints = std::collections::HashSet::new();
        for flags in 0..8 {
            let profile = Profile::new("serial:a", "Serial", ProfileKind::Serial(SerialOptions {
                rtscts: flags & 4 != 0, xon: flags & 2 != 0, xoff: flags & 1 != 0, ..Default::default()
            }));
            let flow = Draft::from_profile(&profile).unwrap().serial_flow;
            let (label, help) = Translator(Locale::English).serial_flow_choice(flow);
            let (localized, hint) = Translator(Locale::SimplifiedChinese).serial_flow_choice(flow);
            assert_eq!(label, ["Off", "XOFF", "XON", "XON/XOFF", "RTS/CTS", "Mixed", "Mixed", "Mixed"][flags]);
            assert_eq!(localized, ["关闭", "XOFF", "XON", "XON/XOFF", "RTS/CTS", "混合", "混合", "混合"][flags]);
            assert_ne!(help, hint);
            assert!(hints.insert(hint));
        }
    }

    #[test]
    fn retained_sibling_locales_do_not_interfere() {
        let en = Translator(Locale::English);
        let zh = Translator(Locale::SimplifiedChinese);
        assert_eq!(en.t("Quick connect"), "Quick connect");
        assert_eq!(zh.t("Quick connect"), "快速连接");
        assert_eq!(en.t("Connections"), "Connections");
        assert_eq!(zh.t("Connections"), "连接");
        assert_eq!(en.quick_error(&purrminal_remote::quick::QuickError::Empty), "type user@host:port");
        assert_eq!(zh.t("Quick connect"), "快速连接");
        assert_eq!(en.t("Quick connect"), "Quick connect");
    }

    #[test]
    fn templates_keep_placeholders() {
        for (en, zh) in ZH_TABLE {
            assert_eq!(en.matches("{}").count(), zh.matches("{}").count(), "{en}");
        }
        assert_eq!(Translator(Locale::SimplifiedChinese).tf("Imported {} host(s) from ~/.ssh/config", &[&2]), "已从 ~/.ssh/config 导入 2 台主机");
        assert_eq!(Translator(Locale::SimplifiedChinese).ago(120), "2 分钟前");
        assert_eq!(Translator(Locale::English).t("Connect"), "Connect");
    }
}
