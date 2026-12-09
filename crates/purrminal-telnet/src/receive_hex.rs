//! Byte view of one decoded application chunk, after the receive newline rule.
//! Match Tabby's 16 single-byte columns, printable ASCII, and chunk-local offsets.
//! Leave colors to the terminal theme; never pass through control bytes.
use std::fmt::Write;

pub(super) fn render(data: &[u8]) -> Vec<u8> {
    if data.is_empty() {
        return Vec::new();
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    // hexer chooses an even digit width from the chunk's length, not the last offset.
    let digits = (usize::BITS - data.len().leading_zeros()).div_ceil(8) as usize * 2;
    // Input is bounded by the read buffer and possible 2x newline expansion.
    let mut out = String::with_capacity(data.len().div_ceil(16) * 112);
    for (row, chunk) in data.chunks(16).enumerate() {
        out.push_str("\r\n");
        for _ in digits..4 { out.push(' '); }
        write!(out, "{:0digits$x}: ", row * 16).expect("formatting into String");
        for i in 0..16 {
            if i != 0 { out.push(' '); }
            if let Some(&b) = chunk.get(i) {
                out.push(char::from(HEX[(b >> 4) as usize]));
                out.push(char::from(HEX[(b & 15) as usize]));
            } else {
                out.push_str("  ");
            }
        }
        out.push_str(" ｜ ");
        for &b in chunk {
            out.push(if (b' '..=b'~').contains(&b) { char::from(b) } else { '.' });
        }
        for _ in chunk.len()..16 { out.push('╳'); }
    }
    out.push_str("\r\n\n");
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_column_layout_and_visible_partial_rows() {
        assert!(render(&[]).is_empty());
        let mut raw = *b"0123456789abcdef!";
        raw[0] = 0x1b;
        assert_eq!(String::from_utf8(render(&raw)).unwrap(), format!(
            "\r\n  00: 1b 31 32 33 34 35 36 37 38 39 61 62 63 64 65 66 ｜ .123456789abcdef\r\n  10: {:47} ｜ !{}\r\n\n",
            "21", "╳".repeat(15)
        ));
        let wide = String::from_utf8(render(&[0xff; 256])).unwrap();
        assert!(wide.starts_with("\r\n0000: ff "));
        assert!(wide.contains("\r\n00f0: ff "));
        assert!(wide.ends_with(" ｜ ................\r\n\n"));
    }
}
