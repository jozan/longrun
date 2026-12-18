//! Kind keys (plan 4.1). A key names a kind of command: the program, its
//! subcommand words and its flag names. It drops values, numbers, paths and
//! quoted text, so no secret or path from the command gets in.

use crate::shell::{self, Tok, Word};

/// Longer commands get no key. It keeps the hooks fast.
pub const MAX_COMMAND: usize = 64 * 1024;
/// Longer keys are dropped. It keeps the history file small.
const MAX_KEY: usize = 300;
/// Longest subcommand word or flag name. Longer words look like tokens.
const MAX_WORD: usize = 24;
/// Longest program name.
const MAX_PROGRAM: usize = 64;

/// Parts with one of these programs give no key (rule 4).
const DROPPED: &[&str] = &[
    "cd", "pushd", "popd", "export", "unset", "set", "source", ".", "echo", "printf", "true",
    "false", ":", "test", "[", "[[", "exit", "return", "fi", "done", "esac", "for", "case",
    "select", "function", "}",
];
/// Shell words that can come before a command in a part.
const LEADING: &[&str] = &[
    "if", "then", "else", "elif", "do", "while", "until", "!", "{",
];
/// Shell words that change what follows them when they come first.
const RESERVED: &[&str] = &[
    "if",
    "then",
    "else",
    "elif",
    "fi",
    "do",
    "done",
    "case",
    "esac",
    "while",
    "until",
    "for",
    "select",
    "function",
    "time",
    "coproc",
    "repeat",
    "foreach",
    "end",
    "nocorrect",
    "noglob",
    "[[",
    "]]",
    "{",
    "}",
    "!",
];
/// Wrapper prefixes, dropped with their own options (rule 3).
const PREFIXES: &[&str] = &[
    "env",
    "time",
    "nice",
    "nohup",
    "exec",
    "command",
    "caffeinate",
    "timeout",
];

/// Returns the command key, or `None` when no part of the command has one.
#[must_use]
pub fn command_key(cmd: &str) -> Option<String> {
    if cmd.len() > MAX_COMMAND || cmd.contains('\0') {
        return None;
    }
    let toks = shell::lex(cmd)?;
    let keys: Vec<String> = parts(&toks).iter().filter_map(|p| part_key(p)).collect();
    let key = keys.join(" && ");
    (!key.is_empty() && key.len() <= MAX_KEY).then_some(key)
}

/// The words of each part. In a pipe chain, only the first command counts.
fn parts(toks: &[Tok]) -> Vec<Vec<&Word>> {
    let mut parts = Vec::new();
    let mut cur = Vec::new();
    let mut piped = false;
    for t in toks {
        match t {
            Tok::Word(w) if !piped => cur.push(w),
            Tok::Word(_) | Tok::Redir => {}
            Tok::Pipe => piped = true,
            Tok::Sep => {
                if !cur.is_empty() {
                    parts.push(std::mem::take(&mut cur));
                }
                piped = false;
            }
        }
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    parts
}

fn part_key(words: &[&Word]) -> Option<String> {
    let (prog, args) = strip_front(words).split_first()?;
    let name = prog.text.rsplit('/').next().unwrap_or_default();
    let odd = |c: char| c.is_control() || c.is_whitespace();
    if name.is_empty() || name.len() > MAX_PROGRAM || name.contains(odd) || DROPPED.contains(&name)
    {
        return None;
    }
    let mut key = vec![name];
    key.extend(
        args.iter()
            .take(2)
            .take_while(|w| is_sub_word(w))
            .map(|w| w.text.as_str()),
    );
    let mut flags: Vec<&str> = args.iter().filter_map(|w| flag(w)).collect();
    flags.sort_unstable();
    flags.dedup();
    key.extend(flags);
    Some(key.join(" "))
}

/// Drops `VAR=x` words, shell words like `then`, and wrapper prefixes.
fn strip_front<'w>(mut words: &'w [&'w Word]) -> &'w [&'w Word] {
    while let Some((first, rest)) = words.split_first() {
        let t = first.text.as_str();
        if is_assignment(first) || (first.is_plain() && LEADING.contains(&t)) {
            words = rest;
        } else if first.is_plain() && PREFIXES.contains(&t) {
            words = skip_options(t, rest);
        } else {
            break;
        }
    }
    words
}

/// Skips a prefix's own options, and the duration after `timeout`.
fn skip_options<'w>(prefix: &str, mut words: &'w [&'w Word]) -> &'w [&'w Word] {
    while let Some((o, rest)) = words.split_first() {
        let t = o.text.as_str();
        if !t.starts_with('-') {
            break;
        }
        words = rest;
        if t == "--" {
            break;
        }
        if takes_value(prefix, t) {
            words = words.get(1..).unwrap_or_default();
        }
    }
    if prefix == "timeout" {
        words = words.get(1..).unwrap_or_default();
    }
    words
}

/// Whether a prefix option takes the next word as its value.
pub(crate) fn takes_value(prefix: &str, opt: &str) -> bool {
    if let Some(long) = opt.strip_prefix("--") {
        return matches!(
            (prefix, long),
            ("env", "unset" | "chdir" | "split-string")
                | ("nice", "adjustment")
                | ("timeout", "signal" | "kill-after")
        );
    }
    let letters: &[u8] = match prefix {
        "env" => b"uPSC",
        "nice" => b"n",
        "exec" => b"a",
        "caffeinate" => b"tw",
        "timeout" => b"sk",
        _ => b"",
    };
    // In a group like `-dit`, only the last letter can take a value.
    opt.as_bytes().last().is_some_and(|c| letters.contains(c))
}

fn is_assignment(w: &Word) -> bool {
    let Some((name, _)) = w.text.split_once('=') else {
        return false;
    };
    w.plain >= name.len()
        && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Plan 4.3: the command without a leading `caffeinate …` or `timeout <n>`
/// prefix. Only plain words, written exactly as they read, are dropped. The
/// rest is the original text, unchanged.
#[must_use]
pub fn drop_wrapper_prefix(cmd: &str) -> &str {
    split_wrapper_prefix(cmd).0
}

/// `drop_wrapper_prefix`, and the shortest `timeout` in the dropped prefix,
/// in whole seconds, rounded up. `timeout 0` means no timeout: it gives none.
#[must_use]
pub fn split_wrapper_prefix(cmd: &str) -> (&str, Option<u64>) {
    let Some(toks) = shell::lex(cmd) else {
        return (cmd, None);
    };
    // The words before the first separator, pipe or redirection.
    let lead: Vec<&Word> = toks
        .iter()
        .map_while(|t| match t {
            Tok::Word(w) => Some(w),
            _ => None,
        })
        .collect();
    let literal = |w: &Word| {
        w.is_plain()
            && !w.text.is_empty()
            && cmd.get(w.start..).is_some_and(|r| r.starts_with(&w.text))
            && w.text
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._=:+-".contains(&c))
    };
    let mut i = 0;
    let mut timeout: Option<u64> = None;
    while let Some(prefix) = lead
        .get(i)
        .filter(|w| literal(w) && matches!(w.text.as_str(), "caffeinate" | "timeout"))
    {
        match skip_prefix(&prefix.text, &lead, i + 1, literal) {
            Some((next, secs)) => {
                i = next;
                timeout = match (timeout, secs) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
            }
            None => return (cmd, None),
        }
    }
    match lead.get(i) {
        Some(w) if i > 0 && can_come_first(cmd, w) => {
            cmd.get(w.start..).map_or((cmd, None), |r| (r, timeout))
        }
        _ => (cmd, None),
    }
}

/// Whether a word after a prefix means the same when it comes first: plain
/// and written as it reads, not `VAR=x`, not a shell word like `if` or `{`,
/// and not starting with `{`, `(`, `!` or `=`.
fn can_come_first(cmd: &str, w: &Word) -> bool {
    w.is_plain()
        && cmd.get(w.start..).is_some_and(|r| r.starts_with(&w.text))
        && !is_assignment(w)
        && !RESERVED.contains(&w.text.as_str())
        && !w.text.starts_with(['{', '(', '!', '='])
}

/// Skips a prefix's options, and the duration after `timeout`. Returns where
/// the next word is, and the duration in seconds. `None` when a word is not
/// literal or the duration is missing.
fn skip_prefix(
    prefix: &str,
    lead: &[&Word],
    mut i: usize,
    literal: impl Fn(&Word) -> bool,
) -> Option<(usize, Option<u64>)> {
    while let Some(o) = lead.get(i).filter(|w| w.text.starts_with('-')) {
        if !literal(o) {
            return None;
        }
        i += 1;
        if o.text == "--" {
            break;
        }
        if takes_value(prefix, &o.text) {
            literal(lead.get(i)?).then_some(())?;
            i += 1;
        }
    }
    let mut secs = None;
    if prefix == "timeout" {
        let d = lead.get(i)?;
        (literal(d) && is_duration(&d.text)).then_some(())?;
        secs = duration_secs(&d.text);
        i += 1;
    }
    Some((i, secs))
}

/// `600`, `1.5h`, `10m`: what `timeout` takes.
fn is_duration(s: &str) -> bool {
    let num = s.strip_suffix(['s', 'm', 'h', 'd']).unwrap_or(s);
    let (int, frac) = num.split_once('.').unwrap_or((num, "0"));
    !int.is_empty()
        && !frac.is_empty()
        && int.bytes().chain(frac.bytes()).all(|c| c.is_ascii_digit())
}

/// The seconds of a duration that `is_duration` accepts, rounded up. Zero
/// gives `None`. A number too big to count gives `u64::MAX`.
fn duration_secs(s: &str) -> Option<u64> {
    let (num, unit) = [('s', 1), ('m', 60), ('h', 3600), ('d', 86_400)]
        .into_iter()
        .find_map(|(c, unit)| s.strip_suffix(c).map(|n| (n, unit)))
        .unwrap_or((s, 1));
    let (int, frac) = num.split_once('.').unwrap_or((num, ""));
    let Ok(int) = int.parse::<u64>() else {
        return Some(u64::MAX);
    };
    // Up to 18 digits of the fraction. Any more only round up.
    let frac = frac.trim_end_matches('0');
    let more = frac.len() > 18;
    let frac = frac.get(..18).unwrap_or(frac);
    let scale = 10u128.pow(u32::try_from(frac.len()).unwrap_or(18));
    let total = u128::from(int)
        .saturating_mul(scale)
        .saturating_add(frac.parse().unwrap_or(0))
        .saturating_mul(unit);
    let secs = if more {
        total / scale + 1
    } else {
        total.div_ceil(scale)
    };
    (secs > 0).then(|| u64::try_from(secs).unwrap_or(u64::MAX))
}

/// Letters, digits, `:` `.` `_` `-`; starts with a letter; short.
fn is_name(s: &str) -> bool {
    s.len() <= MAX_WORD
        && s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '.' | '_' | '-'))
}

/// A name. A word with a digit counts only when it is short, like `s3` or
/// `ec2`: a longer one can be a password or a token.
fn is_sub_word(w: &Word) -> bool {
    w.is_plain()
        && is_name(&w.text)
        && (w.text.len() <= 4 || !w.text.contains(|c: char| c.is_ascii_digit()))
}

/// The flag name of a word, cut at `=`. Numbers like `-1` are not flags. A
/// single-dash flag with more than letters keeps only its first letter:
/// `-phunter2` gives `-p`, `-j8` gives `-j`. `-workspace` stays whole.
fn flag(w: &Word) -> Option<&str> {
    let mut f = w.text.split('=').next().unwrap_or_default();
    let more = f.get(2..).filter(|_| !f.starts_with("--"));
    if more.is_some_and(|m| !m.bytes().all(|c| c.is_ascii_alphabetic())) {
        f = f.get(..2)?;
    }
    let name = f.strip_prefix("--").or_else(|| f.strip_prefix('-'))?;
    (w.plain >= f.len() && is_name(name)).then_some(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(cmd: &str) -> Option<String> {
        command_key(cmd)
    }

    fn check(table: &[(&str, Option<&str>)]) {
        for (cmd, want) in table {
            assert_eq!(k(cmd).as_deref(), *want, "command: {cmd:?}");
        }
    }

    #[test]
    fn plan_table() {
        check(&[
            ("gh pr checks 940 --watch", Some("gh pr checks --watch")),
            (
                "gh pr checks 940 --watch --interval 30",
                Some("gh pr checks --interval --watch"),
            ),
            (
                "eas build --profile preview --platform ios --non-interactive",
                Some("eas build --non-interactive --platform --profile"),
            ),
            ("cd ios && pod install", Some("pod install")),
            ("yarn check 2>&1 | tail -40", Some("yarn check")),
            ("CI=1 yarn test src/foo.test.ts", Some("yarn test")),
            (
                "caffeinate -i timeout 7200 eas build --platform ios",
                Some("eas build --platform"),
            ),
            ("./gradlew assembleRelease", Some("gradlew assembleRelease")),
            (
                "xcodebuild -workspace ios/Halo.xcworkspace -scheme Halo build",
                Some("xcodebuild -scheme -workspace"),
            ),
            (
                "npx expo run:ios --device X",
                Some("npx expo run:ios --device"),
            ),
            ("sleep 600; gh pr checks 940", Some("sleep && gh pr checks")),
            ("git commit -m \"long message\"", Some("git commit -m")),
            ("echo hi", None),
        ]);
    }

    #[test]
    fn separators_and_pipes() {
        check(&[
            ("a || b", Some("a && b")),
            ("make\nmake install", Some("make && make install")),
            ("a & b", Some("a && b")),
            ("a | b | c", Some("a")),
            ("a |& tee log && b", Some("a && b")),
            ("(cd ios && pod install)", Some("pod install")),
            ("{ make; }", Some("make")),
            ("yarn build | tee log; echo ok", Some("yarn build")),
            ("", None),
            ("   \n\t ", None),
            (";;;", None),
        ]);
    }

    #[test]
    fn redirections() {
        check(&[
            ("make > out.log", Some("make")),
            ("make >out.log 2>err.log", Some("make")),
            ("make &> all.log", Some("make")),
            ("make >> out.log 2>&1", Some("make")),
            ("make < in.txt", Some("make")),
            ("make 2> /dev/null --quiet", Some("make --quiet")),
            ("cat <<< 'some text'", Some("cat")),
            ("diff <(ls a) <(ls b)", Some("diff")),
            ("exec >log 2>&1", None),
        ]);
    }

    #[test]
    fn prefixes() {
        check(&[
            ("env FOO=1 BAR=2 make test", Some("make test")),
            ("env -u HOME make", Some("make")),
            ("time make", Some("make")),
            ("time -p make", Some("make")),
            ("nice -n 10 make", Some("make")),
            ("nice -10 make", Some("make")),
            ("nohup make &", Some("make")),
            ("exec make", Some("make")),
            ("command -p make", Some("make")),
            ("caffeinate -dit 300 make", Some("make")),
            ("caffeinate -w 123 make", Some("make")),
            ("timeout 10m make", Some("make")),
            ("timeout -s KILL -k 5 600 make", Some("make")),
            ("timeout --signal=KILL 600 make", Some("make")),
            ("timeout 7200 caffeinate -i yarn ios", Some("yarn ios")),
            ("A=1 B=\"x y\" timeout 60 make", Some("make")),
        ]);
    }

    #[test]
    fn dropped_programs() {
        check(&[
            ("cd x", None),
            ("pushd x && popd", None),
            ("export A=1; unset B; set -e", None),
            ("source env.sh && . env.sh", None),
            (
                "printf '%s' x && true && false && : && test -f x && [ -f x ]",
                None,
            ),
            ("[[ -f x ]] && make", Some("make")),
            ("set -euo pipefail; make", Some("make")),
            ("echo FG-FAIL; exit 3", None),
        ]);
    }

    #[test]
    fn shell_keywords() {
        check(&[
            ("for f in a b; do make $f; done", Some("make")),
            (
                "if [ -f x ]; then make; else yarn build; fi",
                Some("make && yarn build"),
            ),
            ("while true; do sleep 5; done", Some("sleep")),
            ("! make", Some("make")),
        ]);
    }

    #[test]
    fn subcommand_words() {
        check(&[
            // Up to two words, before any flag.
            ("git remote add origin url", Some("git remote add")),
            ("git -C dir status", Some("git -C")),
            // Paths, numbers and quoted text are not subcommand words.
            ("yarn test src/a.ts", Some("yarn test")),
            ("node ./script.js", Some("node")),
            ("sleep 600", Some("sleep")),
            ("grep \"foo\" file", Some("grep")),
            ("grep 'foo' file", Some("grep")),
            ("grep fo\\o file", Some("grep")),
            ("open $HOME", Some("open")),
            ("ls *.txt", Some("ls")),
            // Words with `:` `.` `_` `-` count.
            ("npx expo run:android", Some("npx expo run:android")),
            ("yarn lint-staged", Some("yarn lint-staged")),
            (
                "python3 manage.py migrate",
                Some("python3 manage.py migrate"),
            ),
            // Uppercase is kept as written.
            ("docker run Alpine", Some("docker run Alpine")),
            // At most 24 characters.
            (
                "tool abcdefghijklmnopqrstuvwx",
                Some("tool abcdefghijklmnopqrstuvwx"),
            ),
            ("tool abcdefghijklmnopqrstuvwxy", Some("tool")),
        ]);
    }

    #[test]
    fn flags() {
        check(&[
            ("make -j8 -j8 --keep-going", Some("make --keep-going -j")),
            ("tool --out=dir/file --mode=fast", Some("tool --mode --out")),
            ("tool --message=\"hello world\"", Some("tool --message")),
            ("tool -1 -10 -0.5", Some("tool")),
            ("tool - --", Some("tool")),
            ("yarn test -- --watch", Some("yarn test --watch")),
            ("cc -I/usr/include -DDEBUG=1", Some("cc -DDEBUG -I")),
            ("tool \"--quoted\"", Some("tool")),
            ("tool -$X", Some("tool")),
            // A single-dash flag with more than letters keeps one letter.
            ("cc -O2 -Wall", Some("cc -O -Wall")),
            ("cmake -DCMAKE_BUILD_TYPE=Release ..", Some("cmake -D")),
            (
                "xcodebuild -workspace a -scheme b",
                Some("xcodebuild -scheme -workspace"),
            ),
        ]);
    }

    #[test]
    fn token_like_words_stay_out() {
        let token = "ghp_AbCdEf0123456789AbCdEf0123456789abcd";
        check(&[
            (
                &format!("gh auth login --with-token {token}"),
                Some("gh auth login --with-token"),
            ),
            (
                &format!("curl -H \"Authorization: Bearer {token}\" url"),
                Some("curl -H"),
            ),
            (&format!("tool {token}"), Some("tool")),
            (&format!("tool --token={token}"), Some("tool --token")),
            (&format!("tool --{token}"), Some("tool")),
            (&format!("TOKEN={token} yarn deploy"), Some("yarn deploy")),
            ("mysql -u root -p\"secret pass\"", Some("mysql -p -u")),
        ]);
    }

    #[test]
    fn passwords_in_flags_and_words_stay_out() {
        check(&[
            ("mysql -u root -phunter2", Some("mysql -p -u")),
            ("curl -uadmin:hunter2 url", Some("curl -u")),
            ("sshpass -pMyPassw0rd ssh host", Some("sshpass -p")),
            (
                "mysqladmin password NewPass123",
                Some("mysqladmin password"),
            ),
            ("vault login s.AbCdEf123", Some("vault login")),
            // Short words with digits still count.
            ("aws s3 cp a b", Some("aws s3 cp")),
            (
                "aws ec2 describe-instances",
                Some("aws ec2 describe-instances"),
            ),
            ("tool v2 run", Some("tool v2 run")),
            ("tool v123 run", Some("tool v123 run")),
            ("tool v1234 run", Some("tool")),
        ]);
    }

    #[test]
    fn quotes() {
        check(&[
            ("git commit -m 'it'\\''s done'", Some("git commit -m")),
            (
                "git commit -m \"say \\\"hi\\\" && go\"",
                Some("git commit -m"),
            ),
            ("git commit -m \"$(date) && x\"", Some("git commit -m")),
            ("echo \"a; b\" && make", Some("make")),
            ("echo 'a && b' && make", Some("make")),
            ("echo $'a\\' && b' && make", Some("make")),
            ("echo `cd x && ls` && make", Some("make")),
            ("echo $(cd x && (ls)) && make", Some("make")),
            ("echo ${A:-x && y} && make", Some("make")),
            ("echo $((1 + 2)) && make", Some("make")),
            ("\"/opt/my tools/bin/build\" all", Some("build all")),
            ("make \\\n  --keep-going", Some("make --keep-going")),
            // Unclosed quotes do not panic.
            ("make 'oops", Some("make")),
            ("make \"oops", Some("make")),
            ("make $(oops", Some("make")),
            ("make `oops", Some("make")),
        ]);
    }

    #[test]
    fn heredocs() {
        check(&[
            (
                "cat <<EOF\ncd x && rm -rf y\nEOF\nmake",
                Some("cat && make"),
            ),
            ("cat <<'EOF' > f\nfoo; bar\nEOF\nmake", Some("cat && make")),
            ("cat <<-EOF\n\tfoo; bar\n\tEOF\nmake", Some("cat && make")),
            ("cat << \"END\" | sh\nfoo\nEND\nmake", Some("cat && make")),
            // The usual commit message form.
            (
                "git commit -m \"$(cat <<'EOF'\nfix: don't && stop (here)\n\nbody's text\nEOF\n)\" && git push",
                Some("git commit -m && git push"),
            ),
            // No end line: the rest is body.
            ("cat <<EOF\nfoo && bar", Some("cat")),
        ]);
    }

    #[test]
    fn comments() {
        check(&[
            ("make # build && deploy", Some("make")),
            ("# just a note\nmake", Some("make")),
            ("echo a#b && make", Some("make")),
        ]);
    }

    #[test]
    fn odd_input_has_no_key_and_no_panic() {
        check(&[
            ("tool\0x", None),
            (&"$(".repeat(10_000), None),
            (&"a && ".repeat(100), None),
        ]);
        // Found by the property tests: a program word with spaces in it.
        check(&[
            ("\\ ", None),
            ("'timeout 9 ", None),
            ("'\\''; tool 'abcdefghijklmnopqrstuvwxyz'", None),
            (&format!("/bin/{} x", "p".repeat(65)), None),
        ]);
        // Control characters keep a word out of the key.
        check(&[("tool sub\u{1b}[31m --fl\u{7}ag", Some("tool"))]);
        assert_eq!(k("\u{1b}]0;x\u{7}"), None);
    }

    #[test]
    fn wrapper_prefix_is_dropped() {
        for (cmd, want) in [
            (
                "caffeinate -i timeout 7200 eas build --platform ios",
                "eas build --platform ios",
            ),
            (
                "timeout 7200 caffeinate -i yarn ios 2>&1 | tail",
                "yarn ios 2>&1 | tail",
            ),
            ("caffeinate -dimsu make", "make"),
            ("caffeinate -t 300 make", "make"),
            ("caffeinate -w 4242 -i make", "make"),
            (
                "timeout -s KILL -k 5 600 make && echo done",
                "make && echo done",
            ),
            ("timeout --signal=TERM 10m make", "make"),
            ("timeout --preserve-status 1.5h make", "make"),
            ("timeout -- 600 make", "make"),
            ("  caffeinate -i make", "make"),
            ("timeout 600 make  'a  b'\n# x", "make  'a  b'\n# x"),
            ("timeout 600 \\\n  make", "make"),
        ] {
            assert_eq!(drop_wrapper_prefix(cmd), want, "{cmd:?}");
        }
    }

    #[test]
    fn dropped_timeout_gives_its_seconds() {
        for (cmd, want) in [
            ("timeout 60 ./x.sh", Some(60)),
            ("timeout 10m make", Some(600)),
            ("timeout 1.5h make", Some(5400)),
            ("timeout 1.1m make", Some(66)),
            ("timeout 2d make", Some(172_800)),
            ("timeout 60s make", Some(60)),
            ("timeout 0.1 make", Some(1)),
            ("timeout 1.0000000000000000000001 make", Some(2)),
            ("timeout 99999999999999999999999d make", Some(u64::MAX)),
            (
                "caffeinate -i timeout 7200 eas build --platform ios",
                Some(7200),
            ),
            ("timeout 600 caffeinate -i timeout 30 make", Some(30)),
            ("timeout -k 5 600 make", Some(600)),
            // Zero means no timeout.
            ("timeout 0 make", None),
            ("timeout 0.0s make", None),
            ("timeout 0 timeout 60 make", Some(60)),
            // No timeout, or no drop.
            ("caffeinate -i make", None),
            ("make", None),
            ("timeout 60", None),
            ("cd x && timeout 60 make", None),
        ] {
            assert_eq!(split_wrapper_prefix(cmd).1, want, "{cmd:?}");
            assert_eq!(split_wrapper_prefix(cmd).0, drop_wrapper_prefix(cmd));
        }
    }

    #[test]
    fn other_commands_are_kept_whole() {
        for cmd in [
            "make",
            "",
            "FOO=1 caffeinate -i make",
            "\"caffeinate\" -i make",
            "caffeine -i make",
            "caffeinate -i",
            "caffeinate -i > log",
            "caffeinate -i; make",
            "caffeinate -i # note\nmake",
            "caffeinate -w $$ make",
            "timeout make",
            "timeout 600",
            "timeout 600 > log",
            "timeout $T make",
            "timeout 1e3 make",
            "timeout 600s; make",
            "cd x && timeout 600 make",
            "nice timeout 600 make",
            "time caffeinate -i make",
            "timeout -s \"KILL\" 600 make",
            // After a drop, these could run in another way.
            "caffeinate -i \"$CMD\"",
            "caffeinate -i\rtouch M",
            "timeout 60 { touch M; }",
            "caffeinate -i if true; then touch M; fi",
            "caffeinate -i FOO=1 touch M",
            "timeout 60 ! touch M",
            "timeout 60 =touch M",
            "timeout 60 [[ -f M ]]",
            "caffeinate -i noglob touch M",
            "timeout 60 \\touch M",
        ] {
            assert_eq!(drop_wrapper_prefix(cmd), cmd, "{cmd:?}");
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(5000))]

        #[test]
        fn dropping_only_cuts_a_prefix(
            head in proptest::sample::select(vec![
                "", "caffeinate -i ", "timeout 60 ", "caffeinate -i timeout 9 ", "timeout -k 1 ",
            ]),
            tail in crate::testdir::nasty(12),
        ) {
            let cmd = format!("{head}{tail}");
            let out = drop_wrapper_prefix(&cmd);
            proptest::prop_assert!(cmd.ends_with(out), "{:?}", cmd);
            let cut = cmd.strip_suffix(out).unwrap();
            // A line continuation is whitespace to the shell.
            for w in cut.replace("\\\n", " ").split_whitespace() {
                proptest::prop_assert!(
                    w == "caffeinate"
                        || w == "timeout"
                        || w.starts_with('-')
                        || w.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'.'),
                    "{:?} dropped {:?}", cmd, w
                );
            }
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(1000))]

        /// Whenever a prefix is dropped, zsh's own first words are exactly
        /// the dropped words.
        #[test]
        fn dropped_words_are_the_first_words_of_zsh(
            head in proptest::sample::select(vec![
                "caffeinate -i ", "timeout 60 ", "caffeinate -i timeout 9 ", "timeout -k 1 ",
                "caffeinate -i", "timeout 60", "timeout 600 \\\n ",
            ]),
            first in proptest::sample::select(vec!["", "make", "make "]),
            tail in crate::testdir::nasty(12),
        ) {
            let cmd = format!("{head}{first}{tail}");
            let out = drop_wrapper_prefix(&cmd);
            if out.len() == cmd.len() {
                return Ok(());
            }
            let cut = cmd.strip_suffix(out).unwrap().replace("\\\n", " ");
            let dropped: Vec<&str> = cut.split([' ', '\t']).filter(|w| !w.is_empty()).collect();
            let z = std::process::Command::new("/bin/zsh")
                .args(["-c", "print -rN -- ${(z)1}", "x", &cmd])
                .output()
                .unwrap();
            let z = String::from_utf8_lossy(&z.stdout);
            let words: Vec<&str> = z.split_terminator('\0').collect();
            proptest::prop_assert_eq!(words.get(..dropped.len()), Some(&dropped[..]), "{:?}", cmd);
        }
    }

    #[test]
    fn long_input_is_fast() {
        let cmd = format!("make {}", "'a b' \"c d\" e$(f) ".repeat(3000));
        let t = std::time::Instant::now();
        let _ = k(&cmd);
        assert!(t.elapsed().as_millis() < 50, "took {:?}", t.elapsed());
    }
}
