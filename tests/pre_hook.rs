//! The pre hook (plan 3.1), run as the real binary with the captured payloads.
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

/// The answer's `hookSpecificOutput`.
fn answer(out: &str) -> Value {
    let v: Value = serde_json::from_str(out).unwrap();
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
    v["hookSpecificOutput"].clone()
}

/// Checks a long-kind note. The battery is real here, so it may say either.
fn check_long(out: &Value, limit: &str, key: &str, rest: &str) {
    let cmd = out["updatedInput"]["command"].as_str().unwrap();
    let note = out["additionalContext"].as_str().unwrap();
    let awake = note.contains(" and keep-awake.");
    assert!(
        awake || note.contains(" and no keep-awake (battery at "),
        "{note}"
    );
    let flag = if awake { " --awake" } else { "" };
    assert_eq!(
        cmd,
        format!("{BIN} run --key '{key}' --limit {limit}{flag} -- '{rest}'")
    );
    assert_eq!(out["updatedInput"]["run_in_background"], true);
}

#[test]
fn foreground_echo_is_left_alone() {
    let e = Env::new("pre-echo");
    assert_eq!(e.hook("pre", &e.payload(0)), (String::new(), 0));
}

#[test]
fn background_command_of_a_new_kind_runs_watch_only() {
    let e = Env::new("pre-watch");
    let (out, code) = e.hook("pre", &e.payload(8));
    assert_eq!(code, 0);
    let out = answer(&out);
    assert_eq!(
        out["updatedInput"],
        json!({
            "command": format!("{BIN} run --key 'proj: sleep' --watch-only -- 'sleep 3; echo BG-SELF; exit 4'"),
            "description": "Sleep 3s then echo BG-SELF and exit 4 in background",
            "run_in_background": true,
        })
    );
    assert_eq!(
        out["additionalContext"],
        "longrun: watching this background command to learn how long this kind takes. No limit."
    );
}

#[test]
fn foreground_command_of_a_new_kind_is_left_alone() {
    let e = Env::new("pre-new");
    assert_eq!(e.hook("pre", &e.payload(12)), (String::new(), 0));
}

#[test]
fn measured_long_kind() {
    let e = Env::new("pre-measured");
    e.write_kinds(&history("proj: yarn check", &[(900, "exit")]));
    let p = with(e.payload(0), |p| {
        p["tool_input"]["command"] = json!("yarn check 2>&1 | tail -40");
    });
    let out = answer(&e.hook("pre", &p).0);
    check_long(
        &out,
        "2700",
        "proj: yarn check",
        "yarn check 2>&1 | tail -40",
    );
    let note = out["additionalContext"].as_str().unwrap();
    assert!(note.starts_with("longrun: moved to the background with a 45 min limit and "));
    assert!(note.ends_with(
        "This kind (proj: yarn check) took up to 15 min in its last runs. You will be woken when it ends."
    ));
}

#[test]
fn seeded_kind_drops_the_old_prefix() {
    let e = Env::new("pre-seed");
    let p = with(e.payload(0), |p| {
        p["tool_input"]["command"] = json!("caffeinate -i timeout 7200 eas build --platform ios");
    });
    let out = answer(&e.hook("pre", &p).0);
    check_long(
        &out,
        "7200",
        "proj: eas build --platform",
        "eas build --platform ios",
    );
    assert!(
        out["additionalContext"]
            .as_str()
            .unwrap()
            .contains("2 h starting limit")
    );
}

#[test]
fn own_shorter_timeout_caps_the_limit() {
    let e = Env::new("pre-own-timeout");
    for (cmd, key, runs, limit, rest, words) in [
        (
            "timeout 60 ./x.sh",
            "proj: x.sh",
            &[(60, "exit")][..],
            "60",
            "./x.sh",
            "a 1 min limit",
        ),
        (
            "timeout 10m make",
            "proj: make",
            &[(900, "exit")],
            "600",
            "make",
            "a 10 min limit",
        ),
        (
            "caffeinate -i timeout 7200 eas build --platform ios",
            "proj: eas build --platform",
            &[],
            "7200",
            "eas build --platform ios",
            "a 2 h starting limit",
        ),
        // `timeout 0` means no timeout: the learned limit holds.
        (
            "timeout 0 make",
            "proj: make",
            &[(900, "exit")],
            "2700",
            "make",
            "a 45 min limit",
        ),
    ] {
        e.write_kinds(&history(key, runs));
        let p = with(e.payload(0), |p| p["tool_input"]["command"] = json!(cmd));
        let out = answer(&e.hook("pre", &p).0);
        check_long(&out, limit, key, rest);
        let note = out["additionalContext"].as_str().unwrap();
        assert!(note.contains(words), "{cmd}: {note}");
    }
}

#[test]
fn unmeasured_kind_gets_the_cap_and_keeps_other_fields() {
    let e = Env::new("pre-cap");
    e.write_kinds(&history("proj: sleep", &[(120, "timeout_passed")]));
    let out = answer(&e.hook("pre", &e.payload(12)).0);
    check_long(&out, "14400", "proj: sleep", "sleep 6; echo AUTO-MOVED");
    assert_eq!(out["updatedInput"]["timeout"], 2000);
    assert_eq!(
        out["updatedInput"]["description"],
        "Sleep 6s then echo AUTO-MOVED in foreground"
    );
    assert!(
        out["additionalContext"]
            .as_str()
            .unwrap()
            .contains("No run of this kind (proj: sleep) has been measured")
    );
}

/// The key in the pre hook's answer, run with this `HOME`.
fn key_with_home(e: &Env, home: &std::path::Path, cwd: &std::path::Path, cmd: &str) -> String {
    let p = with(e.payload(0), |p| {
        p["cwd"] = json!(cwd);
        p["tool_input"]["command"] = json!(cmd);
    });
    let mut child = e
        .cmd()
        .env("HOME", home)
        .args(["hook", "pre"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), p.to_string().as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let cmd = answer(&String::from_utf8(out.stdout).unwrap())["updatedInput"]["command"]
        .as_str()
        .unwrap()
        .to_string();
    let rest = cmd.split_once(" --key '").unwrap().1;
    rest.split_once('\'').unwrap().0.to_string()
}

#[test]
fn leading_cd_with_a_tilde_names_the_project() {
    let e = Env::new("pre-cd-home");
    let other = e.root.join("other");
    std::fs::create_dir_all(other.join(".git")).unwrap();
    // `~` and `~/…` are the home folder.
    assert_eq!(
        key_with_home(&e, &e.root, &other, "cd ~/proj && yarn check"),
        "proj: yarn check"
    );
    assert_eq!(
        key_with_home(&e, &e.cwd(), &other, "cd ~ && yarn check"),
        "proj: yarn check"
    );
    // Not a plain full path: the payload's cwd counts.
    for cmd in [
        "cd \"$X\" && yarn check",
        "cd proj && yarn check",
        "cd ~other && yarn check",
        "(cd ~/proj && yarn check)",
        "cd -P ~/proj && yarn check",
    ] {
        assert_eq!(
            key_with_home(&e, &e.root, &other, cmd),
            "other: yarn check",
            "{cmd}"
        );
    }
}

#[test]
fn kind_that_got_fast_comes_off_the_list() {
    let e = Env::new("pre-fast");
    e.write_kinds(&history("proj: yarn check", &[(5, "exit")]));
    let p = with(e.payload(0), |p| {
        p["tool_input"]["command"] = json!("yarn check");
    });
    assert_eq!(e.hook("pre", &p), (String::new(), 0));
}

#[test]
fn already_wrapped_is_left_alone() {
    let e = Env::new("pre-wrapped");
    let p = with(e.payload(0), |p| {
        p["tool_input"]["command"] = json!(format!(
            "{BIN} run --key 'proj: eas build' --limit 7200 -- 'eas build'"
        ));
        // Else a background command of a new kind would run watch-only.
        p["tool_input"]["run_in_background"] = json!(true);
    });
    assert_eq!(e.hook("pre", &p), (String::new(), 0));
}

#[test]
fn bad_input_prints_nothing() {
    let e = Env::new("pre-bad");
    for input in [
        &b""[..],
        b"{",
        b"null",
        b"[]",
        b"{\"tool_name\":\"Bash\"}",
        b"\xff",
    ] {
        assert_eq!(e.hook_raw("pre", input), (String::new(), 0));
    }
    let nul = with(e.payload(0), |p| {
        p["tool_input"]["command"] = json!("eas build\u{0}; rm x");
    });
    assert_eq!(e.hook("pre", &nul), (String::new(), 0));
    let post = e.payload(13);
    assert_eq!(e.hook("pre", &post), (String::new(), 0));
    // A broken history file only changes the limit: here, back to the seed.
    std::fs::create_dir_all(e.state()).unwrap();
    std::fs::write(e.state().join("kinds.json"), "{broken").unwrap();
    let p = with(e.payload(0), |p| {
        p["tool_input"]["command"] = json!("yarn check");
    });
    check_long(
        &answer(&e.hook("pre", &p).0),
        "3600",
        "proj: yarn check",
        "yarn check",
    );
}
