//! `longrun list`.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test code: a panic is a failed test"
)]

mod common;
use common::*;
use serde_json::json;

fn list(e: &Env) -> String {
    let out = e.run(&["list"]);
    assert!(out.status.success());
    assert_eq!(out.stderr.len(), 0);
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn empty() {
    let e = Env::new("list-empty");
    let path = e.state().join("kinds.json");
    assert_eq!(list(&e), format!("No kinds yet in {}.\n", path.display()));
}

#[test]
fn kinds_with_their_verdict_and_runs() {
    let e = Env::new("list-kinds");
    let run = |secs: u64, end: &str, code: Option<i32>| {
        let mut r = json!({"start": "2026-12-18T09:00:00Z", "secs": secs, "end": end});
        if let Some(c) = code {
            r["code"] = json!(c);
        }
        r
    };
    let kind =
        |runs: Vec<serde_json::Value>| json!({"last_seen": "2099-01-01T00:00:00Z", "runs": runs});
    e.write_kinds(&json!({
        "version": 1,
        "kinds": {
            "proj: yarn check": kind(vec![run(900, "exit", Some(0)), run(420, "exit", Some(0))]),
            "proj: make": kind(vec![run(5, "exit", Some(2)), run(3, "exit", None)]),
            "proj: eas build --platform": kind(vec![run(100, "stopped", None)]),
            "proj: sleep": kind(vec![run(120, "timeout_passed", None), run(14_400, "cut_off", None)]),
            "odd\u{1b}[31m: x": kind(vec![]),
        }
    }));
    let path = e.state().join("kinds.json");
    assert_eq!(
        list(&e),
        format!(
            "5 kinds in {}\n\n\
             odd?[31m: x\n  not long\n  no runs\n\n\
             proj: eas build --platform\n  long: 2 h starting limit from the seed\n  runs, newest first: 2 min stopped\n\n\
             proj: make\n  not long\n  runs, newest first: 3 s exit, 5 s exit 2\n\n\
             proj: sleep\n  long: 4 h limit, not measured to its end yet\n  runs, newest first: 4 h cut off, 2 min passed the timeout\n\n\
             proj: yarn check\n  long: 45 min limit, slowest 15 min\n  runs, newest first: 7 min exit 0, 15 min exit 0\n",
            path.display()
        )
    );
}

#[test]
fn closed_pipe_is_fine() {
    let e = Env::new("list-pipe");
    e.write_kinds(&history("proj: make", &[(100, "exit")]));
    let out = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("'{BIN}' list | head -c 1 >/dev/null"))
        .env("LONGRUN_STATE_DIR", e.state())
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
}
