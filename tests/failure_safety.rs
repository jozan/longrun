//! Failure safety (plan 4.9): a hook prints nothing and exits 0 on any
//! error, and never hangs past its 5 s timeout.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test code: a panic is a failed test"
)]

mod common;
use common::*;
use serde_json::{Value, json};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn long_post(e: &Env) -> Value {
    let mut p = e.payload(1);
    p["tool_input"]["command"] = json!("yarn check");
    p["duration_ms"] = json!(90_000);
    p
}

fn long_pre(e: &Env) -> Value {
    let mut p = e.payload(0);
    p["tool_input"]["command"] = json!("yarn check");
    p
}

#[test]
fn unusable_state_folder() {
    let e = Env::new("safe-state");
    std::fs::write(e.state(), "a file").unwrap();
    assert_eq!(e.hook("post", &long_post(&e)), (String::new(), 0));
    // The pre hook still works from the seed.
    assert!(e.hook("pre", &long_pre(&e)).0.contains("starting limit"));
}

#[test]
fn no_home_and_no_state_dir() {
    let e = Env::new("safe-home");
    for (key, value) in [
        ("LONGRUN_STATE_DIR", None),
        ("LONGRUN_STATE_DIR", Some("relative/dir")),
    ] {
        for which in ["pre", "post"] {
            let mut c = Command::new(BIN);
            c.args(["hook", which])
                .env_remove("HOME")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            match value {
                Some(v) => c.env(key, v),
                None => c.env_remove(key),
            };
            let mut child = c.spawn().unwrap();
            let input = if which == "pre" {
                long_pre(&e)
            } else {
                long_post(&e)
            };
            std::io::Write::write_all(
                &mut child.stdin.take().unwrap(),
                input.to_string().as_bytes(),
            )
            .unwrap();
            let out = child.wait_with_output().unwrap();
            assert_eq!(
                (out.stdout.len(), out.stderr.len(), out.status.code()),
                (0, 0, Some(0)),
                "{which} {value:?}"
            );
        }
    }
}

#[test]
fn held_lock_does_not_hang_the_post_hook() {
    let e = Env::new("safe-lock");
    e.write_kinds(&history("proj: yarn check", &[(100, "exit")]));
    let lock = std::fs::File::create(e.state().join("kinds.lock")).unwrap();
    lock.lock().unwrap();
    let t0 = Instant::now();
    assert_eq!(e.hook("post", &long_post(&e)), (String::new(), 0));
    assert!(
        t0.elapsed() < Duration::from_secs(4),
        "took {:?}",
        t0.elapsed()
    );
}

#[test]
fn open_stdin_does_not_hang_a_hook() {
    let e = Env::new("safe-stdin");
    for which in ["pre", "post"] {
        let t0 = Instant::now();
        let mut child = e
            .cmd()
            .args(["hook", which])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap(); // kept open, never written
        let out = child.wait_with_output().unwrap();
        drop(stdin);
        assert!(
            t0.elapsed() < Duration::from_millis(4800),
            "{which} took {:?}",
            t0.elapsed()
        );
        assert_eq!(
            (out.stdout.len(), out.stderr.len(), out.status.code()),
            (0, 0, Some(0)),
            "{which}"
        );
    }
}

#[test]
fn huge_history_file_reads_as_empty() {
    let e = Env::new("safe-huge");
    std::fs::create_dir_all(e.state()).unwrap();
    let mut text = history("proj: yarn check", &[(5, "exit")]).to_string();
    text.push_str(&" ".repeat(9 << 20));
    std::fs::write(e.state().join("kinds.json"), text).unwrap();
    // Read as empty: the seed applies, not the fast run in the file.
    assert!(e.hook("pre", &long_pre(&e)).0.contains("starting limit"));
}

#[test]
fn hand_edited_numbers_only_change_the_limit() {
    let e = Env::new("safe-numbers");
    for (secs, limit) in [
        (u64::MAX, "14400"),
        (0, ""),
        (1_000_000, "14400"),
        (200, "600"),
    ] {
        e.write_kinds(&history("proj: yarn check", &[(secs, "exit")]));
        let (out, code) = e.hook("pre", &long_pre(&e));
        assert_eq!(code, 0);
        if limit.is_empty() {
            assert_eq!(out, "", "{secs}");
        } else {
            let v: Value = serde_json::from_str(&out).unwrap();
            let cmd = v["hookSpecificOutput"]["updatedInput"]["command"]
                .as_str()
                .unwrap();
            assert!(cmd.contains(&format!("--limit {limit} ")), "{secs}: {cmd}");
            assert!(cmd.ends_with(" -- 'yarn check'"), "{cmd}");
        }
    }
}

#[test]
fn broken_hook_entry_never_blocks() {
    // Exit 2 from a PreToolUse hook would block every Bash call.
    let e = Env::new("safe-args");
    let input = long_pre(&e).to_string();
    for args in [
        &["hook"][..],
        &["hook", "pre", "extra"],
        &["hook", "Pre"],
        &["hook", "post", "post"],
        &["hook", ""],
    ] {
        let mut child = e
            .cmd()
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = std::io::Write::write_all(&mut child.stdin.take().unwrap(), input.as_bytes());
        let out = child.wait_with_output().unwrap();
        assert_eq!(
            (out.stdout.len(), out.stderr.len(), out.status.code()),
            (0, 0, Some(0)),
            "{args:?}"
        );
    }
    // Other bad calls print usage and exit 1, never 2: a hook entry with
    // lost or merged args must not block the call either.
    for args in [&[][..], &["hook pre"], &["bogus"], &["list", "x"]] {
        let out = e.cmd().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).starts_with("usage:"),
            "{args:?}"
        );
    }
}

#[test]
fn failed_watchdog_start_does_not_fail_the_hook() {
    // A stack this big makes every new thread fail to start.
    let e = Env::new("safe-thread");
    for which in ["pre", "post"] {
        let mut child = e
            .cmd()
            .env("RUST_MIN_STACK", (1u64 << 50).to_string())
            .args(["hook", which])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = if which == "pre" {
            long_pre(&e)
        } else {
            long_post(&e)
        };
        std::io::Write::write_all(
            &mut child.stdin.take().unwrap(),
            input.to_string().as_bytes(),
        )
        .unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(
            (out.stderr.len(), out.status.code()),
            (0, Some(0)),
            "{which}"
        );
    }
    // The post hook still recorded its run.
    assert_eq!(
        e.kinds()["kinds"]["proj: yarn check"]["runs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}
