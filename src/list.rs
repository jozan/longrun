//! `longrun list`: each kind, whether it is long, its limit and its last runs.

use std::fmt::Write as _;
use std::io::Write;
use std::path::Path;

use crate::history::{End, History, Run, Store};
use crate::note::duration;
use crate::rules::{self, Verdict};

/// Prints the list. Returns the exit code.
#[must_use]
pub fn main() -> i32 {
    let Some(store) = Store::from_env() else {
        let _ = writeln!(
            std::io::stderr(),
            "longrun: no state folder: HOME is not set"
        );
        return 1;
    };
    let text = render(&store.read(), &store.dir().join("kinds.json"));
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
    0
}

#[must_use]
pub fn render(history: &History, path: &Path) -> String {
    if history.kinds.is_empty() {
        return format!("No kinds yet in {}.\n", path.display());
    }
    let mut out = format!("{} kinds in {}\n", history.kinds.len(), path.display());
    for (key, kind) in &history.kinds {
        let command_key = key.split_once(": ").map_or(key.as_str(), |(_, c)| c);
        let verdict = match rules::judge(&kind.runs, command_key) {
            Verdict::Short => "not long".to_string(),
            Verdict::Measured { slowest, limit } => {
                format!(
                    "long: {} limit, slowest {}",
                    duration(limit),
                    duration(slowest)
                )
            }
            Verdict::Seed { limit } => {
                format!("long: {} starting limit from the seed", duration(limit))
            }
            Verdict::Unmeasured { limit } => {
                format!(
                    "long: {} limit, not measured to its end yet",
                    duration(limit)
                )
            }
        };
        let runs: Vec<String> = kind.runs.iter().rev().map(describe).collect();
        let runs = if runs.is_empty() {
            "no runs".to_string()
        } else {
            format!("runs, newest first: {}", runs.join(", "))
        };
        let _ = write!(out, "\n{}\n  {verdict}\n  {runs}\n", printable(key));
    }
    out
}

fn describe(run: &Run) -> String {
    let end = match (run.end, run.code) {
        (End::Exit, Some(code)) => format!("exit {code}"),
        (End::Exit, None) => "exit".to_string(),
        (End::CutOff, _) => "cut off".to_string(),
        (End::Stopped, _) => "stopped".to_string(),
        (End::TimeoutPassed, _) => "passed the timeout".to_string(),
    };
    format!("{} {end}", duration(run.secs))
}

/// A hand-edited file must not send control codes to the terminal.
fn printable(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}
