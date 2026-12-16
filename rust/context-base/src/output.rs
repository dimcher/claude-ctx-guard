use crate::key::Key;
use crate::num::{group_digits, int_text};
use crate::report::{Report, Spread};
use crate::transcript::SURROGATE_BASE;
use crate::Crash;
use ctx_guard_common::bigint::BigInt;
use ctx_guard_common::pyjson::{indented_chunks, Value};

const TOP_ITEMS: usize = 10;
const JSON_DEPTH: usize = 100;

/// Text lines printed so far; a line Python could not print stops the report there.
#[derive(Default)]
pub struct Printed {
    pub text: String,
}

fn holds_surrogate(text: &str) -> bool {
    text.chars()
        .any(|c| (SURROGATE_BASE..SURROGATE_BASE + 0x800).contains(&(c as u32)))
}

impl Printed {
    /// `print(line)`: a lone surrogate raises `UnicodeEncodeError` on a UTF-8 stdout.
    fn line(&mut self, line: Result<String, Crash>) -> Result<(), Crash> {
        let line = line?;
        if holds_surrogate(&line) {
            return Err(Crash("surrogates not allowed"));
        }
        self.text.push_str(&line);
        self.text.push('\n');
        Ok(())
    }
}

fn grouped_int(n: &BigInt) -> Result<String, Crash> {
    Ok(group_digits(&int_text(n)?))
}

fn format_spread(value: &Option<Spread>) -> Result<String, Crash> {
    let Some(spread) = value else {
        return Ok("no data".to_string());
    };
    Ok(format!(
        "{} calls, min {}, median {}, max {}",
        spread.count,
        spread.min.grouped()?,
        grouped_int(&spread.median)?,
        spread.max.grouped()?
    ))
}

fn row(name: &Key, amount: &BigInt, unit: &str) -> Result<String, Crash> {
    Ok(format!(
        "  {} {:>8} {unit}",
        name.padded(32)?,
        grouped_int(amount)?
    ))
}

fn print_rows(out: &mut Printed, rows: &[(Key, BigInt)], unit: &str) -> Result<(), Crash> {
    for (name, amount) in rows {
        out.line(row(name, amount, unit))?;
    }
    Ok(())
}

fn print_triggers(out: &mut Printed, report: &Report) -> Result<(), Crash> {
    for (trigger, value) in &report.after_compact_by_trigger {
        out.line(trigger_line(trigger, value))?;
    }
    Ok(())
}

fn trigger_line(trigger: &Key, value: &Option<Spread>) -> Result<String, Crash> {
    Ok(format!(
        "  {} {}",
        trigger.padded(8)?,
        format_spread(value)?
    ))
}

fn server_rows(report: &Report) -> Vec<(Key, BigInt)> {
    report
        .deferred_tools
        .per_server
        .iter()
        .map(|(server, count)| (server.clone(), BigInt::from_u128(u128::from(*count))))
        .collect()
}

fn deferred_line(report: &Report) -> String {
    let deferred = &report.deferred_tools;
    format!(
        "\nDeferred tools in the newest session: {}; {} servers are listed but not connected ({} login tools)",
        deferred.total, deferred.unconnected_servers, deferred.unconnected_tools
    )
}

fn heading(report: &Report) -> Result<String, Crash> {
    Ok(format!(
        "=== Context base (last {} days, {} sessions) ===",
        int_text(&report.days)?,
        report.sessions
    ))
}

/// The text report, line by line as `print_report` writes it.
pub fn print_report(out: &mut Printed, report: &Report) -> Result<(), Crash> {
    out.line(heading(report))?;
    out.line(Ok(format!(
        "Session start tokens: {}",
        format_spread(&report.session_start)?
    )))?;
    out.line(Ok(format!(
        "After compact tokens: {}",
        format_spread(&report.after_compact)?
    )))?;
    print_triggers(out, report)?;
    out.line(Ok(
        "\nAttached again after each compact (estimated tokens, average):".into(),
    ))?;
    let shown = report.reattached_per_compact.len().min(TOP_ITEMS);
    print_rows(out, &report.reattached_per_compact[..shown], "tok")?;
    out.line(Ok(
        "\nInvoked skills attached again (estimated tokens, all compacts):".into(),
    ))?;
    print_rows(out, &report.reattached_skills_total, "tok")?;
    out.line(Ok(deferred_line(report)))?;
    print_rows(out, &server_rows(report), "tools")
}

fn int_value(n: &BigInt) -> Result<Value, Crash> {
    Ok(Value::Int(int_text(n)?))
}

fn count_value(n: u64) -> Value {
    Value::Int(n.to_string())
}

fn spread_value(value: &Option<Spread>) -> Result<Value, Crash> {
    let Some(spread) = value else {
        return Ok(Value::Null);
    };
    Ok(Value::Dict(vec![
        ("count".into(), count_value(spread.count as u64)),
        ("min".into(), spread.min.to_value()?),
        ("median".into(), int_value(&spread.median)?),
        ("max".into(), spread.max.to_value()?),
    ]))
}

fn pairs_value(rows: &[(Key, BigInt)]) -> Result<Value, Crash> {
    rows.iter()
        .map(|(key, amount)| Ok(Value::List(vec![key.to_value()?, int_value(amount)?])))
        .collect::<Result<Vec<Value>, Crash>>()
        .map(Value::List)
}

fn triggers_value(report: &Report) -> Result<Value, Crash> {
    report
        .after_compact_by_trigger
        .iter()
        .map(|(trigger, value)| Ok((trigger.json_key()?, spread_value(value)?)))
        .collect::<Result<Vec<(String, Value)>, Crash>>()
        .map(Value::Dict)
}

fn deferred_value(report: &Report) -> Result<Value, Crash> {
    let deferred = &report.deferred_tools;
    Ok(Value::Dict(vec![
        ("total".into(), count_value(deferred.total as u64)),
        (
            "unconnected_servers".into(),
            count_value(deferred.unconnected_servers as u64),
        ),
        (
            "unconnected_tools".into(),
            count_value(deferred.unconnected_tools),
        ),
        ("per_server".into(), pairs_value(&server_rows(report))?),
    ]))
}

fn report_value(report: &Report) -> Result<Value, Crash> {
    Ok(Value::Dict(vec![
        ("days".into(), int_value(&report.days)?),
        ("sessions".into(), count_value(report.sessions as u64)),
        ("session_start".into(), spread_value(&report.session_start)?),
        ("after_compact".into(), spread_value(&report.after_compact)?),
        ("after_compact_by_trigger".into(), triggers_value(report)?),
        (
            "reattached_per_compact".into(),
            pairs_value(&report.reattached_per_compact)?,
        ),
        (
            "reattached_skills_total".into(),
            pairs_value(&report.reattached_skills_total)?,
        ),
        ("deferred_tools".into(), deferred_value(report)?),
    ]))
}

/// `json.dumps(report, indent=2)` and the newline `print` adds.
pub fn json_report(report: &Report) -> Result<String, Crash> {
    let chunks = indented_chunks(&report_value(report)?, "  ", true, JSON_DEPTH);
    Ok(format!("{}\n", restore_surrogates(&chunks.pieces.concat())))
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
fn restore_surrogates(text: &str) -> String {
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
    fn a_place_holder_escape_turns_back_into_its_surrogate() {
        assert_eq!(restore_surrogates("\"\\udbfe\\udc00\""), "\"\\ud800\"");
        assert_eq!(
            restore_surrogates("\"\\ud83d\\ude00\""),
            "\"\\ud83d\\ude00\""
        );
        assert_eq!(restore_surrogates("\"\\\\udbfe\""), "\"\\\\udbfe\"");
    }
}
