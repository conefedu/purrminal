//! Deliberately small, end-of-line-only editor for Telnet's text Readline mode.
//! No history, cursor movement, completion, hex decoding, or remote redraw.
//! All state, including split UTF-8 and bracketed-paste frames, is per session.

use std::io;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const LIMIT: usize = 4096;
const BEGIN: &[u8] = b"\x1b[200~";
const END: &[u8] = b"\x1b[201~";
const TOO_LONG: &[u8] =
    "\r\n[Purrminal: line exceeds 4096 bytes; discarded. Enter or Ctrl-U to resume.]\r\n[输入超过 4096 字节，已取消。按 Enter 或 Ctrl-U 继续。]\r\n".as_bytes();
const UNSUPPORTED: &[u8] =
    "\r\n[Purrminal: unsupported editing key or text; line discarded. Enter or Ctrl-U to resume.]\r\n[不支持此按键或文本，已取消当前行。按 Enter 或 Ctrl-U 继续。]\r\n".as_bytes();
const BAD_PASTE: &[u8] =
    "\r\n[Purrminal: paste not added; use one printable line within 4096 bytes.]\r\n[未粘贴：请输入一行可打印文本，总计不超过 4096 字节。]\r\n".as_bytes();

/// Only Peer goes through output-newline translation and Telnet IAC escaping.
/// Local is trusted editor feedback, not arbitrary terminal control input.
pub(crate) enum Output<'a> {
    Local(&'a [u8]),
    /// The line's socket write succeeded. Recheck ECHO before local display.
    Committed(&'a [u8]),
    Peer(&'a [u8]),
}

#[derive(Default)]
struct PasteFrame {
    text: Vec<u8>,
    matched: usize,
    refused: bool,
}

impl PasteFrame {
    /// Consume even refused frames through the exact closing delimiter; never
    /// treat an embedded Enter or Ctrl-U as a real keyboard event.
    fn push(&mut self, b: u8, room: usize) -> bool {
        if END[self.matched] == b {
            self.matched += 1;
            return self.matched == END.len();
        }
        if self.matched != 0 {
            self.refused = true; // a literal ESC isn't printable input
        }
        self.matched = usize::from(b == END[0]);
        if self.matched == 0 && !self.refused {
            if b.is_ascii_control() || self.text.len() >= room {
                self.refused = true;
            } else {
                self.text.push(b);
            }
        }
        false
    }
}

#[derive(Default)]
pub(crate) struct Readline {
    draft: String,
    // If server-side echo was negotiated, never redisplay this prefix or
    // erase the prompt when a user backspaces into non-echoed text.
    hidden_prefix: usize,
    // An app-owned view renders the draft separately from peer scrollback.
    // Legacy session readers still receive incremental terminal echo by default.
    view_owned: bool,
    echo_revision: u64,
    // A UTF-8 scalar or paste frame can span ECHO negotiations. If any
    // part was suppressed, never expose it when the unit is completed.
    staged_hidden: bool,
    partial: [u8; 4],
    partial_len: usize,
    begin_match: usize,
    frame: Option<PasteFrame>,
    blocked: bool,
    saw_cr: bool,
}

impl Readline {
    pub(crate) fn own_view(&mut self) {
        if !self.view_owned {
            self.view_owned = true;
            // Even a late opt-in must not re-echo text already handled by
            // the legacy terminal view.
            self.suppress_draft();
        }
    }

    pub(crate) fn sync_echo(&mut self, revision: u64) {
        if revision != self.echo_revision {
            if self.view_owned { self.suppress_draft(); }
            self.echo_revision = revision;
        }
    }

    fn suppress_draft(&mut self) {
        self.hidden_prefix = self.draft.len();
        if self.view_owned && (self.partial_len != 0 || self.begin_match != 0 || self.frame.is_some()) {
            self.staged_hidden = true;
        }
    }

    pub(crate) fn visible_draft(&self) -> Option<&str> {
        (self.view_owned && self.hidden_prefix < self.draft.len())
            .then(|| &self.draft[self.hidden_prefix..])
    }

    /// Raw clipboard *text*, before terminal paste encoding. Rejections are
    /// atomic, including lone and trailing newlines. No prefix is sent/added.
    /// Returns whether the caller should locally echo this exact text.
    pub(crate) fn paste(&mut self, text: &str, echo: bool) -> io::Result<bool> {
        if text.is_empty() {
            return Ok(false);
        }
        if self.blocked || self.partial_len != 0 || self.begin_match != 0 || self.frame.is_some() {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "finish or clear the current line first"));
        }
        if text.len() > LIMIT - self.draft.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "paste must be one printable line within 4096 bytes"));
        }
        if text.chars().any(char::is_control) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "paste must not contain line breaks or control characters"));
        }
        self.append(text, echo);
        self.saw_cr = false;
        Ok(echo && !self.view_owned)
    }

    fn append(&mut self, text: &str, echo: bool) {
        self.draft.push_str(text);
        if !echo { self.hidden_prefix = self.draft.len(); }
    }

    fn clear(&mut self) {
        self.draft.clear();
        self.hidden_prefix = 0;
        self.partial_len = 0;
        self.staged_hidden = false;
        self.blocked = false;
    }

    fn reject(&mut self, why: &[u8], local: &mut Vec<u8>) {
        if !self.blocked {
            self.clear();
            self.blocked = true;
            local.extend_from_slice(why);
        }
    }

    fn erase_to(&mut self, cut: usize, echo: bool, local: &mut Vec<u8>) {
        if echo && !self.view_owned {
            let visible = &self.draft[cut.max(self.hidden_prefix)..];
            for _ in 0..UnicodeWidthStr::width(visible) {
                local.extend_from_slice(b"\x08 \x08");
            }
        }
        self.draft.truncate(cut);
        self.hidden_prefix = self.hidden_prefix.min(cut);
    }

    /// Dropping this editor (including at EOF) never flushes a draft.
    pub(crate) fn input(
        &mut self, bytes: &[u8], echo: bool,
        mut emit: impl FnMut(Output<'_>) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut local = Vec::new();
        // Bound temporary feedback even for huge/malformed direct writes.
        for chunk in bytes.chunks(512) {
            for &b in chunk {
                if !echo { self.suppress_draft(); }

                if let Some(frame) = &mut self.frame {
                    if frame.push(b, LIMIT - self.draft.len()) {
                        let frame = self.frame.take().unwrap();
                        if !self.blocked {
                            let text = std::str::from_utf8(&frame.text).ok();
                            if let Some(s) = text.filter(|s| !frame.refused && !s.chars().any(char::is_control)) {
                                self.append(s, echo && !self.staged_hidden);
                                if echo && !self.view_owned { local.extend_from_slice(s.as_bytes()); }
                            } else {
                                local.extend_from_slice(BAD_PASTE);
                                // Only the legacy echo shares the notice's cursor.
                                if !self.view_owned { self.hidden_prefix = self.draft.len(); }
                            }
                        }
                        self.staged_hidden = false;
                    }
                    continue;
                }
                if self.begin_match != 0 {
                    if b == BEGIN[self.begin_match] {
                        self.begin_match += 1;
                        if self.begin_match == BEGIN.len() {
                            self.begin_match = 0;
                            self.frame = Some(PasteFrame::default());
                        }
                        continue;
                    }
                    self.begin_match = 0;
                    self.reject(UNSUPPORTED, &mut local);
                }
                if b == b'\n' && self.saw_cr {
                    self.saw_cr = false;
                    continue;
                }
                self.saw_cr = b == b'\r';
                if b.is_ascii() && self.partial_len != 0 {
                    self.reject(UNSUPPORTED, &mut local);
                }
                match b {
                    0x1b => {
                        self.begin_match = 1;
                        self.staged_hidden = self.view_owned && !echo;
                    }
                    3 | 21 => { // Ctrl-C cancels; Ctrl-U kills the entire line.
                        if b == 21 { self.erase_to(0, echo, &mut local); }
                        else if echo { local.extend_from_slice(b"^C\r\n"); }
                        self.clear();
                    }
                    b'\r' | b'\n' => {
                        if self.blocked {
                            self.clear(); // recovery Enter is NOT a submission
                            continue;
                        }
                        if echo && !self.view_owned { local.extend_from_slice(b"\r\n"); }
                        if !local.is_empty() {
                            emit(Output::Local(&local))?;
                            local.clear();
                        }
                        // Always generate LF here, before configured outbound
                        // translation. Never replay a partially delivered line.
                        self.draft.push('\n');
                        let result = emit(Output::Peer(self.draft.as_bytes()));
                        // Only committed, previously visible text belongs in
                        // scrollback. Do not echo a failed or fully hidden line.
                        let end = self.draft.len() - 1;
                        if result.is_ok() && self.view_owned && echo && (end == 0 || self.hidden_prefix < end) {
                            local.extend_from_slice(&self.draft.as_bytes()[self.hidden_prefix..end]);
                            local.extend_from_slice(b"\r\n");
                        }
                        self.clear();
                        result?;
                        if !local.is_empty() {
                            emit(Output::Committed(&local))?;
                            local.clear();
                        }
                    }
                    _ if self.blocked => {}
                    8 | 127 => {
                        if let Some((cut, _)) = self.draft.grapheme_indices(true).next_back() {
                            self.erase_to(cut, echo, &mut local);
                        }
                    }
                    0..=31 => self.reject(UNSUPPORTED, &mut local),
                    _ => {
                        if self.partial_len == 0 {
                            self.staged_hidden = self.view_owned && !echo;
                        }
                        self.partial[self.partial_len] = b;
                        self.partial_len += 1;
                        match std::str::from_utf8(&self.partial[..self.partial_len]) {
                            Ok(s) => {
                                if s.chars().any(char::is_control) {
                                    self.reject(UNSUPPORTED, &mut local);
                                } else if s.len() > LIMIT - self.draft.len() {
                                    self.reject(TOO_LONG, &mut local);
                                } else {
                                    self.draft.push_str(s);
                                    if !echo || self.staged_hidden { self.hidden_prefix = self.draft.len(); }
                                    else if !self.view_owned { local.extend_from_slice(s.as_bytes()); }
                                    self.partial_len = 0;
                                    self.staged_hidden = false;
                                }
                            }
                            Err(e) if e.error_len().is_none() && self.partial_len < 4 => {}
                            Err(_) => self.reject(UNSUPPORTED, &mut local),
                        }
                    }
                }
            }
            if !local.is_empty() {
                emit(Output::Local(&local))?;
                local.clear();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(r: &mut Readline, input: &[u8], echo: bool) -> (Vec<u8>, Vec<Vec<u8>>) {
        let mut local = vec![];
        let mut peer = vec![];
        r.input(input, echo, |out| {
            match out {
                Output::Local(bytes) | Output::Committed(bytes) => local.extend_from_slice(bytes),
                Output::Peer(line) => peer.push(line.to_vec()),
            }
            Ok(())
        }).unwrap();
        (local, peer)
    }

    #[test]
    fn only_enter_submits_each_edited_line_for_every_input_split() {
        let input = "A我e\u{301}\x7f👩‍💻\x08B\r\nC\x15DE\x03F\n\n".as_bytes();
        for split in 0..=input.len() {
            let mut r = Readline::default();
            let (_, mut lines) = feed(&mut r, &input[..split], true);
            lines.extend(feed(&mut r, &input[split..], true).1);
            assert_eq!(lines, ["A我B\n", "F\n", "\n"].map(|s| s.as_bytes()), "split {split}");
        }
        let mut r = Readline::default();
        let (local, wire) = feed(&mut r, "我\x7f".as_bytes(), true);
        assert_eq!(local, "我\x08 \x08\x08 \x08".as_bytes());
        assert!(wire.is_empty());
    }

    #[test]
    fn local_feedback_never_replays_unseen_prefix() {
        let mut r = Readline::default();
        assert_eq!(feed(&mut r, b"secret", false), (vec![], vec![]));
        assert!(feed(&mut r, b"\x7f", true).0.is_empty());
        let (visible, lines) = feed(&mut r, b"x\x7f!\r", true);
        assert_eq!(visible, b"x\x08 \x08!\r\n");
        assert_eq!(lines, [b"secre!\n"]);
    }

    #[test]
    fn invalid_keyboard_input_never_submits_a_truncated_line() {
        for unsupported in [
            b"ab\xffcd".as_slice(), b"ab\xc3", b"ab\xe2(\xa1", b"x\x1b[Afoo",
            b"x\x1bOPfoo", b"x\0foo", b"ab\xc2\x85cd",
        ] {
            let mut r = Readline::default();
            assert!(feed(&mut r, unsupported, false).1.is_empty());
            let (notice, lines) = feed(&mut r, b"\r\nGOOD\r", false);
            assert_eq!(lines, [b"GOOD\n"], "{unsupported:?}; {notice:?}");
        }
        let mut r = Readline::default();
        assert!(feed(&mut r, &vec![b'x'; LIMIT + 1], false).0.starts_with(TOO_LONG));
        assert_eq!(r.draft.len(), 0);
        assert_eq!(r.paste("ok", true).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(feed(&mut r, b"suffix\nOK\r", false).1, [b"OK\n"]);
        let mut exact = vec![b'z'; LIMIT];
        assert!(feed(&mut r, &exact, false).1.is_empty());
        exact.push(b'\n');
        assert_eq!(feed(&mut r, b"\r", false).1, [exact]);
    }

    #[test]
    fn typed_paste_rejects_atomically_and_preserves_source_and_draft() {
        let mut r = Readline::default();
        assert!(!r.paste("key", false).unwrap());
        for text in ["\n", "x\r", "\r\ny", "x\x1b[201~y", "x\0y", "a\u{0085}b", "\x7f"] {
            assert_eq!(r.paste(text, true).unwrap_err().kind(), io::ErrorKind::InvalidData);
            assert_eq!(&r.draft, "key");
        }
        assert_eq!(r.paste(&"a".repeat(LIMIT - 2), true).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        assert!(r.paste("我", true).unwrap());
        assert_eq!(feed(&mut r, b"\r", false).1, ["key我\n".as_bytes()]);
        feed(&mut r, &[0xc3], true);
        assert_eq!(r.paste("later", true).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        feed(&mut r, &[0xa9], false);
        assert!(!r.paste("", false).unwrap());
        assert_eq!(feed(&mut r, b"\r", false).1, ["é\n".as_bytes()]);
    }

    #[test]
    fn bracketed_paste_is_staged_even_across_writes_and_bad_frames_cannot_submit() {
        for (payload, want) in [
            ("色彩".as_bytes(), "pre色彩\n"), (b"one\rtwo", "pre\n"),
            (b"\n\x15\x03\r", "pre\n"), (b"\x1b[20Xbad", "pre\n"),
            (&[0xff, b'x'], "pre\n"),
        ] {
            let data = [b"pre".as_slice(), BEGIN, payload, END].concat();
            for split in 0..=data.len() {
                let mut r = Readline::default();
                assert!(feed(&mut r, &data[..split], true).1.is_empty());
                assert!(feed(&mut r, &data[split..], true).1.is_empty());
                assert_eq!(feed(&mut r, b"\r", false).1, [want.as_bytes()], "split {split}");
            }
        }
        let mut r = Readline::default();
        feed(&mut r, BEGIN, true);
        let (_, lines) = feed(&mut r, &vec![b'a'; LIMIT * 20], false);
        assert!(lines.is_empty());
        let frame = r.frame.as_ref().unwrap();
        assert!(frame.refused && frame.text.len() <= LIMIT);
        assert!(feed(&mut r, b"\r\x03\r", true).1.is_empty());
        assert!(feed(&mut r, END, true).0.starts_with(BAD_PASTE));
        assert_eq!(feed(&mut r, b"OK\r", false).1, [b"OK\n"]);
    }

    #[test]
    fn owned_view_never_emits_unsubmitted_text_or_commit_on_failure() {
        let mut r = Readline::default();
        r.own_view();
        assert_eq!(feed(&mut r, "A我e\u{301}\x7f".as_bytes(), true), (vec![], vec![]));
        assert_eq!(r.visible_draft(), Some("A我"));
        assert!(!r.paste("!", true).unwrap());
        assert_eq!(feed(&mut r, b"\x15", true), (vec![], vec![]));
        assert_eq!(r.visible_draft(), None);
        feed(&mut r, b"once", true);
        let error = r.input(b"\r", true, |out| match out {
            Output::Peer(line) => {
                assert_eq!(line, b"once\n");
                Err(io::ErrorKind::BrokenPipe.into())
            }
            _ => panic!("failed submit must not echo in the terminal"),
        }).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(r.visible_draft(), None);
        assert_eq!(feed(&mut r, b"next\r", true), (b"next\r\n".to_vec(), vec![b"next\n".to_vec()]));
    }

    #[test]
    fn staged_units_crossing_echo_transitions_never_reappear() {
        for bytes in ["我".as_bytes().to_vec(), [BEGIN, b"private", END].concat()] {
            for cut in 1..bytes.len() {
                let mut r = Readline::default();
                r.own_view();
                assert_eq!(feed(&mut r, &bytes[..cut], true), (vec![], vec![]));
                // No keyboard write between WILL and WONT.
                r.sync_echo(2);
                assert_eq!(feed(&mut r, &bytes[cut..], true), (vec![], vec![]));
                assert_eq!(r.visible_draft(), None, "split {cut}");
                assert_eq!(feed(&mut r, b"x", true), (vec![], vec![]));
                assert_eq!(r.visible_draft(), Some("x"));
                let (local, wire) = feed(&mut r, b"\r", true);
                assert_eq!(local, b"x\r\n");
                assert_eq!(wire, [if bytes.starts_with(BEGIN) { b"private".as_slice() }
                    else { "我".as_bytes() }].map(|secret| [secret, b"x\n"].concat()));
            }
        }
    }

    #[test]
    fn failed_submission_never_replays_line() {
        let mut r = Readline::default();
        let e = r.input(b"once\r", false, |_| Err(io::ErrorKind::BrokenPipe.into())).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(feed(&mut r, b"next\r", false).1, [b"next\n"]);
    }
}
