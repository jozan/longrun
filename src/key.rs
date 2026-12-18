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

/// Letters, digits, `:` `.` `_` `-`; starts with a letter; short.
fn is_name(s: &str) -> bool {
    s.len() <= MAX_WORD
        && s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '.' | '_' | '-'))
}

fn is_sub_word(w: &Word) -> bool {
    w.is_plain() && is_name(&w.text)
}

/// The flag name of a word, cut at `=`. Numbers like `-1` are not flags.
fn flag(w: &Word) -> Option<&str> {
    let f = w.text.split('=').next().unwrap_or_default();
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
            ("make -j8 -j8 --keep-going", Some("make --keep-going -j8")),
            ("tool --out=dir/file --mode=fast", Some("tool --mode --out")),
            ("tool --message=\"hello world\"", Some("tool --message")),
            ("tool -1 -10 -0.5", Some("tool")),
            ("tool - --", Some("tool")),
            ("yarn test -- --watch", Some("yarn test --watch")),
            ("cc -I/usr/include -DDEBUG=1", Some("cc -DDEBUG")),
            ("tool \"--quoted\"", Some("tool")),
            ("tool -$X", Some("tool")),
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
            ("mysql -u root -p\"secret pass\"", Some("mysql -u")),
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
    fn long_input_is_fast() {
        let cmd = format!("make {}", "'a b' \"c d\" e$(f) ".repeat(3000));
        let t = std::time::Instant::now();
        let _ = k(&cmd);
        assert!(t.elapsed().as_millis() < 50, "took {:?}", t.elapsed());
    }
}
