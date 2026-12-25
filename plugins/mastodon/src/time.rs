//! Dates for `scheduled_at`: reading an ISO 8601 date and time with its time
//! zone, and writing one in UTC. Without a date library, to keep the plugin's
//! dependencies to `serde_json`.

use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since 1970-01-01T00:00:00Z
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Read `YYYY-MM-DDTHH:MM[:SS[.fraction]]` followed by `Z` or `+HH:MM` /
/// `-HH:MM`, as seconds since 1970-01-01T00:00:00Z. The time zone is
/// required: without it, the time would depend on where the plugin runs.
pub fn parse(text: &str) -> Result<i64, String> {
    const FORMAT: &str =
        "must be a date and time with its time zone, such as 2026-12-20T09:00:00+09:00 or 2026-12-20T00:00:00Z";
    let b = text.trim().as_bytes();
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = b.get(range)?;
        if part.iter().all(u8::is_ascii_digit) {
            std::str::from_utf8(part).ok()?.parse().ok()
        } else {
            None
        }
    };
    let fail = || FORMAT.to_string();
    if b.len() < 17
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't' | b' ')
        || b[13] != b':'
    {
        return Err(fail());
    }
    let year = number(0..4).ok_or_else(fail)?;
    let month = number(5..7).ok_or_else(fail)?;
    let day = number(8..10).ok_or_else(fail)?;
    let hour = number(11..13).ok_or_else(fail)?;
    let minute = number(14..16).ok_or_else(fail)?;
    let mut i = 16;
    let mut second = 0;
    if b.get(i) == Some(&b':') {
        second = number(i + 1..i + 3).ok_or_else(fail)?;
        i += 3;
        if b.get(i) == Some(&b'.') {
            i += 1;
            let start = i;
            while b.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            if i == start {
                return Err(fail());
            }
        }
    }
    let offset = match b.get(i) {
        Some(b'Z' | b'z') if i + 1 == b.len() => 0,
        Some(sign @ (b'+' | b'-')) if i + 6 == b.len() && b[i + 3] == b':' => {
            let hours = number(i + 1..i + 3).ok_or_else(fail)?;
            let minutes = number(i + 4..i + 6).ok_or_else(fail)?;
            if hours > 23 || minutes > 59 {
                return Err(fail());
            }
            let offset = hours * 3600 + minutes * 60;
            if *sign == b'-' {
                -offset
            } else {
                offset
            }
        }
        _ => return Err(fail()),
    };
    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return Err(fail());
    }
    let days = days_from_civil(year, month, day);
    // 2月30日のような、無い日を断る
    if civil_from_days(days) != (year, month, day) {
        return Err(fail());
    }
    Ok(days * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

/// `YYYY-MM-DDTHH:MM:SSZ`
pub fn format(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// Days since 1970-01-01 (Howard Hinnant's algorithm)
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_and_format() {
        assert_eq!(parse("1970-01-01T00:00:00Z"), Ok(0));
        assert_eq!(parse("2026-12-20T09:00:00+09:00"), Ok(1_797_724_800));
        assert_eq!(format(1_797_724_800), "2026-12-20T00:00:00Z");
        assert_eq!(parse("2026-12-20T00:00Z"), Ok(1_797_724_800));
        assert_eq!(parse("2026-12-19T19:30:00.123-04:30"), Ok(1_797_724_800));
        assert_eq!(
            parse("2024-02-29T12:00:00Z").map(format).unwrap(),
            "2024-02-29T12:00:00Z"
        );
        for bad in [
            "",
            "2026-12-20",
            "2026-12-20T09:00:00",
            "2026-02-30T09:00:00Z",
            "2026-13-01T09:00:00Z",
            "2026-12-20T24:00:00Z",
            "2026-12-20T09:00:00+0900",
            "2026-12-20T09:00:00.Z",
            "2026-12-20T09:00:00Zx",
            "２０２６-12-20T09:00:00Z",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
