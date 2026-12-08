//! End-of-line editor with private, per-connection command recall.
//! No horizontal cursor movement, completion, hex decoding, or remote redraw.
//! All state, including split UTF-8 and bracketed-paste frames, is per session.

use std::{collections::VecDeque, io};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const LIMIT: usize = 4096;
const HISTORY_LINES: usize = 30;
const HISTORY_BYTES: usize = 32 * 1024;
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
struct History {
    lines: VecDeque<String>,
    bytes: usize,
    // Index into oldest-first lines + the user's original, unsubmitted draft.
    browsing: Option<(usize, String)>,
}

impl History {
    fn record(&mut self, line: &str) {
        if line.is_empty() || line.starts_with(' ') || self.lines.back().is_some_and(|s| s == line) {
            return;
        }
        while self.lines.len() >= HISTORY_LINES || self.bytes + line.len() > HISTORY_BYTES {
            self.bytes -= self.lines.pop_front().expect("a bounded draft fits in history").len();
        }
        self.lines.push_back(line.to_owned());
        self.bytes += line.len();
    }

    fn navigate(&mut self, older: bool, draft: &str) -> Option<String> {
        let len = self.lines.len();
        if len == 0 { return None; }
        if self.browsing.is_none() {
            if !older { return None; }
            self.browsing = Some((len, draft.to_owned()));
        }
        let (index, _) = self.browsing.as_mut()?;
        if older {
            if *index == 0 { return None; }
            *index -= 1;
        } else {
            *index += 1;
            if *index == len {
                return self.browsing.take().map(|(_, original)| original);
            }
        }
        self.lines.get(*index).cloned()
    }
}

#[derive(Default)]
pub(crate) struct Readline {
    draft: String,
    history: History,
    // Sticky until Enter/clear. Never record a partly concealed line, even
    // after backspacing over hidden glyphs. Never navigate while editing one.
    private_line: bool,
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
    // ESC [ starts both ordinary arrows and a bracketed paste; ESC O
    // starts application-mode arrows but must never start a paste.
    begin_match: usize,
    application_arrow: bool,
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
            // A WILL/WONT pair can arrive between keyboard events. No
            // history or saved browsing draft may cross that boundary.
            self.history = History::default();
            self.suppress_draft();
            self.echo_revision = revision;
        }
    }

    fn suppress_draft(&mut self) {
        self.hidden_prefix = self.draft.len();
        self.private_line |= !self.draft.is_empty();
        if self.partial_len != 0 || self.begin_match != 0 || self.frame.is_some() {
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
        if !echo {
            self.hidden_prefix = self.draft.len();
            self.private_line |= !text.is_empty();
        }
    }

    fn clear(&mut self) {
        self.draft.clear();
        self.hidden_prefix = 0;
        self.history.browsing = None;
        self.private_line = false;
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

    fn recall(&mut self, older: bool, echo: bool, local: &mut Vec<u8>) {
        if self.blocked || !echo || self.private_line { return; }
        if let Some(line) = self.history.navigate(older, &self.draft) {
            self.erase_to(0, true, local);
            if !self.view_owned { local.extend_from_slice(line.as_bytes()); }
            self.draft = line;
        }
    }

    /// Dropping this editor (including at EOF) never flushes a draft.
    pub(crate) fn input_guarded(
        &mut self, bytes: &[u8], local_echo: bool, current: impl Fn() -> bool,
        mut emit: impl FnMut(Output<'_>) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut local = Vec::new();
        // Bound temporary feedback even for huge/malformed direct writes.
        for chunk in bytes.chunks(512) {
            for &b in chunk {
                // Legacy recall can redraw an entire line on just one key.
                if local.len() >= LIMIT * 4 {
                    emit(Output::Local(&local))?;
                    local.clear();
                }
                // One write may include multiple keys/lines. A blocking peer
                // send can span negotiations: stale history must not be
                // recalled by a later key in that very same write.
                let echo = local_echo && current();
                if !echo { self.suppress_draft(); }

                if let Some(frame) = &mut self.frame {
                    if frame.push(b, LIMIT - self.draft.len()) {
                        let frame = self.frame.take().unwrap();
                        if !self.blocked {
                            let text = std::str::from_utf8(&frame.text).ok();
                            if let Some(s) = text.filter(|s| !frame.refused && !s.chars().any(char::is_control)) {
                                self.append(s, echo && !self.staged_hidden);
                                if echo && !self.staged_hidden && !self.view_owned { local.extend_from_slice(s.as_bytes()); }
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
                    if self.begin_match == 1 && b == b'O' {
                        self.begin_match = 2;
                        self.application_arrow = true;
                        continue;
                    }
                    if self.begin_match == 2 && matches!(b, b'A' | b'B') {
                        self.begin_match = 0;
                        self.recall(b == b'A', echo && !self.staged_hidden, &mut local);
                        self.staged_hidden = false;
                        continue;
                    }
                    if !self.application_arrow && b == BEGIN[self.begin_match] {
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
                        self.application_arrow = false;
                        self.staged_hidden = !echo;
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
                        if result.is_ok() && echo && current() && !self.private_line {
                            self.history.record(&self.draft[..end]);
                        }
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
                    16 | 14 => self.recall(b == 16, echo, &mut local), // Ctrl-P / Ctrl-N
                    8 | 127 => {
                        if let Some((cut, _)) = self.draft.grapheme_indices(true).next_back() {
                            self.erase_to(cut, echo, &mut local);
                        }
                    }
                    0..=31 => self.reject(UNSUPPORTED, &mut local),
                    _ => {
                        if self.partial_len == 0 {
                            self.staged_hidden = !echo;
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
                                    if !echo || self.staged_hidden {
                                        self.hidden_prefix = self.draft.len();
                                        self.private_line = true;
                                    }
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

    #[cfg(test)]
    fn input(&mut self, bytes: &[u8], echo: bool, emit: impl FnMut(Output<'_>) -> io::Result<()>) -> io::Result<()> {
        self.input_guarded(bytes, echo, || true, emit)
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
            b"ab\xffcd".as_slice(), b"ab\xc3", b"ab\xe2(\xa1", b"x\x1b[Cfoo",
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

    #[test]
    fn history_is_bounded_and_blank_duplicate_private_and_failed_submits_stay_out() {
        let mut r = Readline::default();
        r.own_view();
        for i in 0..HISTORY_LINES + 2 {
            feed(&mut r, format!("line-{i}\r").as_bytes(), true);
        }
        assert_eq!(r.history.lines.len(), HISTORY_LINES);
        assert_eq!(r.history.lines.front().unwrap(), "line-2");
        let mut big = "x".repeat(LIMIT - 1);
        for suffix in b'a'..=b'p' {
            big.push(suffix as char);
            r.paste(&big, true).unwrap();
            feed(&mut r, b"\r", true);
            big.pop();
        }
        assert_eq!(r.history.bytes, HISTORY_BYTES);
        assert_eq!(r.history.lines.len(), HISTORY_BYTES / LIMIT);
        let last = r.history.lines.back().unwrap().clone();
        let expected = r.history.lines.clone();
        r.paste(&last, true).unwrap();
        feed(&mut r, b"\r\r omit me\r", true);
        feed(&mut r, b"hidden", false);
        feed(&mut r, b"\x7f\x7f\x7f\x7f\x7f\x7fsuffix\r", true);
        feed(&mut r, b"unsent\x03", true);
        feed(&mut r, b"failed", true);
        assert!(r.input(b"\r", true, |out| match out {
            Output::Peer(_) => Err(io::ErrorKind::BrokenPipe.into()),
            _ => Ok(()),
        }).is_err());
        assert_eq!(r.history.lines, expected);
        feed(&mut r, b"\x10", true);
        assert_eq!(r.visible_draft(), Some(last.as_str()));
    }

    #[test]
    fn echo_revocation_inside_one_write_blocks_later_history_keys() {
        use std::cell::Cell;
        let mut r = Readline::default();
        r.own_view();
        feed(&mut r, b"before\r", true);
        let current = Cell::new(true);
        let mut sent = vec![];
        r.input_guarded(b"visible\rlater\x10\r", true, || current.get(), |out| {
            if let Output::Peer(line) = out {
                sent.push(line.to_vec());
                current.set(false); // peer changed ECHO while the write was pending
            }
            Ok(())
        }).unwrap();
        assert_eq!(sent, [b"visible\n".as_slice(), b"later\n"]);
        r.sync_echo(2);
        feed(&mut r, b"\x1b[A", true);
        assert!(r.visible_draft().is_none());
    }

    #[test]
    fn recall_sequences_split_anywhere_and_do_not_consume_a_paste_or_rewrite_history() {
        for up in [b"\x1b[A".as_slice(), b"\x1bOA", b"\x10"] {
            for down in [b"\x1b[B".as_slice(), b"\x1bOB", b"\x0e"] {
                for i in 0..=up.len() {
                    for j in 0..=down.len() {
                        let mut r = Readline::default();
                        feed(&mut r, "早\r晚".as_bytes(), true);
                        let mut redraw = feed(&mut r, &up[..i], true).0;
                        redraw.extend(feed(&mut r, &up[i..], true).0);
                        assert_eq!(redraw, [b"\x08 \x08\x08 \x08".as_slice(), "早".as_bytes()].concat());
                        // Edit a copy, not the stored command. Down restores
                        // the unfinished draft, not the edited copy.
                        feed(&mut r, &[BEGIN, b"!", END].concat(), true);
                        feed(&mut r, &down[..j], true);
                        feed(&mut r, &down[j..], true);
                        assert_eq!(r.draft, "晚");
                        feed(&mut r, up, true);
                        assert_eq!(r.draft, "早");
                    }
                }
            }
        }
    }
}
