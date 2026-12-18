//! Helpers for tests that run the `longrun` binary.
#![allow(dead_code, reason = "each test file uses some of these")]
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test code: a panic is a failed test"
)]

use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

pub const BIN: &str = env!("CARGO_BIN_EXE_longrun");

/// The real hook payloads captured on 12-18 (plan 8).
pub fn events() -> Vec<Value> {
    include_str!("../fixtures/events.jsonl")
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// A test folder with a git project `proj` and a state folder.
pub struct Env {
    pub root: PathBuf,
}

impl Env {
    pub fn new(name: &str) -> Env {
        let root =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("proj/.git")).unwrap();
        Env { root }
    }

    pub fn state(&self) -> PathBuf {
        self.root.join("state")
    }

    pub fn cwd(&self) -> PathBuf {
        self.root.join("proj")
    }

    /// Fixture payload `i`, with `cwd` set to the test project.
    pub fn payload(&self, i: usize) -> Value {
        let mut p = events()[i].clone();
        p["cwd"] = Value::String(self.cwd().to_str().unwrap().into());
        p
    }

    pub fn cmd(&self) -> Command {
        let mut c = Command::new(BIN);
        c.env("LONGRUN_STATE_DIR", self.state());
        c
    }

    /// Runs `longrun hook <which>` with this input. Returns stdout and the
    /// exit code. A hook must never write to stderr.
    pub fn hook_raw(&self, which: &str, input: &[u8]) -> (String, i32) {
        let mut child = self
            .cmd()
            .args(["hook", which])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = child.stdin.take().unwrap().write_all(input);
        let out = child.wait_with_output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            "",
            "hook wrote to stderr"
        );
        (
            String::from_utf8(out.stdout).unwrap(),
            out.status.code().unwrap_or(-1),
        )
    }

    pub fn hook(&self, which: &str, payload: &Value) -> (String, i32) {
        self.hook_raw(which, payload.to_string().as_bytes())
    }

    /// The history file, or `Null` when there is none.
    pub fn kinds(&self) -> Value {
        std::fs::read(self.state().join("kinds.json"))
            .map(|b| serde_json::from_slice(&b).unwrap())
            .unwrap_or(Value::Null)
    }

    pub fn write_kinds(&self, v: &Value) {
        std::fs::create_dir_all(self.state()).unwrap();
        std::fs::write(self.state().join("kinds.json"), v.to_string()).unwrap();
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.cmd().args(args).output().unwrap()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A history file with one kind and these runs: `(secs, end)`.
pub fn history(key: &str, runs: &[(u64, &str)]) -> Value {
    let runs: Vec<Value> = runs
        .iter()
        .map(|(secs, end)| serde_json::json!({"start": "2026-12-18T09:00:00Z", "secs": secs, "end": end}))
        .collect();
    serde_json::json!({
        "version": 1,
        "kinds": { key: { "last_seen": "2099-01-01T00:00:00Z", "runs": runs } }
    })
}
