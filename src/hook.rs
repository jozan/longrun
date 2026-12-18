//! The hooks (plan 3.1 and 3.3). On any error they print nothing and exit 0
//! (plan 4.9), so the command runs as Claude wrote it.

use std::io::Read;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::history::{End, Run, Store};
use crate::shell::{self, Tok};
use crate::{key, project, time};

/// Bigger payloads are ignored.
const MAX_INPUT: u64 = 16 << 20;
/// The longest wait for the history lock. The hook timeout is 5 s.
const LOCK_WAIT: Duration = Duration::from_secs(2);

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
    let _ = std::panic::catch_unwind(|| {
        let Some(input) = read_input() else { return };
        let Some(store) = Store::from_env() else {
            return;
        };
        match which {
            Which::Post => post(&input, &store, time::now()),
            Which::Pre => {}
        }
    });
    0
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
    let project = payload
        .cwd
        .as_deref()
        .and_then(|c| project::project(Path::new(c)));
    let key = project::full_key(project.as_deref(), &command_key);
    Some(Call { payload, key })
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

/// The post hook (plan 3.3): records how a foreground call ended.
pub fn post(input: &[u8], store: &Store, now: i64) {
    let Some(call) = parse(input) else { return };
    let Some(run) = post_run(&call.payload, now) else {
        return;
    };
    let _ = store.record(&call.key, run, now, LOCK_WAIT);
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
