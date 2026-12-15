use ctx_guard_common::pyjson::Value;

const WINDOW: u32 = 0x800;
const FIRST_BASE: u32 = 0xF0000;
const WINDOWS: u32 = 64;

/// Python keeps a lone `\ud800` escape as a real code point; Rust text cannot hold one. Each lone
/// surrogate is read as `base + (code - 0xD800)`, a private-use character in a 2048-wide window
/// that no other text in play uses, so equality and every string test behave as in Python.
#[derive(Clone, Copy, Default)]
pub struct Surrogates {
    pub base: Option<u32>,
}

impl Surrogates {
    pub fn code_of(&self, c: char) -> Option<u32> {
        let base = self.base?;
        let code = c as u32;
        (base..base + WINDOW)
            .contains(&code)
            .then(|| 0xD800 + code - base)
    }

    pub fn is_surrogate(&self, c: char) -> bool {
        self.code_of(c).is_some()
    }

    /// Text as Python's stderr prints it: `errors="backslashreplace"` for a lone surrogate.
    pub fn display(&self, text: &str) -> String {
        text.chars()
            .map(|c| match self.code_of(c) {
                Some(code) => format!("\\u{code:04x}"),
                None => c.to_string(),
            })
            .collect()
    }
}

/// The first window that neither the parsed settings nor `extra` texts touch.
pub fn free_window(value: &Value, extra: &[&str]) -> Option<u32> {
    let mut used = [false; WINDOWS as usize];
    for text in extra {
        mark_windows(&mut used, text);
    }
    each_text(value, |text| mark_windows(&mut used, text));
    (0..WINDOWS)
        .find(|index| !used[*index as usize])
        .map(|index| FIRST_BASE + index * WINDOW)
}

fn mark_windows(used: &mut [bool], text: &str) {
    for c in text.chars() {
        let code = c as u32;
        if code >= FIRST_BASE {
            used[((code - FIRST_BASE) / WINDOW) as usize] = true;
        }
    }
}

fn each_text(value: &Value, mut visit: impl FnMut(&str)) {
    let mut stack = vec![value];
    while let Some(node) = stack.pop() {
        match node {
            Value::Str(text) => visit(text),
            Value::List(items) => stack.extend(items.iter()),
            Value::Dict(pairs) => {
                for (key, item) in pairs {
                    visit(key);
                    stack.push(item);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{free_window, Surrogates};
    use ctx_guard_common::pyjson::Value;

    #[test]
    fn a_window_in_use_is_skipped() {
        let taken = char::from_u32(0xF0001).unwrap().to_string();
        let value = Value::List(vec![Value::Str(taken)]);
        assert_eq!(free_window(&value, &[]), Some(0xF0800));
    }

    #[test]
    fn display_writes_a_surrogate_as_a_backslash_escape() {
        let surrogates = Surrogates {
            base: Some(0xF0000),
        };
        let text = format!("a{}", char::from_u32(0xF0005).unwrap());
        assert_eq!(surrogates.display(&text), "a\\ud805");
    }
}
