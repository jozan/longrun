//! UTC times as `2026-12-18T09:53:08Z`, without a date crate.

use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since 1970, UTC.
#[must_use]
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Formats seconds since 1970 as `YYYY-MM-DDTHH:MM:SSZ`.
#[must_use]
pub fn format(secs: i64) -> String {
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

/// Parses `YYYY-MM-DDTHH:MM:SSZ`. Anything else gives `None`.
#[must_use]
pub fn parse(s: &str) -> Option<i64> {
    let [
        y1,
        y2,
        y3,
        y4,
        b'-',
        mo1,
        mo2,
        b'-',
        d1,
        d2,
        b'T',
        h1,
        h2,
        b':',
        mi1,
        mi2,
        b':',
        s1,
        s2,
        b'Z',
    ] = *s.as_bytes()
    else {
        return None;
    };
    let year = num(&[y1, y2, y3, y4])?;
    let (month, day) = (num(&[mo1, mo2])?, num(&[d1, d2])?);
    let (hour, min, sec) = (num(&[h1, h2])?, num(&[mi1, mi2])?, num(&[s1, s2])?);
    if !(1..=12).contains(&month) || hour > 23 || min > 59 || sec > 59 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    if civil_from_days(days) != (year, month, day) {
        return None; // day 0, 31 February and the like
    }
    Some(days * 86_400 + hour * 3600 + min * 60 + sec)
}

/// Digits to a number. Anything but ASCII digits gives `None`.
fn num(digits: &[u8]) -> Option<i64> {
    digits.iter().try_fold(0, |n, &c| {
        c.is_ascii_digit().then(|| n * 10 + i64::from(c - b'0'))
    })
}

// Date math from Howard Hinnant's `days_from_civil` and `civil_from_days`.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_times() {
        assert_eq!(format(0), "1970-01-01T00:00:00Z");
        assert_eq!(format(1_797_587_588), "2026-12-18T09:53:08Z");
        assert_eq!(format(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(parse("2026-12-18T09:53:08Z"), Some(1_797_587_588));
        assert_eq!(parse("1970-01-01T00:00:00Z"), Some(0));
    }

    #[test]
    fn round_trip() {
        let mut t = -100_000_000_i64;
        while t < 5_000_000_000 {
            assert_eq!(parse(&format(t)), Some(t), "{t}");
            t += 86_399 * 37 + 11;
        }
    }

    #[test]
    fn bad_input() {
        for s in [
            "",
            "2026-12-18",
            "2026-12-18T09:53:08",
            "2026-12-18 09:53:08Z",
            "2026-13-18T09:53:08Z",
            "2026-02-30T09:53:08Z",
            "2026-12-18T24:00:00Z",
            "2026-12-18T09:60:00Z",
            "+026-12-18T09:53:08Z",
            "2026-1a-18T09:53:08Z",
            "2026-12-18T09:53:08Zx",
            "２026-12-18T09:53:08",
        ] {
            assert_eq!(parse(s), None, "{s:?}");
        }
    }

    #[test]
    fn now_is_after_2026() {
        assert!(now() > 1_767_225_600);
    }
}
