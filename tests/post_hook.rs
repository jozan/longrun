//! The post hooks (plan 3.3), run as the real binary.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test code: a panic is a failed test"
)]

mod common;
use common::*;
use serde_json::{Value, json};

fn with(mut p: Value, f: impl FnOnce(&mut Value)) -> Value {
    f(&mut p);
    p
}

fn runs(e: &Env, key: &str) -> Vec<Value> {
    e.kinds()["kinds"][key]["runs"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

#[test]
fn foreground_ok_is_recorded() {
    let e = Env::new("post-ok");
    let p = with(e.payload(1), |p| {
        p["tool_input"]["command"] = json!("yarn check 2>&1 | tail -40");
        p["duration_ms"] = json!(61_500);
    });
    assert_eq!(e.hook("post", &p), (String::new(), 0));
    let r = runs(&e, "proj: yarn check");
    assert_eq!(r.len(), 1);
    assert_eq!(r[0]["secs"], 61);
    assert_eq!(r[0]["end"], "exit");
    assert_eq!(r[0]["code"], 0);
}

#[test]
fn short_run_of_new_kind_is_not_stored() {
    let e = Env::new("post-short");
    assert_eq!(e.hook("post", &e.payload(1)), (String::new(), 0));
    let p = with(e.payload(1), |p| p["tool_input"]["command"] = json!("make"));
    assert_eq!(e.hook("post", &p), (String::new(), 0));
    assert_eq!(e.kinds(), Value::Null);
}

#[test]
fn foreground_failure_takes_the_exit_code_from_error() {
    let e = Env::new("post-fail");
    let p = with(e.payload(3), |p| {
        p["tool_input"]["command"] = json!("sleep 70; exit 3");
        p["duration_ms"] = json!(70_500);
    });
    assert_eq!(p["error"], "Exit code 3\nFG-FAIL");
    assert_eq!(e.hook("post", &p), (String::new(), 0));
    let p = with(p, |p| p["error"] = json!("Something else went wrong"));
    e.hook("post", &p);
    let r = runs(&e, "proj: sleep");
    assert_eq!(
        (r[0]["end"].clone(), r[0]["code"].clone()),
        (json!("exit"), json!(3))
    );
    assert_eq!(r[1]["end"], "exit");
    assert_eq!(r[1].get("code"), None);
}

#[test]
fn timeout_passed() {
    let e = Env::new("post-timeout");
    // The captured run: a 2 s Bash timeout. Too short for a new kind.
    let p = e.payload(13);
    assert_eq!(p["tool_response"]["timedOutAfterMs"], 2000);
    e.hook("post", &p);
    assert_eq!(e.kinds(), Value::Null);
    // The usual 2 min timeout.
    let p = with(p, |p| {
        p["tool_response"]["timedOutAfterMs"] = json!(120_000);
    });
    e.hook("post", &p);
    let r = runs(&e, "proj: sleep");
    assert_eq!(
        (r[0]["end"].clone(), r[0]["secs"].clone()),
        (json!("timeout_passed"), json!(120))
    );
}

#[test]
fn background_start_is_ignored() {
    let e = Env::new("post-bg");
    e.write_kinds(&history("proj: sleep", &[(100, "exit")]));
    let p = e.payload(9);
    assert!(p["tool_response"]["backgroundTaskId"].is_string());
    assert_eq!(e.hook("post", &p), (String::new(), 0));
    assert_eq!(runs(&e, "proj: sleep").len(), 1);
}

#[test]
fn wrapped_command_is_ignored() {
    let e = Env::new("post-wrapped");
    e.write_kinds(&history("proj: make", &[(100, "exit")]));
    for cmd in [
        format!("{BIN} run --key 'proj: make' --limit 600 --awake -- 'make'"),
        format!("'{BIN}' run --key 'proj: make' --watch-only -- 'make'"),
    ] {
        let p = with(e.payload(1), |p| {
            p["tool_input"]["command"] = json!(cmd);
            p["duration_ms"] = json!(70_000);
        });
        e.hook("post", &p);
    }
    assert_eq!(runs(&e, "proj: make").len(), 1);
    // No new kind for the wrapper command itself.
    assert_eq!(e.kinds()["kinds"].as_object().unwrap().len(), 1);
}

#[test]
fn interrupted_is_stopped() {
    let e = Env::new("post-stop");
    e.write_kinds(&history("proj: make", &[(100, "exit")]));
    let p = with(e.payload(1), |p| {
        p["tool_input"]["command"] = json!("make");
        p["tool_response"]["interrupted"] = json!(true);
        p["duration_ms"] = json!(5_000);
    });
    e.hook("post", &p);
    let p = with(e.payload(3), |p| {
        p["tool_input"]["command"] = json!("make");
        p["is_interrupt"] = json!(true);
        p["duration_ms"] = json!(7_000);
    });
    e.hook("post", &p);
    let r = runs(&e, "proj: make");
    assert_eq!(
        (r[1]["end"].clone(), r[1]["secs"].clone()),
        (json!("stopped"), json!(5))
    );
    assert_eq!(
        (r[2]["end"].clone(), r[2]["secs"].clone()),
        (json!("stopped"), json!(7))
    );
    // A stopped run of a new kind is not stored.
    let p = with(e.payload(1), |p| {
        p["tool_input"]["command"] = json!("yarn start");
        p["tool_response"]["interrupted"] = json!(true);
        p["duration_ms"] = json!(500_000);
    });
    e.hook("post", &p);
    assert!(e.kinds()["kinds"].get("proj: yarn start").is_none());
}

#[test]
fn seeded_kind_learns_that_it_is_short() {
    // yarn check is seeded as long. In a small repo it takes 5 s: once that
    // run is stored, the pre hook leaves the next call alone.
    let e = Env::new("post-seeded");
    let p = with(e.payload(1), |p| {
        p["tool_input"]["command"] = json!("yarn check");
        p["duration_ms"] = json!(5_000);
    });
    e.hook("post", &p);
    assert_eq!(runs(&e, "proj: yarn check").len(), 1);
    let pre = with(e.payload(0), |p| {
        p["tool_input"]["command"] = json!("yarn check");
    });
    assert_eq!(e.hook("pre", &pre), (String::new(), 0));
}

#[test]
fn leading_cd_to_a_full_path_gives_both_hooks_the_same_project() {
    // PreToolUse's cwd is the folder before the command's own `cd`,
    // PostToolUse's the folder after it.
    let e = Env::new("post-cd");
    let other = e.root.join("other");
    std::fs::create_dir_all(other.join(".git")).unwrap();
    let cmd = format!("cd {} && yarn check", e.cwd().display());
    let pre = with(e.payload(0), |p| {
        p["cwd"] = json!(other);
        p["tool_input"]["command"] = json!(cmd);
    });
    let (out, _) = e.hook("pre", &pre);
    let out: Value = serde_json::from_str(&out).unwrap();
    let wrapped = out["hookSpecificOutput"]["updatedInput"]["command"]
        .as_str()
        .unwrap();
    assert!(wrapped.contains(" --key 'proj: yarn check' "), "{wrapped}");
    let post = with(e.payload(1), |p| {
        p["tool_input"]["command"] = json!(cmd);
        p["duration_ms"] = json!(5_000);
    });
    e.hook("post", &post);
    assert_eq!(runs(&e, "proj: yarn check").len(), 1);
    assert_eq!(e.kinds()["kinds"].as_object().unwrap().len(), 1);
}

#[test]
fn outside_git_has_no_project() {
    let e = Env::new("post-nogit");
    let p = with(e.payload(1), |p| {
        p["cwd"] = json!("/");
        p["tool_input"]["command"] = json!("yarn check");
        p["duration_ms"] = json!(60_000);
    });
    e.hook("post", &p);
    assert_eq!(runs(&e, "yarn check").len(), 1);
}

#[test]
fn bad_input_prints_nothing_and_exits_0() {
    let e = Env::new("post-bad");
    let big = vec![b'x'; 20 << 20];
    let inputs: Vec<&[u8]> = vec![
        b"",
        b"not json",
        b"{}",
        b"[]",
        b"null",
        b"{\"tool_name\":\"Bash\",\"tool_input\":{\"command\":5}}",
        b"{\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"make\"},\"duration_ms\":\"x\"}",
        b"\xff\xfe",
        &big,
    ];
    for input in inputs {
        assert_eq!(e.hook_raw("post", input), (String::new(), 0));
    }
    // Another tool.
    let p = with(e.payload(1), |p| {
        p["tool_name"] = json!("Read");
        p["tool_input"]["command"] = json!("yarn check");
        p["duration_ms"] = json!(70_000);
    });
    assert_eq!(e.hook("post", &p), (String::new(), 0));
    assert_eq!(e.kinds(), Value::Null);
}

#[test]
fn twenty_writer_processes_at_once() {
    let e = Env::new("post-many");
    let children: Vec<_> = (0..20)
        .map(|i| {
            let p = with(e.payload(1), |p| {
                p["tool_input"]["command"] = json!(format!("tool{i} build"));
                p["duration_ms"] = json!(61_000);
            });
            let mut c = e
                .cmd()
                .args(["hook", "post"])
                .stdin(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let input = p.to_string();
            let mut stdin = c.stdin.take().unwrap();
            std::thread::spawn(move || {
                use std::io::Write;
                stdin.write_all(input.as_bytes()).unwrap();
            });
            c
        })
        .collect();
    for mut c in children {
        assert!(c.wait().unwrap().success());
    }
    let kinds = e.kinds()["kinds"].as_object().unwrap().clone();
    assert_eq!(kinds.len(), 20);
}
