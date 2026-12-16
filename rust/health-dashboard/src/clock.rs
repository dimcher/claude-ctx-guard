/// Calendar fields of a moment, as `time.strftime` reads them.
struct Fields {
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
}

fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[cfg(unix)]
fn local_tm(time: i64) -> Option<libc::tm> {
    let mut out: libc::tm = unsafe { std::mem::zeroed() };
    let filled = unsafe { libc::localtime_r(&(time as _), &mut out) };
    (!filled.is_null()).then_some(out)
}

#[cfg(windows)]
fn local_tm(time: i64) -> Option<libc::tm> {
    let mut out: libc::tm = unsafe { std::mem::zeroed() };
    let failed = unsafe { libc::localtime_s(&mut out, &(time as _)) };
    (failed == 0).then_some(out)
}

#[cfg(any(unix, windows))]
fn local_fields(time: i64) -> Option<Fields> {
    let out = local_tm(time)?;
    Some(Fields {
        year: out.tm_year as i64 + 1900,
        month: out.tm_mon as i64 + 1,
        day: out.tm_mday as i64,
        hour: out.tm_hour as i64,
        minute: out.tm_min as i64,
        second: out.tm_sec as i64,
    })
}

#[cfg(not(any(unix, windows)))]
fn local_fields(time: i64) -> Option<Fields> {
    Some(utc_fields(time))
}

/// Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn utc_fields(time: i64) -> Fields {
    let (year, month, day) = civil_from_days(time.div_euclid(86_400));
    let rest = time.rem_euclid(86_400);
    Fields {
        year,
        month,
        day,
        hour: rest / 3600,
        minute: rest % 3600 / 60,
        second: rest % 60,
    }
}

fn format(fields: &Fields) -> String {
    format!(
        "{}-{:02}-{:02} {:02}:{:02}:{:02}",
        fields.year, fields.month, fields.day, fields.hour, fields.minute, fields.second
    )
}

/// `time.strftime("%Y-%m-%d %H:%M:%S")` for the current local time.
pub fn local_now_text() -> String {
    let now = now_seconds();
    format(&local_fields(now).unwrap_or_else(|| utc_fields(now)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_fields_match_a_known_date() {
        assert_eq!(format(&utc_fields(0)), "1970-01-01 00:00:00");
        assert_eq!(format(&utc_fields(1_709_210_096)), "2024-02-29 12:34:56");
    }
}
