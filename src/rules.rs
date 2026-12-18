//! The rules in one place (plan 3.4): long or not, the limit, keep-awake, and
//! whether to store a run.

use crate::history::{End, Run};

/// A kind is long when its slowest counted run took this long (L5).
pub const LONG_SECS: u64 = 60;
/// The lowest limit (L4).
pub const FLOOR_SECS: u64 = 10 * 60;
/// The highest limit (L4).
pub const CAP_SECS: u64 = 4 * 3600;
/// Runs kept per kind, and runs the rules look at (L10).
pub const WINDOW: usize = 10;

/// What the rules say about a kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Not long. It runs plain.
    Short,
    /// Long, with runs that ended by themselves. `slowest` is the slowest
    /// counted run.
    Measured { slowest: u64, limit: u64 },
    /// Long because the seed lists it. No counted runs yet.
    Seed { limit: u64 },
    /// Long, but no run has ended by itself yet (L7). The limit is the cap.
    Unmeasured { limit: u64 },
}

impl Verdict {
    #[must_use]
    pub fn limit(&self) -> Option<u64> {
        match *self {
            Verdict::Short => None,
            Verdict::Measured { limit, .. }
            | Verdict::Seed { limit }
            | Verdict::Unmeasured { limit } => Some(limit),
        }
    }

    /// The same verdict, with its limit lowered to `secs` when that is less.
    #[must_use]
    pub fn capped(mut self, secs: u64) -> Verdict {
        match &mut self {
            Verdict::Short => {}
            Verdict::Measured { limit, .. }
            | Verdict::Seed { limit }
            | Verdict::Unmeasured { limit } => *limit = (*limit).min(secs),
        }
        self
    }
}

/// Judges a kind from its stored runs, oldest first.
#[must_use]
pub fn judge(runs: &[Run], command_key: &str) -> Verdict {
    let counted: Vec<&Run> = runs
        .iter()
        .rev()
        .take(WINDOW)
        .filter(|r| r.end != End::Stopped)
        .collect();
    let Some(slowest) = counted.iter().map(|r| r.secs).max() else {
        return seed(command_key).map_or(Verdict::Short, |limit| Verdict::Seed { limit });
    };
    if slowest < LONG_SECS {
        Verdict::Short
    } else if counted.iter().any(|r| r.end == End::Exit) {
        let limit = slowest.saturating_mul(3).clamp(FLOOR_SECS, CAP_SECS);
        Verdict::Measured { slowest, limit }
    } else {
        Verdict::Unmeasured { limit: CAP_SECS }
    }
}

/// The seed limit for a command key (plan 4.2). It matches the first part.
#[must_use]
pub fn seed(command_key: &str) -> Option<u64> {
    const M: u64 = 60;
    const H: u64 = 3600;
    let first = command_key.split(" && ").next().unwrap_or_default();
    let words: Vec<&str> = first.split(' ').collect();
    let starts = |p: &[&str]| words.starts_with(p);
    let has = |w: &str| words.contains(&w);
    if starts(&["eas", "build"]) && !has("--no-wait") {
        Some(2 * H)
    } else if (starts(&["gh", "pr", "checks"]) && has("--watch")) || starts(&["gh", "run", "watch"])
    {
        Some(30 * M)
    } else if [
        &["yarn", "check"][..],
        &["xcodebuild"],
        &["gradlew"],
        &["pod", "install"],
        &["yarn", "ios"],
        &["yarn", "android"],
        &["npx", "expo", "run:ios"],
        &["npx", "expo", "run:android"],
    ]
    .iter()
    .any(|p| starts(p))
    {
        Some(H)
    } else {
        None
    }
}

/// Keep the Mac awake: long, and not on battery at 15% or less (L8).
#[must_use]
pub fn keep_awake(verdict: &Verdict, battery_low: bool) -> bool {
    *verdict != Verdict::Short && !battery_low
}

/// Store this run: the kind is known, or the seed lists it, or the run counts
/// and took 60 s or more. Seeded kinds are always stored, so that measured
/// runs can replace the seed (a seeded kind can be fast in a small repo).
#[must_use]
pub fn should_store(known: bool, run: &Run, command_key: &str) -> bool {
    known || seed(command_key).is_some() || (run.end != End::Stopped && run.secs >= LONG_SECS)
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: u64 = 60;
    const H: u64 = 3600;

    fn run(end: End, secs: u64) -> Run {
        Run {
            start: "2026-12-18T09:00:00Z".into(),
            secs,
            end,
            code: (end == End::Exit).then_some(0),
        }
    }
    fn exit(secs: u64) -> Run {
        run(End::Exit, secs)
    }

    #[test]
    fn table() {
        use End::*;
        use Verdict::*;
        let cases: Vec<(&str, Vec<Run>, Verdict)> = vec![
            // No runs: only the seed makes a kind long.
            ("seed only", vec![], Seed { limit: H }),
            // 60 s edge.
            (
                "60 s is long",
                vec![exit(60)],
                Measured {
                    slowest: 60,
                    limit: 10 * M,
                },
            ),
            ("59 s is short", vec![exit(59)], Short),
            // Floor and cap.
            (
                "3 x 5 min",
                vec![exit(5 * M)],
                Measured {
                    slowest: 5 * M,
                    limit: 15 * M,
                },
            ),
            (
                "3 x 2 h is capped",
                vec![exit(2 * H)],
                Measured {
                    slowest: 2 * H,
                    limit: 4 * H,
                },
            ),
            (
                "huge numbers do not overflow",
                vec![exit(u64::MAX)],
                Measured {
                    slowest: u64::MAX,
                    limit: 4 * H,
                },
            ),
            // Measured runs override the seed.
            ("seeded kind, now fast", vec![exit(5)], Short),
            // Stopped runs never count.
            ("stopped only", vec![run(Stopped, 3 * H)], Seed { limit: H }),
            (
                "stopped is ignored",
                vec![run(Stopped, 3 * H), exit(70)],
                Measured {
                    slowest: 70,
                    limit: 10 * M,
                },
            ),
            // L7: passed the Bash timeout, never measured to its end.
            (
                "timeout passed",
                vec![run(TimeoutPassed, 120)],
                Unmeasured { limit: 4 * H },
            ),
            ("short timeout passed", vec![run(TimeoutPassed, 2)], Short),
            (
                "timeout passed counts as the time seen",
                vec![run(TimeoutPassed, 120), exit(30)],
                Measured {
                    slowest: 120,
                    limit: 10 * M,
                },
            ),
            // L4: a cut-off run counts as its limit.
            (
                "cut off at the seed",
                vec![run(CutOff, 2 * H)],
                Unmeasured { limit: 4 * H },
            ),
            (
                "cut off and one normal run",
                vec![run(CutOff, 2 * H), exit(30 * M)],
                Measured {
                    slowest: 2 * H,
                    limit: 4 * H,
                },
            ),
        ];
        for (name, runs, want) in cases {
            assert_eq!(judge(&runs, "yarn check"), want, "{name}");
        }
    }

    #[test]
    fn l4_example() {
        // EAS build wait: seed 2 h. A hung run hits 2 h: the next limit is 4 h.
        let key = "eas build --platform";
        let mut runs = vec![];
        assert_eq!(judge(&runs, key), Verdict::Seed { limit: 2 * H });
        runs.push(run(End::CutOff, 2 * H));
        assert_eq!(judge(&runs, key).limit(), Some(4 * H));
        // After 10 normal runs of about 30 min, the limit is 90 min.
        for i in 0..10 {
            runs.push(exit(28 * M + i * 20));
        }
        assert_eq!(
            judge(&runs, key),
            Verdict::Measured {
                slowest: 31 * M,
                limit: 93 * M
            }
        );
    }

    #[test]
    fn only_the_last_ten_count() {
        let mut runs = vec![exit(2 * H)];
        runs.extend((0..10).map(|_| exit(5)));
        assert_eq!(judge(&runs, "make"), Verdict::Short);
        runs.remove(1);
        assert!(matches!(judge(&runs, "make"), Verdict::Measured { .. }));
    }

    #[test]
    fn unknown_kinds_are_short() {
        assert_eq!(judge(&[], "ls"), Verdict::Short);
        assert_eq!(judge(&[run(End::Stopped, 999)], "ls"), Verdict::Short);
    }

    #[test]
    fn seeds() {
        let cases = [
            ("eas build --platform --profile", Some(2 * H)),
            ("eas build --no-wait --platform", None),
            ("eas update", None),
            ("gh pr checks --watch", Some(30 * M)),
            ("gh pr checks", None),
            ("gh run watch", Some(30 * M)),
            ("yarn check", Some(H)),
            ("yarn check && yarn test", Some(H)),
            ("yarn checkout", None),
            ("xcodebuild -scheme -workspace", Some(H)),
            ("gradlew assembleRelease", Some(H)),
            ("pod install", Some(H)),
            ("yarn ios", Some(H)),
            ("yarn android --device", Some(H)),
            ("npx expo run:ios --device", Some(H)),
            ("npx expo run:android", Some(H)),
            ("npx expo start", None),
            ("sleep && gh pr checks --watch", None),
        ];
        for (key, want) in cases {
            assert_eq!(seed(key), want, "{key}");
        }
    }

    #[test]
    fn verdict_limits() {
        assert_eq!(Verdict::Short.limit(), None);
        assert_eq!(Verdict::Seed { limit: 7 }.limit(), Some(7));
        assert_eq!(Verdict::Unmeasured { limit: 8 }.limit(), Some(8));
        assert_eq!(
            Verdict::Measured {
                slowest: 1,
                limit: 9
            }
            .limit(),
            Some(9)
        );
    }

    #[test]
    fn keep_awake_rule() {
        let long = Verdict::Seed { limit: H };
        assert!(keep_awake(&long, false));
        assert!(!keep_awake(&long, true));
        assert!(!keep_awake(&Verdict::Short, false));
    }

    #[test]
    fn store_rule() {
        assert!(should_store(true, &exit(1), "make"));
        assert!(should_store(true, &run(End::Stopped, 1), "make"));
        assert!(should_store(false, &exit(60), "make"));
        assert!(!should_store(false, &exit(59), "make"));
        assert!(!should_store(false, &run(End::Stopped, 5000), "make"));
        assert!(should_store(false, &run(End::CutOff, 600), "make"));
        assert!(should_store(false, &run(End::TimeoutPassed, 120), "make"));
        assert!(!should_store(false, &run(End::TimeoutPassed, 2), "make"));
        // Every run of a seeded kind, so measured runs can replace the seed.
        assert!(should_store(false, &exit(5), "yarn check"));
        assert!(should_store(false, &run(End::Stopped, 5), "yarn check"));
        assert!(!should_store(false, &exit(5), "yarn checkout"));
    }
}
