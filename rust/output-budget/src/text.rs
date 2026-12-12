//! Cutting a result down to a head and a tail, counted in bytes but never splitting a character.

fn longest_valid_prefix(bytes: &[u8]) -> &str {
    match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => std::str::from_utf8(&bytes[..error.valid_up_to()]).unwrap_or(""),
    }
}

fn after_leading_continuation_bytes(bytes: &[u8]) -> &[u8] {
    let start = bytes.iter().take_while(|b| (**b & 0xC0) == 0x80).count();
    &bytes[start..]
}

/// First `head_bytes` of text, cut at a line break in its second half when there is one.
pub fn head_of(text: &str, head_bytes: u64) -> String {
    let limit = (head_bytes as usize).min(text.len());
    let head: Vec<char> = longest_valid_prefix(&text.as_bytes()[..limit])
        .chars()
        .collect();
    let from = head.len() / 2;
    match head
        .iter()
        .rposition(|c| *c == '\n')
        .filter(|at| *at >= from)
    {
        Some(newline) => head[..=newline].iter().collect(),
        None => head.iter().collect(),
    }
}

/// Last `tail_bytes` of text, starting after a line break in its first half when there is one.
pub fn tail_of(text: &str, tail_bytes: u64) -> String {
    let bytes = text.as_bytes();
    let start = bytes.len().saturating_sub(tail_bytes as usize);
    let tail: Vec<char> = longest_valid_prefix(after_leading_continuation_bytes(&bytes[start..]))
        .chars()
        .collect();
    let until = tail.len() / 2;
    match tail[..until].iter().position(|c| *c == '\n') {
        Some(newline) => tail[newline + 1..].iter().collect(),
        None => tail.iter().collect(),
    }
}

pub fn cut_note(size: u64, head: &str, tail: &str, path: &str, is_json: bool) -> String {
    let shown = (head.len() + tail.len()) as i64;
    let cut = size as i64 - shown;
    let broken = if is_json {
        " The result is JSON, so the parts shown are not valid JSON on their own."
    } else {
        ""
    };
    format!(
        "\n\n[output-budget: result was {} bytes; {} bytes cut here, showing the first {} and the last {}.{} Full result: {}. Read only the part you need, or hand it to a subagent.]\n\n",
        size,
        cut,
        head.len(),
        tail.len(),
        broken,
        path
    )
}

pub fn safe_name(tool_name: &str) -> String {
    let kept: Vec<char> = tool_name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let last: String = kept[kept.len().saturating_sub(60)..].iter().collect();
    if last.is_empty() {
        "tool".to_string()
    } else {
        last
    }
}
