//! The hooks (plan 3.1 and 3.3). On any error they print nothing and exit 0
//! (plan 4.9), so the command runs as Claude wrote it.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::history::{End, Run, Store};
use crate::shell::{self, Tok};
use crate::{battery, key, note, project, rules, time};

/// Bigger payloads are ignored.
const MAX_INPUT: u64 = 16 << 20;
/// The longest wait for the history lock. The hook timeout is 5 s.
const LOCK_WAIT: Duration = Duration::from_secs(2);
/// A hook ends after this long, whatever it is doing.
const DEADLINE: Duration = Duration::from_secs(4);

#[derive(Deserialize, Default)]
#[serde(default)]
struct Payload {
    hook_event_name: String,
    tool_name: String,
    cwd: Option<String>,
    tool_input: Map<String, Value>,
    tool_response: Option<Response>,
    duration_ms: Option<f64>,
    error: Option<String>,
    is_interrupt: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Response {
    interrupted: Option<bool>,
    background_task_id: Option<Value>,
    timed_out_after_ms: Option<f64>,
}

/// A Bash call with a key.
struct Call {
    payload: Payload,
    command: String,
    command_key: String,
    key: String,
}

#[derive(Clone, Copy)]
pub enum Which {
    Pre,
    Post,
}

/// Runs a hook on stdin. Prints its answer, if any, and always returns 0.
#[must_use]
pub fn main(which: Which) -> i32 {
    std::panic::set_hook(Box::new(|_| {}));
    // A thread that fails to start is no reason to fail the hook.
    let _ = std::thread::Builder::new().spawn(watchdog);
    let _ = std::panic::catch_unwind(|| {
        let Some(input) = read_input() else { return };
        let Some(store) = Store::from_env() else {
            return;
        };
        match which {
            Which::Post => post(&input, &store, time::now()),
            Which::Pre => {
                let Ok(exe) = std::env::current_exe() else {
                    return;
                };
                let Some(exe) = exe.to_str() else { return };
                if let Some(out) = pre(&input, &store, exe, battery::low) {
                    let mut stdout = std::io::stdout().lock();
                    let _ = stdout.write_all(out.as_bytes());
                    let _ = stdout.flush();
                }
            }
        }
    });
    0
}

/// Ends the hook at its deadline: no output, exit 0. Stdin left open, a
/// stuck lock or a stuck `pmset` can then never block the command.
#[expect(clippy::exit, reason = "the watchdog must end the whole process")]
fn watchdog() {
    std::thread::sleep(DEADLINE);
    std::process::exit(0);
}

fn read_input() -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    std::io::stdin()
        .take(MAX_INPUT + 1)
        .read_to_end(&mut buf)
        .ok()?;
    (buf.len() as u64 <= MAX_INPUT).then_some(buf)
}

fn parse(input: &[u8]) -> Option<Call> {
    let payload: Payload = serde_json::from_slice(input).ok()?;
    if payload.tool_name != "Bash" {
        return None;
    }
    let command = payload.tool_input.get("command")?.as_str()?.to_string();
    let command_key = key::command_key(&command)?;
    if is_wrapped(&command) {
        return None;
    }
    let cwd = cd_folder(&command).or_else(|| payload.cwd.as_deref().map(PathBuf::from));
    let project = cwd.as_deref().and_then(project::project);
    let key = project::full_key(project.as_deref(), &command_key);
    Some(Call {
        payload,
        command,
        command_key,
        key,
    })
}

/// The folder of a first part that is exactly `cd <dir>`, when `<dir>` is a
/// plain full path, `~` or `~/…`. `PreToolUse` gets the `cwd` from before
/// the command's own `cd`, and `PostToolUse` the one after it. This folder
/// is the same for both.
fn cd_folder(cmd: &str) -> Option<PathBuf> {
    let toks = shell::lex(cmd)?;
    let (Some(Tok::Word(cd)), Some(Tok::Word(dir)), None | Some(Tok::Sep)) =
        (toks.first(), toks.get(1), toks.get(2))
    else {
        return None;
    };
    let plain = |w: &shell::Word| {
        w.is_plain() && cmd.get(w.start..).is_some_and(|r| r.starts_with(&w.text))
    };
    if cd.text != "cd" || !plain(cd) || !plain(dir) {
        return None;
    }
    let dir = dir.text.as_str();
    if dir.starts_with('/') {
        return Some(PathBuf::from(dir));
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let folder = match dir.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if dir == "~" => home,
        None => return None,
    };
    folder.is_absolute().then_some(folder)
}

/// The command already runs through longrun.
fn is_wrapped(cmd: &str) -> bool {
    let first = shell::lex(cmd).and_then(|t| t.into_iter().next());
    matches!(first, Some(Tok::Word(w)) if w.text.rsplit('/').next() == Some("longrun"))
}

/// Seconds from milliseconds, rounded down. Bad numbers give 0.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the cast saturates: NaN and negative give 0"
)]
fn secs_of(ms: f64) -> u64 {
    (ms / 1000.0) as u64
}

/// `Exit code 3\n…` gives 3.
fn exit_code(error: &str) -> Option<i32> {
    let rest = error.strip_prefix("Exit code ")?;
    rest.split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

/// The pre hook (plan 3.1). Returns the answer to print, if any.
/// `low_battery` is called only for a long kind.
pub fn pre(
    input: &[u8],
    store: &Store,
    exe: &str,
    low_battery: impl FnOnce() -> Option<u8>,
) -> Option<String> {
    let call = parse(input)?;
    if call.payload.hook_event_name != "PreToolUse" {
        return None;
    }
    let history = store.read();
    let runs = history
        .kinds
        .get(&call.key)
        .map_or(&[][..], |k| k.runs.as_slice());
    let verdict = rules::judge(runs, &call.command_key);
    // A shorter `timeout` of the command's own still holds after the drop.
    let (rest, timeout) = key::split_wrapper_prefix(&call.command);
    let verdict = timeout.map_or(verdict, |t| verdict.capped(t));
    let exe = if exe
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(&c))
    {
        exe.to_string()
    } else {
        shell::quote(exe)
    };
    let key = shell::quote(&call.key);
    let (command, note) = if let Some(limit) = verdict.limit() {
        let low = low_battery();
        let awake = if rules::keep_awake(&verdict, low.is_some()) {
            " --awake"
        } else {
            ""
        };
        let rest = shell::quote(rest);
        let command = format!("{exe} run --key {key} --limit {limit}{awake} -- {rest}");
        (command, note::long(&call.key, &verdict, low)?)
    } else if call.payload.tool_input.get("run_in_background") == Some(&Value::Bool(true)) {
        let command = format!(
            "{exe} run --key {key} --watch-only -- {}",
            shell::quote(&call.command)
        );
        (command, note::WATCH.to_string())
    } else {
        return None;
    };
    let mut input = call.payload.tool_input;
    input.insert("command".into(), Value::String(command));
    input.insert("run_in_background".into(), Value::Bool(true));
    let out = serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "updatedInput": input,
            "additionalContext": note,
        }
    });
    Some(out.to_string())
}

/// The post hook (plan 3.3): records how a foreground call ended.
pub fn post(input: &[u8], store: &Store, now: i64) {
    let Some(call) = parse(input) else { return };
    let Some(run) = post_run(&call.payload, now) else {
        return;
    };
    let _ = store.record(&call.key, &call.command_key, run, now, LOCK_WAIT);
}

fn post_run(p: &Payload, now: i64) -> Option<Run> {
    let failure = match p.hook_event_name.as_str() {
        "PostToolUse" => false,
        "PostToolUseFailure" => true,
        _ => return None,
    };
    let resp = p.tool_response.as_ref();
    let (secs, end, code) = if let Some(ms) = resp.and_then(|r| r.timed_out_after_ms) {
        (secs_of(ms), End::TimeoutPassed, None)
    } else if resp.is_some_and(|r| r.background_task_id.is_some()) {
        // Started in the background by the model: its end can't be seen.
        return None;
    } else {
        let secs = secs_of(p.duration_ms?);
        if resp.and_then(|r| r.interrupted) == Some(true) || p.is_interrupt == Some(true) {
            (secs, End::Stopped, None)
        } else if failure {
            (secs, End::Exit, p.error.as_deref().and_then(exit_code))
        } else {
            (secs, End::Exit, Some(0))
        }
    };
    let start = now.saturating_sub(i64::try_from(secs).unwrap_or(i64::MAX));
    Some(Run {
        start: time::format(start),
        secs,
        end,
        code,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::{TestDir, nasty};
    use proptest::prelude::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    /// A test folder with a git project, a state folder, and a stand-in for
    /// the longrun binary that prints its arguments, each ended by NUL.
    struct Setup {
        t: TestDir,
        store: Store,
        dump: String,
    }

    /// Written once: macOS checks a new executable before its first run,
    /// which is slow.
    fn dump() -> String {
        static DUMP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        DUMP.get_or_init(|| {
            let tmp = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-tmp");
            // The folders of earlier runs go.
            for old in std::fs::read_dir(&tmp).into_iter().flatten().flatten() {
                if old.file_name().to_string_lossy().starts_with("dump-") {
                    let _ = std::fs::remove_dir_all(old.path());
                }
            }
            let dir = tmp.join(format!("dump-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let dump = dir.join("dump");
            std::fs::write(&dump, "#!/bin/sh\nprintf '%s\\0' \"$@\"\n").unwrap();
            std::fs::set_permissions(&dump, std::fs::Permissions::from_mode(0o755)).unwrap();
            dump.to_str().unwrap().to_string()
        })
        .clone()
    }

    fn setup(name: &str) -> Setup {
        let t = TestDir::new(name);
        std::fs::create_dir_all(t.path("proj/.git")).unwrap();
        let store = Store::new(t.path("state"));
        Setup {
            t,
            store,
            dump: dump(),
        }
    }

    impl Setup {
        fn payload(&self, input: &Value) -> Vec<u8> {
            json!({
                "hook_event_name": "PreToolUse",
                "tool_name": "Bash",
                "cwd": self.t.path("proj/sub"),
                "tool_input": input,
            })
            .to_string()
            .into_bytes()
        }

        fn long_kind(&self, key: &str) {
            let run = Run {
                start: time::format(time::now()),
                secs: 900,
                end: End::Exit,
                code: Some(0),
            };
            self.store
                .record(key, project::command_part(key), run, time::now(), LOCK_WAIT)
                .unwrap();
        }

        /// The hook's answer, and the arguments its command gives longrun.
        fn pre(&self, input: &Value, low: Option<u8>) -> (Value, Vec<String>) {
            let out = pre(&self.payload(input), &self.store, &self.dump, || low).unwrap();
            let out: Value = serde_json::from_str(&out).unwrap();
            let cmd = out["hookSpecificOutput"]["updatedInput"]["command"]
                .as_str()
                .unwrap();
            let run = std::process::Command::new("/bin/zsh")
                .arg("-c")
                .arg(cmd)
                .output()
                .unwrap();
            assert!(run.status.success());
            let args = String::from_utf8(run.stdout).unwrap();
            let args = args.split_terminator('\0').map(String::from).collect();
            (out["hookSpecificOutput"].clone(), args)
        }
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn long_kind_is_wrapped_and_moved_to_the_background() {
        let s = setup("pre-long");
        s.long_kind("proj: yarn check");
        let input =
            json!({"command": "yarn check 2>&1 | tail -40", "description": "d", "timeout": 5});
        let (out, args) = s.pre(&input, None);
        assert_eq!(
            args,
            strings(&[
                "run",
                "--key",
                "proj: yarn check",
                "--limit",
                "2700",
                "--awake",
                "--",
                "yarn check 2>&1 | tail -40",
            ])
        );
        assert_eq!(out["hookEventName"], "PreToolUse");
        let input = &out["updatedInput"];
        assert_eq!(input["run_in_background"], true);
        assert_eq!(
            (input["description"].clone(), input["timeout"].clone()),
            (json!("d"), json!(5))
        );
        assert!(
            out["additionalContext"]
                .as_str()
                .unwrap()
                .contains("45 min limit and keep-awake")
        );
        assert_eq!(out.get("permissionDecision"), None);
    }

    #[test]
    fn low_battery_drops_keep_awake() {
        let s = setup("pre-battery");
        let (out, args) = s.pre(&json!({"command": "eas build --platform ios"}), Some(14));
        assert_eq!(
            args,
            strings(&[
                "run",
                "--key",
                "proj: eas build --platform",
                "--limit",
                "7200",
                "--",
                "eas build --platform ios"
            ])
        );
        let note = out["additionalContext"].as_str().unwrap();
        assert!(note.contains("no keep-awake (battery at 14%)"), "{note}");
    }

    #[test]
    fn caffeinate_and_timeout_prefixes_are_dropped() {
        let s = setup("pre-prefix");
        let cmd = "caffeinate -i timeout 7200 eas build --platform ios";
        let (_, args) = s.pre(&json!({"command": cmd}), None);
        assert_eq!(args.last().unwrap(), "eas build --platform ios");
        assert_eq!(args[2], "proj: eas build --platform");
    }

    #[test]
    fn background_command_of_a_short_kind_is_watched() {
        let s = setup("pre-watch");
        let cmd = "caffeinate -i yarn start";
        let battery = || -> Option<u8> { panic!("the battery is only checked for long kinds") };
        let out = pre(
            &s.payload(&json!({"command": cmd, "run_in_background": true})),
            &s.store,
            &s.dump,
            battery,
        )
        .unwrap();
        let out: Value = serde_json::from_str(&out).unwrap();
        let (_, args) = s.pre(&json!({"command": cmd, "run_in_background": true}), None);
        // Watch-only keeps the command whole: no limit and no keep-awake of its own.
        assert_eq!(
            args,
            strings(&[
                "run",
                "--key",
                "proj: yarn start",
                "--watch-only",
                "--",
                cmd
            ])
        );
        assert_eq!(out["hookSpecificOutput"]["additionalContext"], note::WATCH);
    }

    #[test]
    fn foreground_command_of_a_short_kind_is_left_alone() {
        let s = setup("pre-short");
        let battery = || -> Option<u8> { panic!("the battery is only checked for long kinds") };
        for input in [
            json!({"command": "make"}),
            json!({"command": "echo hi", "run_in_background": true}),
        ] {
            assert_eq!(pre(&s.payload(&input), &s.store, &s.dump, battery), None);
        }
    }

    #[test]
    fn already_wrapped_or_odd_input_is_left_alone() {
        let s = setup("pre-odd");
        s.long_kind("proj: make");
        for cmd in [
            format!(
                "{} run --key 'proj: make' --limit 600 -- make",
                s.dump.replace("dump", "longrun")
            ),
            "/usr/local/bin/longrun run --key k --watch-only -- make".to_string(),
            "make\0".to_string(),
            format!("make {}", "x".repeat(70_000)),
        ] {
            // In the background: else a new kind would be left alone anyway.
            assert_eq!(
                pre(
                    &s.payload(&json!({"command": cmd, "run_in_background": true})),
                    &s.store,
                    &s.dump,
                    || None
                ),
                None,
                "{cmd:.40}"
            );
        }
        assert_eq!(pre(b"{", &s.store, &s.dump, || None), None);
        let other_event = json!({"hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_input": {"command": "make"}});
        assert_eq!(
            pre(
                other_event.to_string().as_bytes(),
                &s.store,
                &s.dump,
                || None
            ),
            None
        );
    }

    #[test]
    fn exe_path_with_odd_characters_is_quoted() {
        let s = setup("pre-exe");
        let odd = s.t.path("my bin's/longrun dump");
        std::fs::create_dir_all(odd.parent().unwrap()).unwrap();
        std::fs::copy(&s.dump, &odd).unwrap();
        let out = pre(
            &s.payload(&json!({"command": "eas build"})),
            &s.store,
            odd.to_str().unwrap(),
            || None,
        )
        .unwrap();
        let out: Value = serde_json::from_str(&out).unwrap();
        let cmd = out["hookSpecificOutput"]["updatedInput"]["command"]
            .as_str()
            .unwrap();
        let run = std::process::Command::new("/bin/zsh")
            .arg("-c")
            .arg(cmd)
            .output()
            .unwrap();
        assert!(
            String::from_utf8(run.stdout)
                .unwrap()
                .starts_with("run\0--key\0proj: eas build\0")
        );
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(300))]

        /// Plan F2: the rewrite may only add the longrun prefix and drop a
        /// leading caffeinate or timeout prefix. Checked through real zsh.
        #[test]
        fn rewrite_keeps_the_command(
            head in prop::sample::select(vec!["", "caffeinate -i ", "timeout 60 ", "timeout 5 caffeinate -i "]),
            body in nasty(30),
        ) {
            let s = setup("pre-fuzz");
            let cmd = format!("{head}tool {body}");
            let Some(command_key) = key::command_key(&cmd) else { return Ok(()) };
            let full = project::full_key(Some("proj"), &command_key);
            s.long_kind(&full);
            let (out, args) = s.pre(&json!({"command": cmd, "description": body}), None);
            // The command's own shorter timeout holds.
            let limit = match head {
                "timeout 60 " => "60",
                "timeout 5 caffeinate -i " => "5",
                _ => "2700",
            };
            let want = strings(&["run", "--key", &full, "--limit", limit, "--awake", "--", key::drop_wrapper_prefix(&cmd)]);
            prop_assert_eq!(args, want);
            prop_assert!(cmd.ends_with(key::drop_wrapper_prefix(&cmd)));
            prop_assert_eq!(&out["updatedInput"]["description"], &json!(body));
        }
    }
}
