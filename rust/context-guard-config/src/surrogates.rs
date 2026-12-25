/// Where a lone surrogate (`\ud800`..`\udfff`) is kept while parsed: the last 2048 code points of plane 16.
pub const SURROGATE_BASE: u32 = 0x10F800;

fn hex4(text: &[u8]) -> Option<u32> {
    let text = std::str::from_utf8(text).ok()?;
    if text.len() != 4 || !text.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(text, 16).ok()
}

/// The lone surrogate a pair of `\uXXXX` escapes stands for, when the pair encodes a place-holder.
fn held_surrogate(high: u32, low: u32) -> Option<u32> {
    if !(0xDBFE..=0xDBFF).contains(&high) || !(0xDC00..=0xDFFF).contains(&low) {
        return None;
    }
    let code = 0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00);
    let offset = code.checked_sub(SURROGATE_BASE)?;
    (offset < 0x800).then_some(0xD800 + offset)
}

fn escaped_pair(bytes: &[u8], at: usize) -> Option<u32> {
    let pair = bytes.get(at..at + 12)?;
    if &pair[0..2] != b"\\u" || &pair[6..8] != b"\\u" {
        return None;
    }
    held_surrogate(hex4(&pair[2..6])?, hex4(&pair[8..12])?)
}

/// Writes each place-holder back as the `\udXXX` escape Python writes for a lone surrogate.
pub fn restore_surrogates(text: &str) -> String {
    if !text.contains("\\udbf") {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    let mut copied = 0;
    while at < bytes.len() {
        if bytes[at] != b'\\' {
            at += 1;
            continue;
        }
        if let Some(code) = escaped_pair(bytes, at) {
            out.push_str(&text[copied..at]);
            out.push_str(&format!("\\u{code:04x}"));
            at += 12;
            copied = at;
            continue;
        }
        at += 2;
    }
    out.push_str(&text[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::restore_surrogates;

    #[test]
    fn writes_place_holders_back_as_lone_surrogates() {
        assert_eq!(restore_surrogates("\"\\udbfe\\udc00\""), "\"\\ud800\"");
        assert_eq!(restore_surrogates("\"\\\\udbfe\""), "\"\\\\udbfe\"");
        assert_eq!(restore_surrogates("plain"), "plain");
    }
}
