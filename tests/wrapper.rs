//! The wrapper (plan 3.2, 4.3 to 4.5), run as the real binary.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test code: a panic is a failed test"
)]

mod common;
use common::*;
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const KEY: &str = "proj: thing";

fn known(e: &Env) {
    e.write_kinds(&history(KEY, &[(100, "exit")]));
}

fn last_run(e: &Env) -> Value {
    e.kinds()["kinds"][KEY]["runs"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone()
}

/// How many runs the history has for `KEY`.
fn run_count(e: &Env) -> usize {
    e.kinds()["kinds"][KEY]["runs"]
        .as_array()
        .map_or(0, Vec::len)
}

fn spawn(e: &Env, mode: &[&str], cmd: &str) -> Child {
    e.cmd()
        .args(["run", "--key", KEY])
        .args(mode)
        .args(["--", cmd])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn alive(pid: &str) -> bool {
    Command::new("/bin/kill")
        .args(["-0", pid])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

/// Waits until a file has text in it, and returns the text.
fn wait_for(path: &std::path::Path) -> String {
    let t0 = Instant::now();
    loop {
        if let Ok(s) = std::fs::read_to_string(path)
            && s.ends_with('\n')
        {
            return s.trim().to_string();
        }
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "no {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn gone_soon(pid: &str) -> bool {
    let t0 = Instant::now();
    while alive(pid) {
        if t0.elapsed() > Duration::from_secs(2) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

#[test]
fn exit_code_passes_through_and_is_recorded() {
    let e = Env::new("wrap-exit");
    known(&e);
    let out = spawn(&e, &["--limit", "600"], "sleep 1; exit 3")
        .wait_with_output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert_eq!((out.stdout.len(), out.stderr.len()), (0, 0));
    assert_eq!(run_count(&e), 2);
    let r = last_run(&e);
    assert_eq!(
        (r["end"].clone(), r["code"].clone(), r["secs"].clone()),
        (json!("exit"), json!(3), json!(1))
    );
    for (i, code) in [0, 1, 42, 255].into_iter().enumerate() {
        let out = spawn(&e, &["--watch-only"], &format!("exit {code}"))
            .wait_with_output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code));
        assert_eq!(run_count(&e), 3 + i);
        assert_eq!(last_run(&e)["code"], code);
    }
}

#[test]
fn short_run_of_a_seeded_kind_is_recorded() {
    let e = Env::new("wrap-seeded");
    let out = e.run(&[
        "run",
        "--key",
        "proj: yarn check",
        "--limit",
        "3600",
        "--",
        "true",
    ]);
    assert!(out.status.success());
    let runs = e.kinds()["kinds"]["proj: yarn check"]["runs"].clone();
    assert_eq!(runs.as_array().unwrap().len(), 1);
    assert_eq!(runs[0]["end"], "exit");
}

#[test]
fn command_killed_by_a_signal_exits_128_plus_it() {
    let e = Env::new("wrap-selfkill");
    known(&e);
    let out = spawn(&e, &["--limit", "600"], "kill -USR1 $$")
        .wait_with_output()
        .unwrap();
    assert_eq!(out.status.code(), Some(128 + 30));
    assert_eq!(run_count(&e), 2);
    assert_eq!(last_run(&e)["code"], 158);
}

/// The pid of the first process named `name` below `pid`, waiting for it.
fn descendant(pid: u32, name: &str) -> String {
    let t0 = Instant::now();
    loop {
        let ps = Command::new("/bin/ps")
            .args(["-ax", "-o", "pid=,ppid=,comm="])
            .output()
            .unwrap();
        let ps = String::from_utf8_lossy(&ps.stdout);
        let rows: Vec<Vec<&str>> = ps.lines().map(|l| l.split_whitespace().collect()).collect();
        let mut family = vec![pid.to_string()];
        let mut i = 0;
        while let Some(p) = family.get(i).cloned() {
            for r in rows.iter().filter(|r| r.len() >= 3 && r[1] == p) {
                if r[2].rsplit('/').next() == Some(name) {
                    return r[0].to_string();
                }
                family.push(r[0].to_string());
            }
            i += 1;
        }
        assert!(t0.elapsed() < Duration::from_secs(5), "no {name}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn command_killed_from_outside_is_stopped() {
    for sig in ["TERM", "KILL"] {
        let e = Env::new(&format!("wrap-outside-{sig}"));
        known(&e);
        let child = spawn(&e, &["--watch-only"], "sleep 300");
        let sleep = descendant(child.id(), "sleep");
        let ok = Command::new("/bin/kill")
            .args([&format!("-{sig}"), &sleep])
            .status()
            .unwrap();
        assert!(ok.success());
        let out = child.wait_with_output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(if sig == "TERM" { 143 } else { 137 })
        );
        assert_eq!(run_count(&e), 2, "{sig}");
        assert_eq!(last_run(&e)["end"], "stopped", "{sig}");
        assert_eq!(last_run(&e).get("code"), None, "{sig}");
    }
    // zsh gives a child killed so the exit code 128 + the signal.
    let e = Env::new("wrap-outside-143");
    known(&e);
    let out = spawn(&e, &["--watch-only"], "exit 143")
        .wait_with_output()
        .unwrap();
    assert_eq!(out.status.code(), Some(143));
    assert_eq!(run_count(&e), 2);
    assert_eq!(last_run(&e)["end"], "stopped");
}

#[test]
fn limit_cuts_off_the_whole_group() {
    let e = Env::new("wrap-limit");
    known(&e);
    let pidfile = e.root.join("grandchild");
    let cmd = format!(
        "sh -c 'sleep 300' & echo $! > '{}'; sleep 300",
        pidfile.display()
    );
    let t0 = Instant::now();
    let out = spawn(&e, &["--limit", "2"], &cmd)
        .wait_with_output()
        .unwrap();
    assert!(
        t0.elapsed() < Duration::from_secs(5),
        "took {:?}",
        t0.elapsed()
    );
    assert_eq!(out.status.code(), Some(124));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "longrun: cut off at its 2 s limit (proj: thing).\n"
    );
    assert!(gone_soon(&wait_for(&pidfile)), "grandchild still runs");
    assert_eq!(run_count(&e), 2);
    let r = last_run(&e);
    assert_eq!(
        (r["end"].clone(), r["secs"].clone()),
        (json!("cut_off"), json!(2))
    );
}

#[test]
fn command_that_ignores_sigterm_gets_sigkill_10_s_later() {
    let e = Env::new("wrap-kill");
    known(&e);
    let t0 = Instant::now();
    let out = spawn(&e, &["--limit", "1"], "trap '' TERM; sleep 300")
        .wait_with_output()
        .unwrap();
    let took = t0.elapsed();
    assert!(
        took >= Duration::from_secs(10) && took < Duration::from_secs(14),
        "took {took:?}"
    );
    assert_eq!(out.status.code(), Some(124));
    assert_eq!(run_count(&e), 2);
    assert_eq!(last_run(&e)["end"], "cut_off");
}

#[test]
fn slow_history_lock_does_not_delay_sigkill() {
    // The 10 s before SIGKILL start at SIGTERM, not after the history wait.
    let e = Env::new("wrap-slowlock");
    known(&e);
    let lock = std::fs::File::create(e.state().join("kinds.lock")).unwrap();
    lock.lock().unwrap();
    let t0 = Instant::now();
    let out = spawn(&e, &["--limit", "1"], "trap '' TERM; sleep 300")
        .wait_with_output()
        .unwrap();
    let took = t0.elapsed();
    assert!(
        took >= Duration::from_secs(10) && took < Duration::from_secs(14),
        "took {took:?}"
    );
    assert_eq!(out.status.code(), Some(124));
    drop(lock);
}

#[test]
fn signals_stop_the_whole_group() {
    for (sig, num) in [("TERM", 15), ("INT", 2), ("HUP", 1)] {
        let e = Env::new(&format!("wrap-sig-{sig}"));
        known(&e);
        let pidfile = e.root.join("grandchild");
        let cmd = format!(
            "sh -c 'sleep 300' & echo $! > '{}'; sleep 300",
            pidfile.display()
        );
        let child = spawn(&e, &["--limit", "600", "--awake"], &cmd);
        let grandchild = wait_for(&pidfile);
        let t0 = Instant::now();
        let ok = Command::new("/bin/kill")
            .args([&format!("-{sig}"), &child.id().to_string()])
            .status()
            .unwrap();
        assert!(ok.success());
        let out = child.wait_with_output().unwrap();
        assert!(
            t0.elapsed() < Duration::from_secs(3),
            "{sig} took {:?}",
            t0.elapsed()
        );
        assert_eq!(out.status.code(), Some(128 + num), "{sig}");
        assert_eq!(out.stderr.len(), 0);
        assert!(gone_soon(&grandchild), "{sig}: grandchild still runs");
        assert_eq!(run_count(&e), 2, "{sig}");
        assert_eq!(last_run(&e)["end"], "stopped", "{sig}");
    }
}

#[test]
fn output_and_input_pass_through_byte_for_byte() {
    let e = Env::new("wrap-bytes");
    let input: Vec<u8> = (0..=255u8).cycle().take(300_000).collect();
    let mut child = e
        .cmd()
        .args([
            "run",
            "--key",
            KEY,
            "--watch-only",
            "--",
            "cat; printf 'e\\0\\377' >&2",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let data = input.clone();
    let writer = std::thread::spawn(move || stdin.write_all(&data).unwrap());
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap();
    assert!(out.status.success());
    assert!(out.stdout == input, "stdout differs");
    assert_eq!(out.stderr, b"e\0\xff");
}

/// The `caffeinate -i -w <pid>` process for a wrapper, if any.
fn caffeinate_for(wrapper: u32) -> Option<String> {
    let ps = Command::new("/bin/ps")
        .args(["-ax", "-o", "pid=,args="])
        .output()
        .unwrap();
    let want = format!("/usr/bin/caffeinate -i -w {wrapper}");
    String::from_utf8_lossy(&ps.stdout)
        .lines()
        .find(|l| {
            l.trim_start()
                .split_once(' ')
                .is_some_and(|(_, args)| args == want)
        })
        .map(|l| l.split_whitespace().next().unwrap().to_string())
}

#[test]
fn keep_awake_only_while_an_awake_run_runs() {
    let e = Env::new("wrap-awake");
    let child = spawn(&e, &["--limit", "600", "--awake"], "sleep 2");
    let wrapper = child.id();
    std::thread::sleep(Duration::from_millis(700));
    let caf = caffeinate_for(wrapper).expect("no caffeinate while the run runs");
    let assertions = Command::new("/usr/bin/pmset")
        .args(["-g", "assertions"])
        .output()
        .unwrap();
    let assertions = String::from_utf8_lossy(&assertions.stdout);
    assert!(
        assertions.contains(&format!("pid {caf}(caffeinate)")),
        "{assertions}"
    );
    assert!(child.wait_with_output().unwrap().status.success());
    assert!(gone_soon(&caf), "caffeinate outlived the run");

    let child = spawn(&e, &["--watch-only"], "sleep 1");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(caffeinate_for(child.id()), None);
    child.wait_with_output().unwrap();

    let child = spawn(&e, &["--limit", "600"], "sleep 1");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(caffeinate_for(child.id()), None);
    child.wait_with_output().unwrap();
}

#[test]
fn caffeinate_ends_when_the_wrapper_is_killed() {
    let e = Env::new("wrap-killed");
    let mut child = spawn(&e, &["--limit", "600", "--awake"], "sleep 30");
    std::thread::sleep(Duration::from_millis(700));
    let caf = caffeinate_for(child.id()).unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(gone_soon(&caf), "caffeinate outlived a killed wrapper");
}

#[test]
fn history_problems_never_fail_the_command() {
    // A seeded kind is always stored, so the wrapper does try to record.
    let e = Env::new("wrap-nohistory");
    std::fs::write(e.state(), "a file, not a folder").unwrap();
    let out = e.run(&[
        "run",
        "--key",
        "proj: yarn check",
        "--limit",
        "600",
        "--",
        "echo hi; exit 7",
    ]);
    assert_eq!(out.status.code(), Some(7));
    assert_eq!(out.stdout, b"hi\n");
    assert_eq!(out.stderr.len(), 0);
    // A known kind, and a lock that is a folder.
    let e = Env::new("wrap-badlock");
    known(&e);
    std::fs::create_dir(e.state().join("kinds.lock")).unwrap();
    let out = spawn(&e, &["--limit", "600"], "echo hi; exit 7")
        .wait_with_output()
        .unwrap();
    assert_eq!(out.status.code(), Some(7));
    assert_eq!(out.stdout, b"hi\n");
    assert_eq!(out.stderr.len(), 0);
    assert_eq!(run_count(&e), 1);
}

#[test]
fn runs_in_zsh_with_the_options_of_claude_code() {
    let e = Env::new("wrap-shell");
    let dir = e.root.join("glob");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a-file"), "").unwrap();
    let run = |cmd: &str, shell: Option<&str>| {
        let mut c = e.cmd();
        c.args(["run", "--key", KEY, "--watch-only", "--", cmd])
            .current_dir(&dir);
        match shell {
            Some(s) => c.env("SHELL", s),
            None => c.env_remove("SHELL"),
        };
        c.output().unwrap()
    };
    // A glob qualifier runs no code: zsh only finds no match.
    let out = run("ls *(e:'touch MARKER':)", Some("/bin/zsh"));
    assert!(!dir.join("MARKER").exists(), "the glob qualifier ran code");
    assert_ne!(out.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("no matches found"),
        "{out:?}"
    );
    // `=ls` stays as written.
    assert_eq!(run("echo =ls", Some("/bin/zsh")).stdout, b"=ls\n");
    // Whatever $SHELL says, the command runs in zsh.
    for shell in [
        Some("/opt/homebrew/bin/fish"),
        Some("/usr/bin/false"),
        Some(""),
        None,
    ] {
        let out = run("echo $ZSH_VERSION", shell);
        assert!(out.status.success(), "{shell:?}");
        assert!(out.stdout.len() > 1, "{shell:?}: {out:?}");
    }
}

#[test]
fn positional_parameters_are_like_claude_code() {
    // Claude Code runs a command with $0 = /bin/zsh and no arguments.
    let e = Env::new("wrap-args0");
    let out = e.run(&[
        "run",
        "--key",
        KEY,
        "--watch-only",
        "--",
        "echo \"[$0] [$#] [$1] [$@]\"",
    ]);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "[/bin/zsh] [0] [] []\n"
    );
}

#[test]
fn key_of_two_dashes_still_runs() {
    let e = Env::new("wrap-dashkey");
    let out = e.run(&["run", "--key", "--", "--watch-only", "--", "echo RAN"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(out.stdout, b"RAN\n");
}

#[test]
fn bad_arguments() {
    let e = Env::new("wrap-args");
    for args in [
        &["run"][..],
        &["run", "--key", "k", "--", "true"],
        &["run", "--key", "k", "--limit", "x", "--", "true"],
        &["run", "--key", "k", "--limit", "0", "--", "true"],
        &[
            "run",
            "--key",
            "k",
            "--limit",
            "5",
            "--watch-only",
            "--",
            "true",
        ],
        &["run", "--key", "k", "--watch-only", "--awake", "--", "true"],
        &["run", "--key", "k", "--watch-only", "--", "true", "extra"],
        &["run", "--key", "k", "--watch-only", "true"],
        &["run", "--limit", "5", "--", "true"],
        &["run", "--key", "k", "--bogus", "--", "true"],
    ] {
        let out = e.run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).starts_with("usage:"),
            "{args:?}"
        );
    }
}
