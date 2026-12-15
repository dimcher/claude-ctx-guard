use crate::num::Num;
use crate::Crash;

/// Seconds from 0001-01-01 to 1970-01-01, as CPython's `datetime` counts them.
const EPOCH: i64 = 719_163 * 86_400;
const MAX_FOLD_SECONDS: i64 = 86_400;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fields {
    pub year: i64,
    pub month: i64,
    pub day: i64,
    pub hour: i64,
    pub minute: i64,
    pub second: i64,
}

/// Why CPython's local-time helpers fail: a `ValueError` or an `OSError`/`OverflowError`.
#[derive(Debug, PartialEq)]
pub enum LocalError {
    Value,
    Os,
}

#[cfg(unix)]
fn local_tm(time: libc::time_t) -> Option<libc::tm> {
    let mut out: libc::tm = unsafe { std::mem::zeroed() };
    let filled = unsafe { libc::localtime_r(&time, &mut out) };
    (!filled.is_null()).then_some(out)
}

/// CPython's `_PyTime_localtime` on Windows calls `localtime_s`, which refuses times before 1970.
#[cfg(windows)]
fn local_tm(time: libc::time_t) -> Option<libc::tm> {
    let mut out: libc::tm = unsafe { std::mem::zeroed() };
    let failed = unsafe { libc::localtime_s(&mut out, &time) };
    (failed == 0).then_some(out)
}

fn localtime(time: libc::time_t) -> Option<Fields> {
    let out = local_tm(time)?;
    Some(Fields {
        year: out.tm_year as i64 + 1900,
        month: out.tm_mon as i64 + 1,
        day: out.tm_mday as i64,
        hour: out.tm_hour as i64,
        minute: out.tm_min as i64,
        second: (out.tm_sec as i64).min(59),
    })
}

pub fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

pub fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn days_before_year(year: i64) -> i64 {
    let y = year - 1;
    y * 365 + y / 4 - y / 100 + y / 400
}

fn days_before_month(year: i64, month: i64) -> i64 {
    (1..month).map(|m| days_in_month(year, m)).sum()
}

/// CPython's `ymd_to_ord`: day 1 is 0001-01-01.
pub fn ymd_to_ord(year: i64, month: i64, day: i64) -> i64 {
    days_before_year(year) + days_before_month(year, month) + day
}

/// CPython's `ord_to_ymd`.
pub fn ord_to_ymd(ordinal: i64) -> (i64, i64, i64) {
    let mut n = ordinal - 1;
    let n400 = n.div_euclid(146_097);
    n = n.rem_euclid(146_097);
    let mut year = n400 * 400 + 1;
    let n100 = n / 36_524;
    n %= 36_524;
    let n4 = n / 1_461;
    n %= 1_461;
    let n1 = n / 365;
    n %= 365;
    year += n100 * 100 + n4 * 4 + n1;
    if n1 == 4 || n100 == 4 {
        return (year - 1, 12, 31);
    }
    let mut month = 1;
    while n >= days_in_month(year, month) {
        n -= days_in_month(year, month);
        month += 1;
    }
    (year, month, n + 1)
}

fn utc_to_seconds(fields: &Fields) -> Result<i64, LocalError> {
    if !(1..=9999).contains(&fields.year) {
        return Err(LocalError::Value);
    }
    let ordinal = ymd_to_ord(fields.year, fields.month, fields.day);
    Ok(((ordinal * 24 + fields.hour) * 60 + fields.minute) * 60 + fields.second)
}

fn local(u: i64) -> Result<i64, LocalError> {
    let fields = localtime(u - EPOCH).ok_or(LocalError::Os)?;
    utc_to_seconds(&fields)
}

/// CPython's `local_to_seconds` with `fold=0`: the POSIX time of a naive local datetime.
pub fn local_to_seconds(fields: &Fields) -> Result<i64, LocalError> {
    let t = utc_to_seconds(fields)?;
    let a = local(t)? - t;
    let u1 = t - a;
    let t1 = local(u1)?;
    let b = if t1 == t {
        let u2 = u1 - MAX_FOLD_SECONDS;
        let b = local(u2)? - u2;
        if a == b {
            return Ok(u1);
        }
        b
    } else {
        t1 - u1
    };
    let u2 = t - b;
    let t2 = local(u2)?;
    if t2 == t {
        return Ok(u2);
    }
    if t1 == t {
        return Ok(u1);
    }
    Ok(u1.max(u2))
}

fn round_half_even(value: f64) -> f64 {
    value.round_ties_even()
}

/// The whole seconds `datetime.fromtimestamp` hands to `localtime`.
fn timestamp_seconds(ts: &Num) -> Result<i64, Crash> {
    match ts {
        Num::Int(n) => n.to_i64().ok_or(Crash),
        Num::Float(f) => float_seconds(*f),
    }
}

fn float_seconds(value: f64) -> Result<i64, Crash> {
    if value.is_nan() {
        return Err(Crash);
    }
    let mut whole = value.trunc();
    let micros = round_half_even((value - whole) * 1e6);
    if micros >= 1e6 {
        whole += 1.0;
    } else if micros < 0.0 {
        whole -= 1.0;
    }
    let limit = 9_223_372_036_854_775_808.0;
    if !(-limit..=limit).contains(&whole) {
        return Err(Crash);
    }
    Ok(whole as i64)
}

/// `datetime.fromtimestamp(ts)` in local time, with the checks that make it raise.
pub fn from_timestamp(ts: &Num) -> Result<Fields, Crash> {
    let timet = timestamp_seconds(ts)?;
    let fields = localtime(timet).ok_or(Crash)?;
    let result = utc_to_seconds(&fields).map_err(|_| Crash)?;
    fold_probe(timet, result).map_err(|_| Crash)?;
    Ok(fields)
}

/// Windows CPython skips the probe near the epoch, where `localtime_s` refuses negative times.
fn fold_probe(timet: i64, result: i64) -> Result<(), LocalError> {
    if cfg!(windows) && timet - MAX_FOLD_SECONDS <= 0 {
        return Ok(());
    }
    let start = EPOCH.checked_add(timet).ok_or(LocalError::Os)?;
    let probe = local(start.checked_sub(MAX_FOLD_SECONDS).ok_or(LocalError::Os)?)?;
    let transition = result - probe - MAX_FOLD_SECONDS;
    if transition < 0 {
        local(start + transition)?;
    }
    Ok(())
}

/// The `"%Y-%m-%d %H:00"` and `"%Y-%m-%d %H:%M"` activity keys of a log timestamp.
pub fn activity_keys(ts: &Num) -> Result<(String, String), Crash> {
    let f = from_timestamp(ts)?;
    let day = format!("{:04}-{:02}-{:02}", f.year, f.month, f.day);
    Ok((
        format!("{day} {:02}:00", f.hour),
        format!("{day} {:02}:{:02}", f.hour, f.minute),
    ))
}

#[cfg(test)]
mod tests {
    use super::{ord_to_ymd, ymd_to_ord};

    #[test]
    fn ordinals_round_trip() {
        assert_eq!(ymd_to_ord(1970, 1, 1), 719_163);
        for ordinal in [1, 59, 60, 365, 366, 719_163, 730_120, 3_652_059] {
            let (y, m, d) = ord_to_ymd(ordinal);
            assert_eq!(ymd_to_ord(y, m, d), ordinal);
        }
        assert_eq!(ord_to_ymd(3_652_059), (9999, 12, 31));
    }
}
