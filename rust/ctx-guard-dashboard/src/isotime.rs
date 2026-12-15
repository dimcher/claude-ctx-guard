use crate::bigint::BigInt;
use crate::jsonl::SURROGATE_BASE;
use crate::localtime::{
    days_in_month, local_to_seconds, ord_to_ymd, ymd_to_ord, Fields, LocalError,
};
use crate::Crash;

/// What `datetime.fromisoformat(text).timestamp()` gives: `Ok(None)` where Python raises
/// `ValueError`, `Err` where it raises anything else.
pub fn iso_seconds(text: &str) -> Result<Option<f64>, Crash> {
    let Some(parsed) = parse(text) else {
        return Ok(None);
    };
    match parsed.offset_micros {
        Some(offset) => Ok(Some(aware_seconds(&parsed, offset))),
        None => naive_seconds(&parsed),
    }
}

struct Parsed {
    fields: Fields,
    micros: i64,
    offset_micros: Option<i64>,
}

fn is_held_surrogate(c: char) -> bool {
    (c as u32) >= SURROGATE_BASE
}

/// `_sanitize_isoformat_str` then the UTF-8 encoding: a surrogate is allowed only as the
/// separator at index 7, 8 or 10, where it becomes `T`.
fn sanitized_bytes(text: &str) -> Option<Vec<u8>> {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() < 7 {
        return None;
    }
    let mut chars = chars;
    for pos in [7usize, 8, 10] {
        if pos > chars.len() {
            break;
        }
        if chars.get(pos).is_some_and(|c| is_held_surrogate(*c)) {
            chars[pos] = 'T';
            break;
        }
    }
    if chars.iter().any(|c| is_held_surrogate(*c)) {
        return None;
    }
    Some(chars.iter().collect::<String>().into_bytes())
}

/// A NUL-terminated view, as the C parser reads one byte past the end.
struct Text {
    bytes: Vec<u8>,
}

impl Text {
    fn at(&self, pos: usize) -> u8 {
        self.bytes.get(pos).copied().unwrap_or(0)
    }

    fn digits(&self, pos: usize, count: usize) -> Option<(i64, usize)> {
        let mut value = 0i64;
        for offset in 0..count {
            let digit = self.at(pos + offset).wrapping_sub(b'0');
            if digit > 9 {
                return None;
            }
            value = value * 10 + digit as i64;
        }
        Some((value, pos + count))
    }
}

fn parse(text: &str) -> Option<Parsed> {
    let text = Text {
        bytes: sanitized_bytes(text)?,
    };
    let len = text.bytes.len();
    let separator = find_separator(&text, len)?;
    let (year, month, day) = parse_date(&text, separator)?;
    let mut time = TimeParts::default();
    if len > separator {
        time = parse_time(&text, separator + 1, len)?;
    }
    build(year, month, day, time)
}

fn build(year: i64, month: i64, day: i64, time: TimeParts) -> Option<Parsed> {
    let date_ok = (1..=9999).contains(&year)
        && (1..=12).contains(&month)
        && day >= 1
        && day <= days_in_month(year, month);
    let time_ok = (0..24).contains(&time.hour)
        && (0..60).contains(&time.minute)
        && (0..60).contains(&time.second);
    if !date_ok || !time_ok {
        return None;
    }
    let offset_micros = match time.offset {
        Some((seconds, micros)) => Some(timezone_offset(seconds, micros)?),
        None => None,
    };
    Some(Parsed {
        fields: Fields {
            year,
            month,
            day,
            hour: time.hour,
            minute: time.minute,
            second: time.second,
        },
        micros: time.micros,
        offset_micros,
    })
}

fn timezone_offset(seconds: i64, micros: i64) -> Option<i64> {
    let total = seconds * 1_000_000 + micros;
    (total.abs() < 86_400 * 1_000_000).then_some(total)
}

fn is_digit(byte: u8) -> bool {
    byte.is_ascii_digit()
}

/// `_find_isoformat_datetime_separator`.
fn find_separator(text: &Text, len: usize) -> Option<usize> {
    if len == 7 {
        return Some(7);
    }
    if text.at(4) == b'-' {
        if text.at(5) != b'W' {
            return Some(10);
        }
        if len < 8 {
            return None;
        }
        if len > 8 && text.at(8) == b'-' {
            if len == 9 {
                return None;
            }
            if len > 10 && is_digit(text.at(10)) {
                return Some(8);
            }
            return Some(10);
        }
        return Some(8);
    }
    if text.at(4) != b'W' {
        return Some(8);
    }
    let mut idx = 7;
    while idx < len && is_digit(text.at(idx)) {
        idx += 1;
    }
    if idx < 9 {
        return Some(idx);
    }
    Some(if idx % 2 == 0 { 7 } else { 8 })
}

/// `parse_isoformat_date`.
fn parse_date(text: &Text, len: usize) -> Option<(i64, i64, i64)> {
    let (year, mut p) = text.digits(0, 4)?;
    let uses_separator = text.at(p) == b'-';
    if uses_separator {
        p += 1;
    }
    if text.at(p) == b'W' {
        return parse_week_date(text, len, year, p + 1, uses_separator);
    }
    let (month, mut p) = text.digits(p, 2)?;
    if uses_separator {
        if text.at(p) != b'-' {
            return None;
        }
        p += 1;
    }
    let (day, _) = text.digits(p, 2)?;
    Some((year, month, day))
}

fn parse_week_date(
    text: &Text,
    len: usize,
    year: i64,
    p: usize,
    uses_separator: bool,
) -> Option<(i64, i64, i64)> {
    let (week, mut p) = text.digits(p, 2)?;
    let mut weekday = 1;
    if p < len {
        if uses_separator {
            if text.at(p) != b'-' {
                return None;
            }
            p += 1;
        }
        weekday = text.digits(p, 1)?.0;
    }
    iso_to_ymd(year, week, weekday)
}

fn iso_week1_monday(year: i64) -> i64 {
    let first_day = ymd_to_ord(year, 1, 1);
    let first_weekday = (first_day + 6) % 7;
    let monday = first_day - first_weekday;
    if first_weekday > 3 {
        monday + 7
    } else {
        monday
    }
}

fn iso_to_ymd(year: i64, week: i64, day: i64) -> Option<(i64, i64, i64)> {
    if !(1..=9999).contains(&year) {
        return None;
    }
    if week <= 0 || week >= 53 {
        let first_weekday = (ymd_to_ord(year, 1, 1) + 6) % 7;
        let has_53 = first_weekday == 3 || (first_weekday == 2 && crate::localtime::is_leap(year));
        if !(week == 53 && has_53) {
            return None;
        }
    }
    if day <= 0 || day >= 8 {
        return None;
    }
    let ordinal = iso_week1_monday(year) + (week - 1) * 7 + day - 1;
    Some(ord_to_ymd(ordinal))
}

#[derive(Default)]
struct TimeParts {
    hour: i64,
    minute: i64,
    second: i64,
    micros: i64,
    offset: Option<(i64, i64)>,
}

struct Clock {
    hour: i64,
    minute: i64,
    second: i64,
    micros: i64,
    trailing: bool,
}

/// `parse_isoformat_time` over `text[start..end]`.
fn parse_time(text: &Text, start: usize, end: usize) -> Option<TimeParts> {
    let mut tz = start;
    loop {
        if matches!(text.at(tz), b'Z' | b'+' | b'-') {
            break;
        }
        tz += 1;
        if tz >= end {
            break;
        }
    }
    let clock = parse_clock(text, start, tz)?;
    let mut parts = TimeParts {
        hour: clock.hour,
        minute: clock.minute,
        second: clock.second,
        micros: clock.micros,
        offset: None,
    };
    if tz == end {
        return (!clock.trailing).then_some(parts);
    }
    parts.offset = Some(parse_offset(text, tz, end)?);
    Some(parts)
}

fn parse_offset(text: &Text, tz: usize, end: usize) -> Option<(i64, i64)> {
    if text.at(tz) == b'Z' {
        return (text.at(tz + 1) == 0).then_some((0, 0));
    }
    let sign = if text.at(tz) == b'-' { -1 } else { 1 };
    let clock = parse_clock(text, tz + 1, end)?;
    if clock.trailing {
        return None;
    }
    let seconds = clock.hour * 3600 + clock.minute * 60 + clock.second;
    Some((sign * seconds, sign * clock.micros))
}

/// `parse_hh_mm_ss_ff`: `trailing` is its return value 1, text left after the time.
fn parse_clock(text: &Text, start: usize, end: usize) -> Option<Clock> {
    let mut values = [0i64; 3];
    let mut p = start;
    let mut has_separator = true;
    for (i, slot) in values.iter_mut().enumerate() {
        let (value, next) = text.digits(p, 2)?;
        *slot = value;
        let c = text.at(next);
        p = next + 1;
        if i == 0 {
            has_separator = c == b':';
        }
        if p >= end {
            return Some(clock(values, 0, c != 0));
        }
        if has_separator && c == b':' {
            if i == 2 {
                return None;
            }
            continue;
        }
        if c == b'.' || c == b',' {
            if i < 2 {
                return None;
            }
            break;
        }
        if !has_separator {
            p -= 1;
        } else {
            return None;
        }
    }
    let to_parse = (end - p).min(6);
    let (mut micros, mut p) = text.digits(p, to_parse)?;
    if to_parse == 0 {
        return None;
    }
    micros *= 10i64.pow(6 - to_parse as u32);
    while is_digit(text.at(p)) {
        p += 1;
    }
    Some(clock(values, micros, text.at(p) != 0))
}

fn clock(values: [i64; 3], micros: i64, trailing: bool) -> Clock {
    Clock {
        hour: values[0],
        minute: values[1],
        second: values[2],
        micros,
        trailing,
    }
}

fn aware_seconds(parsed: &Parsed, offset_micros: i64) -> f64 {
    let f = &parsed.fields;
    let days = ymd_to_ord(f.year, f.month, f.day) - 719_163;
    let seconds = days * 86_400 + f.hour * 3600 + f.minute * 60 + f.second;
    let total = seconds as i128 * 1_000_000 + parsed.micros as i128 - offset_micros as i128;
    BigInt::from_i64(total as i64)
        .div_to_f64(1_000_000)
        .unwrap_or(f64::NAN)
}

fn naive_seconds(parsed: &Parsed) -> Result<Option<f64>, Crash> {
    match local_to_seconds(&parsed.fields) {
        Ok(seconds) => Ok(Some(
            (seconds - 719_163 * 86_400) as f64 + parsed.micros as f64 / 1e6,
        )),
        Err(LocalError::Value) => Ok(None),
        Err(LocalError::Os) => Err(Crash),
    }
}

#[cfg(test)]
mod tests {
    use super::iso_seconds;

    fn seconds(text: &str) -> Option<f64> {
        iso_seconds(text).ok().flatten()
    }

    #[test]
    fn reads_the_forms_python_accepts() {
        assert_eq!(seconds("2026-12-15T10:00:00+00:00"), Some(1_797_328_800.0));
        assert_eq!(seconds("20261215T100000+00:00"), Some(1_797_328_800.0));
        assert_eq!(
            seconds("2026-12-15T10:00:00.5+00:00"),
            Some(1_797_328_800.5)
        );
        assert_eq!(seconds("2026-12-15T11:00:00+01:00"), Some(1_797_328_800.0));
        assert_eq!(seconds("2026-W51-2T10:00:00+00:00"), Some(1_797_328_800.0));
    }

    #[test]
    fn rejects_what_python_rejects() {
        assert_eq!(seconds("2026-12-15T24:00:00+00:00"), None);
        assert_eq!(seconds("2026-13-15T10:00:00+00:00"), None);
        assert_eq!(seconds("2026-12-15T10:00:00+24:00"), None);
        assert_eq!(seconds("short"), None);
        assert_eq!(seconds("2026-12-15T10:00:00+00:00x"), None);
    }
}
