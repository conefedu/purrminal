//! Chinese strings for the remote workflow views (manager, connect card,
//! editor, SFTP panel, alerts, status segments).
//!
//! English literals are the keys. `t("…")` returns the translation for the
//! active UI language; `tf("… {} …", &[&x])` translates a template then
//! fills `{}` in order. A test scans the remote sources and fails if any
//! `t("…")`/`tf("…")` literal lacks a translation.

use std::fmt::Display;
use std::sync::atomic::{AtomicBool, Ordering};

use purrminal_config::Config;

static ZH: AtomicBool = AtomicBool::new(false);

/// Follows `appearance.language` (same rule as the app catalog).
pub fn set_locale(config: &Config) {
    ZH.store(crate::i18n::Locale::for_config(config) == crate::i18n::Locale::SimplifiedChinese, Ordering::Relaxed);
}

pub fn set_chinese(on: bool) {
    ZH.store(on, Ordering::Relaxed);
}

pub fn is_chinese() -> bool {
    ZH.load(Ordering::Relaxed)
}

pub fn t(en: &str) -> &str {
    if !is_chinese() {
        return en;
    }
    zh(en).unwrap_or(en)
}

pub fn tf(template: &str, args: &[&dyn Display]) -> String {
    let mut out = String::new();
    let mut parts = t(template).split("{}");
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

/// "3m ago" / "3 分钟前".
pub fn ago(secs: u64) -> String {
    if !is_chinese() {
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

include!("i18n_zh.rs");

#[cfg(test)]
mod tests {
    use super::*;

    fn literals(src: &str) -> Vec<String> {
        let mut out = vec![];
        for pat in ["t(\"", "tf(\""] {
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

    #[test]
    fn templates_keep_placeholders() {
        for (en, zh) in ZH_TABLE {
            assert_eq!(en.matches("{}").count(), zh.matches("{}").count(), "{en}");
        }
        set_chinese(true);
        assert_eq!(tf("Imported {} host(s) from ~/.ssh/config", &[&2]), "已从 ~/.ssh/config 导入 2 台主机");
        assert_eq!(ago(120), "2 分钟前");
        set_chinese(false);
        assert_eq!(t("Connect"), "Connect");
    }
}
