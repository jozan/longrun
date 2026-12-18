//! The notes the pre hook gives the model (plan 4.7).

use crate::rules::Verdict;

/// The note for a background command that runs watch-only.
pub const WATCH: &str =
    "longrun: watching this background command to learn how long this kind takes. No limit.";

/// The note for a long kind, or `None` for a short one. `low_battery` is the
/// battery level when it is low.
#[must_use]
pub fn long(key: &str, verdict: &Verdict, low_battery: Option<u8>) -> Option<String> {
    let awake = low_battery.map_or_else(
        || "keep-awake".to_string(),
        |p| format!("no keep-awake (battery at {p}%)"),
    );
    let start = "longrun: moved to the background with a";
    let end = "You will be woken when it ends.";
    let text = match *verdict {
        Verdict::Short => return None,
        Verdict::Measured { slowest, limit } => format!(
            "{start} {} limit and {awake}. This kind ({key}) took up to {} in its last runs. {end}",
            duration(limit),
            duration(slowest)
        ),
        Verdict::Seed { limit } => format!(
            "{start} {} starting limit and {awake}. This kind ({key}) has no measured runs yet. {end}",
            duration(limit)
        ),
        Verdict::Unmeasured { limit } => format!(
            "{start} {} limit and {awake}. No run of this kind ({key}) has been measured to its end yet. {end}",
            duration(limit)
        ),
    };
    Some(text)
}

/// A duration in words: `40 s`, `15 min`, `1 h`, `1 h 30 min`.
#[must_use]
pub fn duration(secs: u64) -> String {
    if secs < 60 {
        return format!("{secs} s");
    }
    let min = secs / 60 + u64::from(secs % 60 >= 30);
    match (min / 60, min % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "halo-client-db: yarn check";

    #[test]
    fn measured() {
        let v = Verdict::Measured {
            slowest: 900,
            limit: 2700,
        };
        assert_eq!(
            long(KEY, &v, None).unwrap(),
            "longrun: moved to the background with a 45 min limit and keep-awake. \
             This kind (halo-client-db: yarn check) took up to 15 min in its last runs. \
             You will be woken when it ends."
        );
    }

    #[test]
    fn seed() {
        assert_eq!(
            long(KEY, &Verdict::Seed { limit: 3600 }, None).unwrap(),
            "longrun: moved to the background with a 1 h starting limit and keep-awake. \
             This kind (halo-client-db: yarn check) has no measured runs yet. \
             You will be woken when it ends."
        );
    }

    #[test]
    fn unmeasured() {
        assert_eq!(
            long(KEY, &Verdict::Unmeasured { limit: 14_400 }, None).unwrap(),
            "longrun: moved to the background with a 4 h limit and keep-awake. \
             No run of this kind (halo-client-db: yarn check) has been measured to its end yet. \
             You will be woken when it ends."
        );
    }

    #[test]
    fn battery_low() {
        let note = long(KEY, &Verdict::Seed { limit: 3600 }, Some(14)).unwrap();
        assert!(
            note.starts_with(
                "longrun: moved to the background with a 1 h starting limit \
                 and no keep-awake (battery at 14%). This kind"
            ),
            "{note}"
        );
    }

    #[test]
    fn short_has_no_note() {
        assert_eq!(long(KEY, &Verdict::Short, None), None);
    }

    #[test]
    fn durations() {
        for (secs, want) in [
            (0, "0 s"),
            (45, "45 s"),
            (59, "59 s"),
            (60, "1 min"),
            (89, "1 min"),
            (90, "2 min"),
            (900, "15 min"),
            (2700, "45 min"),
            (3599, "1 h"),
            (3600, "1 h"),
            (5400, "1 h 30 min"),
            (5580, "1 h 33 min"),
            (14_400, "4 h"),
        ] {
            assert_eq!(duration(secs), want, "{secs}");
        }
        assert!(!duration(u64::MAX).is_empty());
    }
}
