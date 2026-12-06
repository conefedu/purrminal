//! Per-session status-bar segments for SSH panes opened from the hub:
//! link state, SSH-ping latency, negotiated cipher and bytes in/out.

use gpui::*;
use purrminal_remote::humanize;

use super::i18n::t;
use super::style::{dc, tk, Tone};
use super::LinkStats;

/// `chacha20-poly1305@openssh.com` → `chacha20-poly1305`.
pub fn short_cipher(c: &str) -> &str {
    c.split('@').next().unwrap_or(c)
}

pub fn latency_tone(ms: u32) -> Tone {
    match ms {
        0..=79 => Tone::Success,
        80..=199 => Tone::Signal,
        _ => Tone::Danger,
    }
}

/// Segments, widest-first droppable: cipher goes first on narrow windows.
pub fn segments(s: &LinkStats, width: Pixels) -> Vec<AnyElement> {
    let c = tk();
    let mut out: Vec<AnyElement> = vec![];
    let sep = || dc::slash(c.line_strong, 12.).into_any_element();
    let (state, tone) = match s.state {
        "live" => (t("Live"), Tone::Success),
        "retry" => (t("Retrying"), Tone::Signal),
        _ => (t("Down"), Tone::Danger),
    };
    out.push(dc::status_segment(t("SSH"), state.to_string(), Some(tone)).into_any_element());
    out.push(sep());
    let rtt = s.rtt_ms.map(|ms| format!("{ms} ms")).unwrap_or_else(|| "…".into());
    out.push(dc::status_segment(t("RTT"), rtt, s.rtt_ms.map(latency_tone)).into_any_element());
    if width >= px(900.) {
        if let Some(cipher) = &s.cipher {
            out.push(sep());
            out.push(dc::status_segment(t("Cipher"), short_cipher(cipher).to_string(), None).id("status-cipher").tooltip(dc::tooltip(s.kex.clone().unwrap_or_default(), None)).into_any_element());
        }
    }
    out.push(sep());
    out.push(dc::status_segment(t("In"), format!("↓ {}", humanize::bytes(s.rx)), None).into_any_element());
    out.push(dc::status_segment(t("Out"), format!("↑ {}", humanize::bytes(s.tx)), None).into_any_element());
    out
}

#[cfg(test)]
mod tests {
    use super::{latency_tone, short_cipher, Tone};

    #[test]
    fn cipher_and_latency_formatting() {
        assert_eq!(short_cipher("chacha20-poly1305@openssh.com"), "chacha20-poly1305");
        assert_eq!(short_cipher("aes256-ctr"), "aes256-ctr");
        assert_eq!(latency_tone(12), Tone::Success);
        assert_eq!(latency_tone(150), Tone::Signal);
        assert_eq!(latency_tone(900), Tone::Danger);
    }
}
