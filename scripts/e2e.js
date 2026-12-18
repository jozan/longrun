#!/usr/bin/env node
// The end-to-end check (plan 5.3): a headless `claude -p` session with the
// longrun hooks, then checks on what got recorded.
//
//   cargo build --release && node scripts/e2e.js [binary] [folder]
//
// binary: default target/release/longrun. folder: scratch space, default
// target/e2e (wiped first; kept afterwards to look at). It never reads or
// changes ~/.claude/settings.json: the session gets `--setting-sources ""`, a
// scratch settings file and LONGRUN_STATE_DIR in the folder. It costs a few
// cents (Haiku) and takes about 3 minutes. Exit code 1 when a check fails.
//
// The model does the steps, so a run can go wrong for reasons of its own (it
// may wait where it was told not to). Look at out.json and events.jsonl then.
"use strict";
const { spawnSync } = require("child_process");
const fs = require("fs");
const path = require("path");

const root = path.join(__dirname, "..");
const bin = path.resolve(process.argv[2] || path.join(root, "target/release/longrun"));
const dir = path.resolve(process.argv[3] || path.join(root, "target/e2e"));
const proj = path.join(dir, "proj");
const state = path.join(dir, "state");
if (!fs.existsSync(bin)) {
  console.error(`No binary at ${bin}. Run: cargo build --release`);
  process.exit(2);
}
fs.rmSync(dir, { recursive: true, force: true });
fs.mkdirSync(path.join(proj, ".git"), { recursive: true });
fs.mkdirSync(state, { recursive: true });

// One script per check, so each has its own key: `proj: <name>.sh`.
const scripts = {
  "longkind.sh": "sleep 4; echo LONG-DONE; exit 0",
  "bgkind.sh": "sleep 3; echo BG-DONE; exit 5",
  "bgnew.sh": "sleep 61; echo BGNEW-DONE; exit 0",
  "slowkind.sh": "sleep 8; echo SLOW-DONE",
  "failkind.sh": "sleep 1; echo FAIL-OUT; exit 3",
  // Notes which signal it gets, and its own pid and its child's.
  "stopkind.sh": [
    `echo $$ > ${dir}/stopkind.pid`,
    `for s in TERM INT HUP; do trap "echo got $s >> ${dir}/signals.log; exit 1" $s; done`,
    "echo STOP-STARTED",
    `sleep 300 & echo $! > ${dir}/stopkind-sleep.pid`,
    "wait",
  ].join("\n"),
};
for (const [name, body] of Object.entries(scripts)) {
  fs.writeFileSync(path.join(proj, name), `#!/bin/zsh\n${body}\n`, { mode: 0o755 });
}

// A hook that only logs each payload, next to the longrun hooks.
fs.writeFileSync(
  path.join(dir, "log-hook.js"),
  `const fs = require("fs"); let raw = "";
process.stdin.on("data", (c) => (raw += c));
process.stdin.on("end", () => fs.appendFileSync(${JSON.stringify(path.join(dir, "events.jsonl"))}, raw.trim() + "\\n"));
`,
);
const longrun = (which) => ({ type: "command", command: bin, args: ["hook", which], timeout: 5 });
const log = { type: "command", command: "node", args: [path.join(dir, "log-hook.js")] };
const settings = {
  hooks: {
    PreToolUse: [{ matcher: "Bash", hooks: [longrun("pre"), log] }],
    PostToolUse: [{ matcher: "Bash", hooks: [longrun("post"), log] }],
    PostToolUseFailure: [{ matcher: "Bash", hooks: [longrun("post"), log] }],
  },
};
fs.writeFileSync(path.join(dir, "settings.json"), JSON.stringify(settings, null, 1));

// Two long kinds (one 15 min run each) and three known short ones (5 s).
const now = new Date().toISOString().replace(/\.\d+Z$/, "Z");
const kind = (secs) => ({ last_seen: now, runs: [{ start: now, secs, end: "exit", code: 0 }] });
const before = {
  "proj: longkind.sh": kind(900),
  "proj: stopkind.sh": kind(900),
  "proj: bgkind.sh": kind(5),
  "proj: slowkind.sh": kind(5),
  "proj: failkind.sh": kind(5),
};
fs.writeFileSync(path.join(state, "kinds.json"), JSON.stringify({ version: 1, kinds: before }, null, 1));

const prompt = `You are helping test hooks. Make these Bash calls one at a time, in order. Keep your answer short.
1. Run ./bgnew.sh with run_in_background true. Do not wait for it now.
2. Run ./stopkind.sh as a normal foreground call. A hook will move it to the background. Do not wait for it and do not end your turn: run sleep 3 in the foreground, then stop that background task with your TaskStop tool.
3. Run ./longkind.sh as a normal foreground call. Wait until it has ended.
4. Run ./bgkind.sh with run_in_background true. Wait until it has ended.
5. Run ./slowkind.sh in the foreground with the Bash timeout parameter set to 3000.
6. Run ./failkind.sh in the foreground.
Wait for every background command to end, bgnew.sh too. Then list each call's output and exit code, and quote word for word every note a hook gave you.`;

// A clean environment: nothing from a Claude Code session or tmux leaks in.
const env = { LONGRUN_STATE_DIR: state, SHELL: "/bin/zsh", LANG: "en_US.UTF-8", TERM: "xterm-256color" };
for (const k of ["HOME", "PATH", "USER", "LOGNAME"]) if (process.env[k]) env[k] = process.env[k];

console.log(`Running headless claude -p in ${proj} (about 3 minutes)…`);
const run = spawnSync(
  "claude",
  [
    "-p", "--model", "haiku", "--setting-sources", "", "--settings", path.join(dir, "settings.json"),
    "--allowedTools", "Bash,Read,TaskStop,TaskOutput",
    "--no-session-persistence", "--output-format", "json", prompt,
  ],
  { cwd: proj, env, stdio: ["ignore", "pipe", "pipe"], timeout: 15 * 60 * 1000, maxBuffer: 64 << 20 },
);
fs.writeFileSync(path.join(dir, "out.json"), run.stdout || "");
fs.writeFileSync(path.join(dir, "stderr.txt"), run.stderr || "");
if (run.status !== 0) {
  console.error(`claude exited with ${run.status} ${run.error || ""}. See ${dir}/stderr.txt`);
  process.exit(1);
}

// The checks.
const read = (f) => (fs.existsSync(f) ? fs.readFileSync(f, "utf8") : "");
const after = JSON.parse(read(path.join(state, "kinds.json")) || "{}").kinds || {};
const newRuns = (name) => {
  const runs = (after[`proj: ${name}`] || {}).runs || [];
  return runs.slice(before[`proj: ${name}`] ? 1 : 0);
};
const events = read(path.join(dir, "events.jsonl")).trim().split("\n").filter(Boolean).map((l) => JSON.parse(l));
const result = (JSON.parse(read(path.join(dir, "out.json")) || "{}").result || "").toString();
const alive = (pidFile) => {
  const pid = read(path.join(dir, pidFile)).trim();
  return pid !== "" && spawnSync("/bin/kill", ["-0", pid]).status === 0;
};
const wrapped = events.find(
  (e) =>
    e.hook_event_name === "PostToolUse" &&
    String(e.tool_input.command).startsWith(`${bin} run --key 'proj: longkind.sh' --limit 2700`) &&
    e.tool_response && e.tool_response.backgroundTaskId,
);
const one = (name) => (newRuns(name).length === 1 ? newRuns(name)[0] : {});
const signal = read(path.join(dir, "signals.log")).trim().replace(/^got /, "");

const checks = [
  ["long kind: moved to the background and wrapped", Boolean(wrapped)],
  ["long kind: the note reached the model", result.includes("longrun: moved to the background with a 45 min limit")],
  ["long kind: the run is recorded", one("longkind.sh").end === "exit" && one("longkind.sh").code === 0],
  ["unknown kind in the background: watch-only, stored at its end", one("bgnew.sh").end === "exit" && one("bgnew.sh").secs >= 60],
  ["known short kind in the background: recorded", one("bgkind.sh").end === "exit" && one("bgkind.sh").code === 5],
  [`stopped task: recorded "stopped" (signal: ${signal || "none seen"})`, one("stopkind.sh").end === "stopped" && signal !== ""],
  ["stopped task: no process left", !alive("stopkind.pid") && !alive("stopkind-sleep.pid")],
  ["past the Bash timeout: recorded", one("slowkind.sh").end === "timeout_passed"],
  ["foreground failure: exit code recorded", one("failkind.sh").end === "exit" && one("failkind.sh").code === 3],
];
let failed = 0;
for (const [name, ok] of checks) {
  if (!ok) failed++;
  console.log(`${ok ? "pass" : "FAIL"}  ${name}`);
}
console.log(`\n${checks.length - failed} of ${checks.length} passed. Files: ${dir}`);
process.exit(failed ? 1 : 0);
