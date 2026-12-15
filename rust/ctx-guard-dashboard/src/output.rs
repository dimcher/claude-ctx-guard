use crate::jsonl::SURROGATE_BASE;
use crate::Crash;
use ctx_guard_common::pyjson::{dumps, indented_chunks, Value, C_RECURSION_LIMIT};

/// How many containers deep `json.dumps` can go from a request handler before it raises.
pub const OUTPUT_DEPTH: usize = C_RECURSION_LIMIT - 4;
/// How many containers deep `json.dump` into config.json can go before it raises.
pub const CONFIG_DUMP_DEPTH: usize = 985;

/// `json.dumps(value, indent=2)`.
pub fn indented(value: &Value) -> Result<String, Crash> {
    let chunks = indented_chunks(value, "  ", true, OUTPUT_DEPTH);
    if chunks.too_deep {
        return Err(Crash);
    }
    Ok(restore_surrogates(&chunks.pieces.concat()))
}

/// `json.dumps(value)` with the default separators.
pub fn compact(value: &Value) -> Result<String, Crash> {
    if depth(value) > OUTPUT_DEPTH {
        return Err(Crash);
    }
    Ok(restore_surrogates(&dumps(value, true)))
}

fn depth(value: &Value) -> usize {
    let mut deepest = 0;
    let mut stack = vec![(value, 1usize)];
    while let Some((value, level)) = stack.pop() {
        let children: Box<dyn Iterator<Item = &Value>> = match value {
            Value::List(items) => Box::new(items.iter()),
            Value::Dict(pairs) => Box::new(pairs.iter().map(|(_, v)| v)),
            _ => continue,
        };
        deepest = deepest.max(level);
        stack.extend(children.map(|child| (child, level + 1)));
    }
    deepest
}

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
    use super::{compact, restore_surrogates};
    use crate::jsonl::SURROGATE_BASE;
    use ctx_guard_common::pyjson::Value;

    #[test]
    fn writes_a_place_holder_back_as_its_surrogate() {
        let held = char::from_u32(SURROGATE_BASE + 0x5).unwrap();
        let text = compact(&Value::Str(format!("a{held}"))).ok().unwrap();
        assert_eq!(text, "\"a\\ud805\"");
        assert_eq!(restore_surrogates("\\\\udbfe\\udc00"), "\\\\udbfe\\udc00");
    }

    #[test]
    fn refuses_output_nested_too_deep() {
        let checked = std::thread::Builder::new()
            .stack_size(256 * 1024 * 1024)
            .spawn(|| {
                let mut value = Value::List(vec![]);
                for _ in 0..super::OUTPUT_DEPTH - 1 {
                    value = Value::List(vec![value]);
                }
                let fits = compact(&value).is_ok();
                let deeper = compact(&Value::List(vec![value])).is_err();
                fits && deeper
            })
            .unwrap()
            .join()
            .unwrap();
        assert!(checked);
    }
}
