//! UTC timestamps without a calendar crate.

/// Milliseconds since the epoch from the host clock, or None when the
/// sandbox has no usable clock.
pub fn system_now() -> Option<u64> {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis() as u64;
    (ms > 1_600_000_000_000).then_some(ms)
}

fn days_to_civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

fn civil_to_days(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `2026-12-17T08:05:09Z` for a millisecond timestamp.
pub fn iso(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let (y, m, d) = days_to_civil(secs.div_euclid(86_400));
    let rem = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Milliseconds for an RFC 3339 UTC timestamp such as GitHub and the page
/// write (`2026-12-17T08:05:09Z` or with fractional seconds).
pub fn parse(text: &str) -> Option<u64> {
    let b = text.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| text.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, s) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let mut ms = 0i64;
    let mut rest = &text[19..];
    if let Some(frac) = rest.strip_prefix('.') {
        let digits: String = frac.chars().take_while(char::is_ascii_digit).collect();
        rest = &frac[digits.len()..];
        let mut padded = digits.clone();
        padded.truncate(3);
        while padded.len() < 3 {
            padded.push('0');
        }
        ms = padded.parse().ok()?;
    }
    if !(rest == "Z" || rest.is_empty() || rest == "+00:00") {
        return None;
    }
    let days = civil_to_days(y, mo as u32, d as u32);
    let total = ((days * 86_400 + h * 3600 + mi * 60 + s) * 1000) + ms;
    u64::try_from(total).ok()
}

/// Start of the UTC day holding `ms`.
pub fn day_start(ms: u64) -> u64 {
    ms - ms % 86_400_000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let ms = parse("2026-12-17T08:05:09Z").unwrap();
        assert_eq!(iso(ms), "2026-12-17T08:05:09Z");
        assert_eq!(parse("2026-12-17T08:05:09.250Z").unwrap(), ms + 250);
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso(day_start(ms)), "2026-12-17T00:00:00Z");
        assert!(parse("yesterday").is_none());
    }
}
