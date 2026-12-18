//! Property tests: many random cases for the pure parts.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test code: a panic is a failed test"
)]

use longrun::history::{End, Run};
use longrun::key::command_key;
use longrun::rules::{self, Verdict};
use longrun::time;
use proptest::prelude::*;

/// Pieces of shell-hostile text.
const PIECES: &[&str] = &[
    "'",
    "\"",
    "\\",
    "$",
    "(",
    ")",
    "`",
    "\n",
    " ",
    ";",
    "&",
    "|",
    "<",
    ">",
    "!",
    "*",
    "?",
    "#",
    "~",
    "{",
    "}",
    "[",
    "]",
    "=",
    "-",
    "--x",
    "a",
    "B",
    "7",
    "é",
    "日",
    "\t",
    "'\\''",
    "$(",
    "${",
    "<<EOF\n",
    "\nEOF\n",
    "&&",
    "||",
    "2>&1",
    "\u{1}",
    "\u{1b}[0m",
    "make",
    "cd ",
    "git",
    "yarn check",
    "timeout 9 ",
    "caffeinate -i ",
    "VAR=1 ",
    "-p",
    "--out=",
    "/tmp/x",
];

fn nasty(max: usize) -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(PIECES), 0..max).prop_map(|v| v.concat())
}

/// A token-like word: too long to be a subcommand word or a flag name.
fn token() -> impl Strategy<Value = String> {
    "[A-Za-z0-9]{25,40}"
}

fn is_name(s: &str) -> bool {
    s.len() <= 24
        && s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '.' | '_' | '-'))
}

/// Every key has this shape: parts joined by ` && `; each part is a program
/// name, then names, then flags.
fn check_shape(key: &str) {
    assert!(key.len() <= 300);
    assert!(!key.chars().any(char::is_control), "{key:?}");
    for part in key.split(" && ") {
        let mut words = part.split(' ');
        let prog = words.next().unwrap();
        assert!(!prog.is_empty() && prog.len() <= 64, "{key:?}");
        assert!(
            !prog.contains(|c: char| c == '/' || c.is_whitespace()),
            "{key:?}"
        );
        for w in words {
            let name = w.strip_prefix("--").or_else(|| w.strip_prefix('-'));
            assert!(is_name(name.unwrap_or(w)), "{w:?} in {key:?}");
            // A single-dash flag is `-x`, or `-` and letters only.
            if !w.starts_with("--") && w.starts_with('-') {
                assert!(
                    w.len() == 2 || w.bytes().skip(1).all(|c| c.is_ascii_alphabetic()),
                    "{w:?} in {key:?}"
                );
            }
            // A subcommand word with a digit is short.
            if name.is_none() && w.contains(|c: char| c.is_ascii_digit()) {
                assert!(w.len() <= 4, "{w:?} in {key:?}");
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(5000))]

    #[test]
    fn any_string_gives_a_well_formed_key_or_none(cmd in any::<String>()) {
        if let Some(key) = command_key(&cmd) {
            check_shape(&key);
        }
    }

    #[test]
    fn hostile_text_gives_a_well_formed_key_or_none(cmd in nasty(60)) {
        if let Some(key) = command_key(&cmd) {
            check_shape(&key);
        }
    }

    #[test]
    fn tokens_never_reach_the_key(
        t in token(),
        place in 0usize..11,
        before in nasty(8),
        after in nasty(8),
    ) {
        let cmd = match place {
            0 => format!("tool '{t}'"),
            1 => format!("tool \"x {t} y\""),
            2 => format!("tool --opt={t}"),
            3 => format!("TOKEN={t} tool run"),
            4 => format!("tool {t}"),
            5 => format!("tool $(echo {t})"),
            // Not first on its line: if a `#` before hides `<<EOF`, the
            // shell would run that line, and its first word is a program.
            6 => format!("cat <<EOF\nx {t}\nEOF\nmake"),
            7 => format!("curl -H \"Authorization: Bearer {t}\" url"),
            8 => format!("tool /x/{t}/y"),
            9 => format!("tool # {t}"),
            _ => format!("tool --{t}"),
        };
        if let Some(key) = command_key(&cmd) {
            prop_assert!(!key.contains(&t), "{cmd:?} gave {key:?}");
        }
        // Random text around it can flip the quotes, so that the shell would
        // run the token as a program. It may then be a program name, but
        // never a subcommand word or a flag.
        for c in [format!("{before}; {cmd}"), format!("{cmd} && {after}")] {
            if let Some(key) = command_key(&c) {
                for part in key.split(" && ") {
                    let args = part.split(' ').skip(1);
                    prop_assert!(!args.into_iter().any(|w| w.contains(&t)), "{c:?} gave {key:?}");
                }
            }
        }
    }

    #[test]
    fn single_dash_flag_with_a_digit_or_symbol_keeps_one_letter(
        letter in "[A-Za-z]",
        head in "[A-Za-z]{0,8}",
        odd in "[0-9:._@%+,/]",
        tail in "[A-Za-z0-9:._@%+,/]{0,12}",
    ) {
        let cmd = format!("tool sub -{letter}{head}{odd}{tail} --x");
        let want = format!("tool sub --x -{letter}");
        prop_assert_eq!(command_key(&cmd), Some(want), "{}", cmd);
    }

    #[test]
    fn long_word_with_a_digit_is_no_subcommand_word(
        head in "[A-Za-z][A-Za-z0-9]{0,10}",
        digit in "[0-9]",
        tail in "[A-Za-z0-9]{0,10}",
        first in any::<bool>(),
    ) {
        let word = format!("{head}{digit}{tail}");
        prop_assume!(word.len() > 4);
        let (cmd, want) = if first {
            (format!("tool {word} run"), "tool")
        } else {
            (format!("tool sub {word}"), "tool sub")
        };
        prop_assert_eq!(command_key(&cmd), Some(want.to_string()), "{}", cmd);
    }

    #[test]
    fn short_word_with_a_digit_is_a_subcommand_word(word in "[a-z]{1,2}[0-9]{1,2}") {
        let cmd = format!("aws {word} cp x y");
        prop_assert_eq!(command_key(&cmd), Some(format!("aws {word} cp")));
    }

    #[test]
    fn values_and_numbers_do_not_change_the_key(
        v1 in "[A-Za-z0-9/._-]{1,30}",
        v2 in "[A-Za-z0-9/._-]{1,30}",
        n1 in 0u32..100_000,
        n2 in 0u32..100_000,
    ) {
        let a = command_key(&format!("gh pr checks {n1} --watch --interval={v1}"));
        let b = command_key(&format!("gh pr checks {n2} --watch --interval={v2}"));
        prop_assert_eq!(a.as_deref(), Some("gh pr checks --interval --watch"));
        prop_assert_eq!(a, b);
    }

    #[test]
    fn time_round_trips(t in -10_000_000_000i64..100_000_000_000) {
        prop_assert_eq!(time::parse(&time::format(t)), Some(t));
    }

    #[test]
    fn time_parse_never_panics(s in any::<String>()) {
        let _ = time::parse(&s);
    }

    #[test]
    fn limits_stay_in_range(
        runs in prop::collection::vec((0u64..20_000_000, 0usize..4), 0..25),
        seeded in any::<bool>(),
    ) {
        let ends = [End::Exit, End::CutOff, End::Stopped, End::TimeoutPassed];
        let runs: Vec<Run> = runs
            .into_iter()
            .map(|(secs, e)| Run { start: String::new(), secs, end: ends[e], code: None })
            .collect();
        let key = if seeded { "yarn check" } else { "make" };
        let v = rules::judge(&runs, key);
        if let Some(limit) = v.limit() {
            prop_assert!((rules::FLOOR_SECS..=rules::CAP_SECS).contains(&limit));
        }
        // Only the last 10 runs count, and stopped runs never do.
        let last: Vec<Run> = runs.iter().rev().take(10).rev().cloned().collect();
        prop_assert_eq!(v, rules::judge(&last, key));
        let counted: Vec<&Run> = last.iter().filter(|r| r.end != End::Stopped).collect();
        match counted.iter().map(|r| r.secs).max() {
            Some(s) if s < 60 => prop_assert_eq!(v, Verdict::Short),
            Some(_) => prop_assert!(v.limit().is_some()),
            None => prop_assert_eq!(v.limit(), rules::seed(key)),
        }
    }
}
