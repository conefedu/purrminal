//! Grapheme-aware local line editor with private, per-connection command recall.
//! Text or validated hex-byte submission. No completion or remote redraw.
//! All state, including split UTF-8 and bracketed-paste frames, is per session.

use std::{collections::VecDeque, io};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};
use unicode_width::UnicodeWidthStr;

const LIMIT: usize = 4096;
const HISTORY_LINES: usize = 30;
const HISTORY_BYTES: usize = 32 * 1024;
#[cfg(test)]
const BEGIN: &[u8] = b"\x1b[200~";
const END: &[u8] = b"\x1b[201~";
const TOO_LONG: &[u8] =
    "\r\n[Purrminal: line exceeds 4096 bytes; discarded. Enter or Ctrl-U to resume.]\r\n[输入超过 4096 字节，已取消。按 Enter 或 Ctrl-U 继续。]\r\n".as_bytes();
const UNSUPPORTED: &[u8] =
    "\r\n[Purrminal: unsupported editing key or text; line discarded. Enter or Ctrl-U to resume.]\r\n[不支持此按键或文本，已取消当前行。按 Enter 或 Ctrl-U 继续。]\r\n".as_bytes();
const BAD_PASTE: &[u8] =
    "\r\n[Purrminal: paste not added; use one printable line within 4096 bytes.]\r\n[未粘贴：请输入一行可打印文本，总计不超过 4096 字节。]\r\n".as_bytes();

const BAD_HEX: &[u8] = "\r\n[Purrminal: invalid hex; nothing sent. Re-enter complete pairs such as 41 FF.]\r\n[十六进制输入无效，未发送。请重新输入完整字节，如 41 FF。]\r\n".as_bytes();

/// Tabby accepts whitespace-separated runs with optional lowercase 0x.
/// Validate the whole draft before emitting anything: never send a decoded
/// prefix, silently pad a half-byte, or forward the original notation.
fn decode_hex(line: &str) -> Option<Vec<u8>> {
    fn nibble(c: u8) -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    }
    let mut bytes = Vec::with_capacity(line.len() / 2);
    // JS whitespace includes the byte-order mark (not Rust's is_whitespace).
    for token in line.split(|c: char| c.is_whitespace() || c == '\u{feff}').filter(|s| !s.is_empty()) {
        let digits = token.strip_prefix("0x").unwrap_or(token).as_bytes();
        if digits.is_empty() || digits.len() % 2 != 0 { return None; }
        for pair in digits.chunks_exact(2) {
            bytes.push(nibble(pair[0])? << 4 | nibble(pair[1])?);
        }
    }
    Some(bytes)
}

/// Only Peer goes through output-newline translation and Telnet IAC escaping.
/// Local is trusted editor feedback, not arbitrary terminal control input.
pub(crate) enum Output<'a> {
    Local(&'a [u8]),
    /// The line's socket write succeeded. Recheck ECHO before local display.
    Committed(&'a [u8]),
    Peer(&'a [u8]),
}

#[derive(Clone, Copy)]
enum Key { Older, Newer, Left, Right, Home, End, Delete, Backspace }

#[derive(Clone, Copy)]
enum Escape { Start, Csi, Ss3, Tilde(Key), Paste(usize) }
enum EscapeResult { Pending(Escape), Key(Key), Paste, Invalid }

impl Escape {
    fn step(self, b: u8) -> EscapeResult {
        use EscapeResult::{Invalid, Key as Edit, Pending};
        match (self, b) {
            (Self::Start, b'[') => Pending(Self::Csi),
            (Self::Start, b'O') => Pending(Self::Ss3),
            (Self::Csi | Self::Ss3, b'A') => Edit(Key::Older),
            (Self::Csi | Self::Ss3, b'B') => Edit(Key::Newer),
            (Self::Csi | Self::Ss3, b'C') => Edit(Key::Right),
            (Self::Csi | Self::Ss3, b'D') => Edit(Key::Left),
            (Self::Csi | Self::Ss3, b'H') => Edit(Key::Home),
            (Self::Csi | Self::Ss3, b'F') => Edit(Key::End),
            (Self::Csi, b'1' | b'7') => Pending(Self::Tilde(Key::Home)),
            (Self::Csi, b'4' | b'8') => Pending(Self::Tilde(Key::End)),
            (Self::Csi, b'3') => Pending(Self::Tilde(Key::Delete)),
            (Self::Tilde(key), b'~') => Edit(key),
            (Self::Csi, b'2') => Pending(Self::Paste(0)),
            (Self::Paste(i @ 0..=1), b'0') => Pending(Self::Paste(i + 1)),
            (Self::Paste(2), b'~') => EscapeResult::Paste,
            _ => Invalid,
        }
    }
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
    browsing: Option<(usize, String, usize)>,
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

    fn navigate(&mut self, older: bool, draft: &str, cursor: usize) -> Option<(String, usize)> {
        let len = self.lines.len();
        if len == 0 { return None; }
        if self.browsing.is_none() {
            if !older { return None; }
            self.browsing = Some((len, draft.to_owned(), cursor));
        }
        let (index, _, _) = self.browsing.as_mut()?;
        if older {
            if *index == 0 { return None; }
            *index -= 1;
        } else {
            *index += 1;
            if *index == len {
                return self.browsing.take().map(|(_, original, cursor)| (original, cursor));
            }
        }
        self.lines.get(*index).map(|line| (line.clone(), line.len()))
    }
}

#[derive(Default)]
pub(crate) struct Readline {
    hex: bool,
    draft: String,
    cursor: usize, // UTF-8 byte offset at a grapheme boundary of the editable segment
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
    escape: Option<Escape>,
    frame: Option<PasteFrame>,
    blocked: bool,
    saw_cr: bool,
}

impl Readline {
    pub(crate) fn new(hex: bool) -> Self { Self { hex, ..Self::default() } }

    pub(crate) fn own_view(&mut self) {
        if !self.view_owned {
            self.view_owned = true;
            // Even a late opt-in must not re-echo text already handled by
            // the legacy terminal view.
            self.suppress_draft();
            self.cursor = self.draft.len();
        }
    }

    pub(crate) fn sync_echo(&mut self, revision: u64) {
        if revision != self.echo_revision {
            // A WILL/WONT pair can arrive between keyboard events. No
            // history or saved browsing draft may cross that boundary.
            self.history = History::default();
            self.suppress_draft();
            self.cursor = self.draft.len();
            self.echo_revision = revision;
        }
    }

    fn suppress_draft(&mut self) {
        self.hidden_prefix = self.draft.len();
        self.private_line |= !self.draft.is_empty();
        if self.partial_len != 0 || self.escape.is_some() || self.frame.is_some() {
            self.staged_hidden = true;
        }
    }

    pub(crate) fn visible_draft(&self) -> Option<&str> {
        (self.view_owned && self.hidden_prefix < self.draft.len())
            .then(|| &self.draft[self.hidden_prefix..])
    }

    pub(crate) fn visible_cursor(&self) -> usize {
        self.cursor.saturating_sub(self.hidden_prefix)
    }

    /// Raw clipboard *text*, before terminal paste encoding. Rejections are
    /// atomic, including lone and trailing newlines. No prefix is sent/added.
    /// Return trusted legacy echo/redraw, not peer output.
    pub(crate) fn paste(&mut self, text: &str, echo: bool) -> io::Result<Vec<u8>> {
        if text.is_empty() {
            return Ok(Vec::new());
        }
        if self.blocked || self.partial_len != 0 || self.escape.is_some() || self.frame.is_some() {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "finish or clear the current line first"));
        }
        if text.len() > LIMIT - self.draft.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "paste must be one printable line within 4096 bytes"));
        }
        if text.chars().any(char::is_control) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "paste must not contain line breaks or control characters"));
        }
        let mut local = Vec::new();
        self.insert(text, echo, &mut local);
        self.saw_cr = false;
        Ok(local)
    }

    fn width(&self, start: usize, end: usize) -> usize {
        UnicodeWidthStr::width(&self.draft[start..end])
    }

    /// For legacy terminal-stream feedback only. Keep all motion relative to
    /// the visible, self-owned text, never move into the peer prompt/hidden prefix.
    fn start_rewrite(&self, local: &mut Vec<u8>) -> usize {
        local.extend(std::iter::repeat_n(8, self.width(self.hidden_prefix, self.cursor)));
        self.width(self.hidden_prefix, self.draft.len())
    }

    fn finish_rewrite(&self, old_width: usize, local: &mut Vec<u8>) {
        let text = &self.draft[self.hidden_prefix..];
        let width = UnicodeWidthStr::width(text);
        local.extend_from_slice(text.as_bytes());
        local.extend(std::iter::repeat_n(b' ', old_width.saturating_sub(width)));
        local.extend(std::iter::repeat_n(8, old_width.max(width).saturating_sub(self.width(self.hidden_prefix, self.cursor))));
    }

    fn snap_cursor(&mut self, floor: usize) {
        // Inserting a joining character, or deleting between two clusters,
        // can form a *new* grapheme across the old cursor on either side.
        if self.cursor != self.draft.len() && self.cursor != floor {
            let editable = &self.draft[floor..];
            // Start one scalar before the splice: its next boundary is the
            // first at or after the edit. Supply the whole editable segment
            // for contextual rules (flags, conjuncts, ZWJ), not bytes before floor.
            let before = editable[..self.cursor - floor].char_indices().next_back().unwrap().0;
            let mut cursor = GraphemeCursor::new(before, editable.len(), true);
            self.cursor = floor + cursor.next_boundary(editable, 0)
                .expect("the entire editable segment was supplied").unwrap_or(editable.len());
        }
    }

    fn insert(&mut self, text: &str, echo: bool, local: &mut Vec<u8>) {
        if text.is_empty() { return; }
        if echo { self.cursor = self.cursor.max(self.hidden_prefix); }
        let at_end = self.cursor == self.draft.len();
        let redraw = (echo && !self.view_owned && !at_end).then(|| self.start_rewrite(local));
        self.draft.insert_str(self.cursor, text);
        self.cursor += text.len();
        if !echo {
            self.hidden_prefix = self.draft.len();
            self.private_line = true;
        }
        self.snap_cursor(if echo { self.hidden_prefix } else { 0 });
        if let Some(width) = redraw { self.finish_rewrite(width, local); }
        else if echo && !self.view_owned { local.extend_from_slice(text.as_bytes()); }
    }

    fn clear(&mut self) {
        self.draft.clear();
        self.cursor = 0;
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
        // Used for tail backspace, clear, and history replacement.
        if echo && !self.view_owned {
            local.extend_from_slice(&self.draft.as_bytes()[self.cursor.max(self.hidden_prefix)..]);
            let visible = &self.draft[cut.max(self.hidden_prefix)..];
            for _ in 0..UnicodeWidthStr::width(visible) {
                local.extend_from_slice(b"\x08 \x08");
            }
        }
        self.draft.truncate(cut);
        self.cursor = cut;
        self.hidden_prefix = self.hidden_prefix.min(cut);
    }

    fn recall(&mut self, older: bool, echo: bool, local: &mut Vec<u8>) {
        if self.blocked || !echo || self.private_line { return; }
        if let Some((line, cursor)) = self.history.navigate(older, &self.draft, self.cursor) {
            self.erase_to(0, true, local);
            if !self.view_owned {
                local.extend_from_slice(line.as_bytes());
                local.extend(std::iter::repeat_n(8, UnicodeWidthStr::width(&line[cursor..])));
            }
            self.draft = line;
            self.cursor = cursor;
        }
    }

    fn edit(&mut self, key: Key, echo: bool, local: &mut Vec<u8>) {
        if self.blocked { return; }
        if matches!(key, Key::Older | Key::Newer) {
            self.recall(matches!(key, Key::Older), echo, local);
            return;
        }
        let floor = if echo { self.hidden_prefix } else { 0 };
        self.cursor = self.cursor.max(floor);
        let prev = |floor: usize| self.draft[floor..self.cursor].grapheme_indices(true)
            .next_back().map_or(floor, |(i, _)| floor + i);
        let next = || self.draft[self.cursor..].graphemes(true).next().map_or(self.cursor, |g| self.cursor + g.len());
        let dest = match key {
            Key::Home => floor,
            Key::End => self.draft.len(),
            Key::Left => prev(floor),
            Key::Right => next(),
            Key::Backspace | Key::Delete => {
                let (from, to) = if matches!(key, Key::Backspace) {
                    // Preserve backspace across a previously concealed prefix,
                    // without drawing its contents or erasing the peer prompt.
                    (prev(if self.cursor == floor { 0 } else { floor }), self.cursor)
                } else { (self.cursor, next()) };
                if from == to { return; }
                if to == self.draft.len() && self.cursor == to {
                    self.erase_to(from, echo, local);
                } else {
                    let old = (echo && !self.view_owned).then(|| self.start_rewrite(local));
                    let hidden_removed = self.hidden_prefix.min(to).saturating_sub(from);
                    self.draft.replace_range(from..to, "");
                    self.hidden_prefix -= hidden_removed;
                    self.cursor = from;
                    self.snap_cursor(if echo { self.hidden_prefix } else { 0 });
                    if let Some(width) = old { self.finish_rewrite(width, local); }
                }
                return;
            }
            Key::Older | Key::Newer => unreachable!(),
        };
        if echo && !self.view_owned {
            if dest < self.cursor { local.extend(std::iter::repeat_n(8, self.width(dest, self.cursor))); }
            else { local.extend_from_slice(&self.draft.as_bytes()[self.cursor..dest]); }
        }
        self.cursor = dest;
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
                                self.insert(s, echo && !self.staged_hidden, &mut local);
                            } else {
                                local.extend_from_slice(BAD_PASTE);
                                // Only the legacy echo shares the notice's cursor.
                                if !self.view_owned { self.hidden_prefix = self.draft.len(); self.cursor = self.draft.len(); }
                            }
                        }
                        self.staged_hidden = false;
                    }
                    continue;
                }
                if let Some(escape) = self.escape.take() {
                    match escape.step(b) {
                        EscapeResult::Pending(next) => { self.escape = Some(next); continue; }
                        EscapeResult::Paste => { self.frame = Some(PasteFrame::default()); continue; }
                        EscapeResult::Key(key) => {
                            self.edit(key, echo && !self.staged_hidden, &mut local);
                            self.staged_hidden = false;
                            continue;
                        }
                        EscapeResult::Invalid => self.reject(UNSUPPORTED, &mut local),
                    }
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
                        self.escape = Some(Escape::Start);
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
                        let end = self.draft.len();
                        let result = if self.hex {
                            // Enter commits the bytes but contributes no byte.
                            // Decoded controls never reach terminal scrollback.
                            let Some(bytes) = decode_hex(&self.draft) else {
                                self.clear();
                                emit(Output::Local(BAD_HEX))?;
                                continue;
                            };
                            emit(Output::Peer(&bytes))
                        } else {
                            self.draft.push('\n');
                            emit(Output::Peer(self.draft.as_bytes()))
                        };
                        // Only committed, previously visible text belongs in
                        // scrollback. Do not echo a failed or fully hidden line.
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
                    16 => self.edit(Key::Older, echo, &mut local),
                    14 => self.edit(Key::Newer, echo, &mut local),
                    1 => self.edit(Key::Home, echo, &mut local),
                    5 => self.edit(Key::End, echo, &mut local),
                    2 => self.edit(Key::Left, echo, &mut local),
                    6 => self.edit(Key::Right, echo, &mut local),
                    8 | 127 => self.edit(Key::Backspace, echo, &mut local),
                    0..=31 => self.reject(UNSUPPORTED, &mut local),
                    _ => {
                        if self.partial_len == 0 {
                            self.staged_hidden = !echo;
                        }
                        self.partial[self.partial_len] = b;
                        self.partial_len += 1;
                        let partial = self.partial;
                        match std::str::from_utf8(&partial[..self.partial_len]) {
                            Ok(s) => {
                                if s.chars().any(char::is_control) {
                                    self.reject(UNSUPPORTED, &mut local);
                                } else if s.len() > LIMIT - self.draft.len() {
                                    self.reject(TOO_LONG, &mut local);
                                } else {
                                    self.insert(s, echo && !self.staged_hidden, &mut local);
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
            b"ab\xffcd".as_slice(), b"ab\xc3", b"ab\xe2(\xa1", b"x\x1b[Zfoo",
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
        assert!(r.paste("key", false).unwrap().is_empty());
        for text in ["\n", "x\r", "\r\ny", "x\x1b[201~y", "x\0y", "a\u{0085}b", "\x7f"] {
            assert_eq!(r.paste(text, true).unwrap_err().kind(), io::ErrorKind::InvalidData);
            assert_eq!(&r.draft, "key");
        }
        assert_eq!(r.paste(&"a".repeat(LIMIT - 2), true).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        assert_eq!(r.paste("我", true).unwrap(), "我".as_bytes());
        assert_eq!(feed(&mut r, b"\r", false).1, ["key我\n".as_bytes()]);
        feed(&mut r, &[0xc3], true);
        assert_eq!(r.paste("later", true).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        feed(&mut r, &[0xa9], false);
        assert!(r.paste("", false).unwrap().is_empty());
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
        assert!(r.paste("!", true).unwrap().is_empty());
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

    #[test]
    fn cursor_keys_insert_and_delete_at_graphemes_for_every_byte_split() {
        let input = "A👩‍💻e\u{301}Z\x1bOD\x1b[D\x1b[3~\x08\x1b[200~色\x1b[201~\x1b[H(\x1bOF)\r".as_bytes();
        for cut in 0..=input.len() {
            let mut r = Readline::default();
            r.own_view();
            let (_, mut lines) = feed(&mut r, &input[..cut], true);
            lines.extend(feed(&mut r, &input[cut..], true).1);
            assert_eq!(lines, ["(A色Z)\n".as_bytes()], "split {cut}");
        }
        // An insertion can join into *following* text. Keep the cursor on a
        // whole cluster; deleting next/back never leaves a dangling sequence.
        let mut r = Readline::default();
        r.own_view();
        feed(&mut r, "👩💻X\x01\x06".as_bytes(), true);
        r.paste("\u{200d}", true).unwrap();
        assert_eq!((r.draft.as_str(), r.cursor), ("👩‍💻X", "👩‍💻".len()));
        assert_eq!(feed(&mut r, b"\x7f\r", true).1, [b"X\n"]);
        // Removing the separating letter makes a single flag at the splice.
        feed(&mut r, "🇦X🇧!\x01\x06\x1b[3~".as_bytes(), true);
        assert_eq!((r.draft.as_str(), r.cursor), ("🇦🇧!", "🇦🇧".len()));
    }

    #[test]
    fn snap_at_splice_matches_full_segmentation_without_crossing_the_edit_floor() {
        // Cutting at every scalar also exercises floors inside a previous
        // flag pair, conjunct or emoji cluster after visibility changes.
        for text in ["", "abc", "色e\u{301}x", "🇦🇧🇨🇩🇪🇫🇬!",
            "👩🏾\u{200d}💻\u{200d}👦x", "\u{600}\u{600}ab", "각中",
            "क्\u{200d}षिक्कक", "a\u{301}\u{301}b"] {
            let mut editor = Readline { draft: text.into(), ..Readline::default() };
            let offsets: Vec<_> = text.char_indices().map(|(i, _)| i)
                .chain(std::iter::once(text.len())).collect();
            for (i, &floor) in offsets.iter().enumerate() {
                for &splice in &offsets[i..] {
                    let expected = text[floor..].grapheme_indices(true)
                        .map(|(j, _)| floor + j).find(|&j| j >= splice).unwrap_or(text.len());
                    editor.cursor = splice;
                    editor.snap_cursor(floor);
                    assert_eq!(editor.cursor, expected, "{text:?} at {splice} above {floor}");
                }
            }
        }
    }

    #[test]
    fn history_restores_exact_draft_caret_and_hidden_prefix_never_enters_redraw() {
        let mut r = Readline::default();
        r.own_view();
        feed(&mut r, b"old\rabcd\x02\x02\x10\x01\x1b[3~\x0e", true);
        assert_eq!((r.visible_draft(), r.visible_cursor()), (Some("abcd"), 2));
        assert_eq!(feed(&mut r, b"!\r", true).1, [b"ab!cd\n"]);

        let mut r = Readline::default();
        feed(&mut r, b"HIDDEN\x02\x02", false);
        r.sync_echo(2);
        let (local, wire) = feed(&mut r, b"abcd\x01\x06\x1b[3~X\x10\r", true);
        assert!(!local.windows(3).any(|part| part == b"HID" || part == b"DEN"));
        assert_eq!(wire, [b"HIDDENaXcd\n"]);
        assert!(r.history.lines.is_empty());
    }

    #[test]
    fn legacy_redraw_paste_and_clear_do_not_touch_the_prompt() {
        let mut r = Readline::default();
        let mut screen = b"prompt> ".to_vec();
        let prompt = screen.len();
        let mut x = prompt;
        fn display(screen: &mut Vec<u8>, x: &mut usize, floor: usize, bytes: &[u8]) {
            for &b in bytes {
                match b {
                    8 => { assert!(*x > floor, "backspace touched prompt"); *x -= 1; }
                    b' '..=b'~' => {
                        if *x == screen.len() { screen.push(b); }
                        else { screen[*x] = b; }
                        *x += 1;
                    }
                    _ => panic!("unexpected terminal control {b}"),
                }
            }
        }
        for (key, paste) in [
            (b"ABCDE".as_slice(), ""), (b"\x1b[1~\x1b[C", ""), (b"", "xy"),
            (b"\x1b[3~\x7f", ""), (b"\x1b[4~!", ""), (b"\x02\x02\x15", ""),
        ] {
            let (local, lines) = feed(&mut r, key, true);
            assert!(lines.is_empty());
            display(&mut screen, &mut x, prompt, &local);
            let local = r.paste(paste, true).unwrap();
            display(&mut screen, &mut x, prompt, &local);
            assert_eq!(&screen[..prompt], b"prompt> ");
            assert_eq!(std::str::from_utf8(&screen[prompt..]).unwrap().trim_end(), r.draft);
            assert_eq!(x - prompt, r.cursor);
        }
    }

}
