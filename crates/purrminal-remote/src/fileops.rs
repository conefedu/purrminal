//! Models behind the SFTP panel's file operations: name validation for
//! rename / new folder, the permission-bit editor and remote previews.

/// Why a file name can't be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    Empty,
    Slash,
    Dots,
    Exists,
    Unchanged,
}

impl NameError {
    pub fn message(self) -> &'static str {
        match self {
            NameError::Empty => "Name can't be empty",
            NameError::Slash => "Name can't contain /",
            NameError::Dots => "Name can't be . or ..",
            NameError::Exists => "Something with that name already exists here",
            NameError::Unchanged => "Same name as before",
        }
    }
}

/// Validates a new name inside a directory listing (`siblings`).
pub fn validate_name(name: &str, siblings: &[&str], current: Option<&str>) -> Result<String, NameError> {
    validate_name_in(name, siblings.iter().copied(), current).map(str::to_owned)
}

/// Checks a proposed name without taking ownership of the directory listing.
/// Local errors don't need a scan; a collision stops at the first exact match.
pub fn validate_name_in<'n, 's>(
    name: &'n str,
    siblings: impl IntoIterator<Item = &'s str>,
    current: Option<&str>,
) -> Result<&'n str, NameError> {
    let n = name.trim();
    if n.is_empty() {
        return Err(NameError::Empty);
    }
    if n.contains('/') || n.contains('\0') {
        return Err(NameError::Slash);
    }
    if n == "." || n == ".." {
        return Err(NameError::Dots);
    }
    if current == Some(n) {
        return Err(NameError::Unchanged);
    }
    if siblings.into_iter().any(|s| s == n) {
        return Err(NameError::Exists);
    }
    Ok(n)
}

/// `rwx` grid for owner / group / other, plus the special bits kept as-is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeBits(pub u32);

pub const WHO: [&str; 3] = ["Owner", "Group", "Other"];
pub const WHAT: [&str; 3] = ["Read", "Write", "Execute"];

impl ModeBits {
    fn bit(who: usize, what: usize) -> u32 {
        1 << ((2 - who) * 3 + (2 - what))
    }
    pub fn get(self, who: usize, what: usize) -> bool {
        self.0 & Self::bit(who, what) != 0
    }
    pub fn toggle(&mut self, who: usize, what: usize) {
        self.0 ^= Self::bit(who, what);
    }
    /// `755`, or `4755` when setuid/setgid/sticky bits are set.
    pub fn octal(self) -> String {
        let m = self.0 & 0o7777;
        if m > 0o777 { format!("{m:04o}") } else { format!("{m:03o}") }
    }
    pub fn parse_octal(s: &str) -> Option<ModeBits> {
        let s = s.trim();
        if s.is_empty() || s.len() > 4 {
            return None;
        }
        u32::from_str_radix(s, 8).ok().filter(|m| *m <= 0o7777).map(ModeBits)
    }
    /// `rwxr-xr-x`.
    pub fn symbolic(self) -> String {
        (0..3)
            .flat_map(|who| (0..3).map(move |what| (who, what)))
            .map(|(who, what)| if self.get(who, what) { ['r', 'w', 'x'][what] } else { '-' })
            .collect()
    }
}

/// What a preview shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Preview {
    Text { lines: Vec<String>, truncated: bool },
    Binary { rows: Vec<String>, size_read: usize },
    Empty,
}

pub const PREVIEW_BYTES: usize = 64 * 1024;
pub const PREVIEW_LINES: usize = 400;

/// Text if it decodes as UTF-8 (allowing a cut multibyte tail) with few
/// control bytes; otherwise a hex dump of the first 512 bytes.
pub fn classify(bytes: &[u8], file_size: u64) -> Preview {
    if bytes.is_empty() {
        return Preview::Empty;
    }
    let text = match std::str::from_utf8(bytes) {
        Ok(s) => Some(s),
        Err(e) if e.error_len().is_none() => std::str::from_utf8(&bytes[..e.valid_up_to()]).ok(),
        Err(_) => None,
    };
    let controls = bytes.iter().filter(|b| **b == 0 || (**b < 0x09) || (0x0e..0x20).contains(*b) && **b != 0x1b).count();
    if let Some(s) = text.filter(|_| controls * 100 <= bytes.len()) {
        let mut lines: Vec<String> = s.lines().take(PREVIEW_LINES).map(|l| l.replace('\t', "    ")).collect();
        let more_lines = s.lines().count() > PREVIEW_LINES;
        if lines.is_empty() {
            lines.push(String::new());
        }
        return Preview::Text { lines, truncated: more_lines || (bytes.len() as u64) < file_size };
    }
    let take = bytes.len().min(512);
    let rows = bytes[..take]
        .chunks(16)
        .enumerate()
        .map(|(i, c)| {
            let hex: Vec<String> = c.iter().map(|b| format!("{b:02x}")).collect();
            let ascii: String = c.iter().map(|b| if b.is_ascii_graphic() || *b == b' ' { *b as char } else { '·' }).collect();
            format!("{:08x}  {:<47}  {}", i * 16, hex.join(" "), ascii)
        })
        .collect();
    Preview::Binary { rows, size_read: take }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let sib = ["a.txt", "logs"];
        assert_eq!(validate_name(" new ", &sib, None), Ok("new".into()));
        assert_eq!(validate_name("", &sib, None), Err(NameError::Empty));
        assert_eq!(validate_name("a/b", &sib, None), Err(NameError::Slash));
        assert_eq!(validate_name("..", &sib, None), Err(NameError::Dots));
        assert_eq!(validate_name("logs", &sib, None), Err(NameError::Exists));
        assert_eq!(validate_name("a.txt", &sib, Some("a.txt")), Err(NameError::Unchanged));
    }

    #[test]
    fn mode_bits() {
        let mut m = ModeBits(0o644);
        assert_eq!(m.symbolic(), "rw-r--r--");
        m.toggle(0, 2);
        m.toggle(1, 2);
        m.toggle(2, 2);
        assert_eq!(m.octal(), "755");
        assert!(m.get(2, 0) && !m.get(2, 1));
        assert_eq!(ModeBits(0o4755).octal(), "4755");
        assert_eq!(ModeBits::parse_octal("750"), Some(ModeBits(0o750)));
        assert_eq!(ModeBits::parse_octal("9"), None);
        assert_eq!(ModeBits::parse_octal("17777"), None);
    }

    #[test]
    fn previews() {
        assert_eq!(classify(b"", 0), Preview::Empty);
        let Preview::Text { lines, truncated } = classify(b"a\tb\nsecond\n", 11) else { panic!() };
        assert_eq!(lines, ["a    b", "second"]);
        assert!(!truncated);
        // A multibyte char cut at the read limit is still text; size says truncated.
        let s = "日本語".as_bytes();
        let Preview::Text { truncated, .. } = classify(&s[..7], 100) else { panic!() };
        assert!(truncated);
        let Preview::Binary { rows, size_read } = classify(&[0u8, 1, 2, 0xff, b'A'], 5) else { panic!() };
        assert_eq!(size_read, 5);
        assert!(rows[0].starts_with("00000000  00 01 02 ff 41"));
        assert!(rows[0].ends_with("····A"));
    }
}
