#!/usr/bin/env node
// The speed check (plan 5.2): each hook on a kinds.json with 200 kinds.
//
//   cargo build --release && node scripts/speed.js [binary] [folder]
//
// binary: default target/release/longrun. folder: scratch space, default
// target/speed. Target: the two paths that run on most Bash calls (pre hook,
// short kind; post hook, unknown kind) take under 5 ms on average. The two
// rare paths are only shown: wrapping runs `pmset -g batt` (about 6 ms), and
// a write makes the next read of the file slow once on a Mac with a virus
// scanner. Exit code 1 when a common path misses the target.
"use strict";
const { spawnSync } = require("child_process");
const fs = require("fs");
const path = require("path");

const root = path.join(__dirname, "..");
const bin = path.resolve(process.argv[2] || path.join(root, "target/release/longrun"));
const dir = path.resolve(process.argv[3] || path.join(root, "target/speed"));
const state = path.join(dir, "state");
const cwd = path.join(dir, "proj");
fs.rmSync(dir, { recursive: true, force: true });
fs.mkdirSync(state, { recursive: true });
fs.mkdirSync(path.join(cwd, ".git"), { recursive: true });

const now = new Date().toISOString().replace(/\.\d+Z$/, "Z");
const kinds = {};
for (let i = 0; i < 200; i++) {
  const runs = [];
  for (let j = 0; j < 10; j++) runs.push({ start: now, secs: 60 + i + j, end: "exit", code: 0 });
  kinds[`proj: tool${i} build --flag --other`] = { last_seen: now, runs };
}
fs.writeFileSync(path.join(state, "kinds.json"), JSON.stringify({ version: 1, kinds }, null, 2));
const size = fs.statSync(path.join(state, "kinds.json")).size;

const base = { session_id: "s", cwd, tool_name: "Bash" };
const pre = (command) =>
  JSON.stringify({ ...base, hook_event_name: "PreToolUse", tool_input: { command, description: "d" } });
const post = (command, ms) =>
  JSON.stringify({
    ...base,
    hook_event_name: "PostToolUse",
    tool_input: { command },
    tool_response: { stdout: "x".repeat(2000), stderr: "", interrupted: false },
    duration_ms: ms,
  });
const cases = [
  ["pre hook, short kind", ["hook", "pre"], pre("git status --short"), true],
  ["post hook, unknown kind", ["hook", "post"], post("git status", 40), true],
  ["pre hook, long kind (wraps)", ["hook", "pre"], pre("tool5 build --flag --other x"), false],
  ["post hook, known kind (writes)", ["hook", "post"], post("tool7 build --flag --other", 70000), false],
];

const env = { ...process.env, LONGRUN_STATE_DIR: state };
function time(cmd, args, input, n) {
  const t = [];
  for (let i = 0; i < n; i++) {
    const t0 = process.hrtime.bigint();
    const r = spawnSync(cmd, args, { input, env });
    t.push(Number(process.hrtime.bigint() - t0) / 1e6);
    if (r.status !== 0) throw new Error(`${cmd} ${args.join(" ")}: exit ${r.status}`);
  }
  t.sort((a, b) => a - b);
  return { mean: t.reduce((a, b) => a + b) / n, p95: t[Math.floor(n * 0.95)] };
}

const n = 300;
time(bin, ["hook", "pre"], pre("x"), 5); // the first run of a new binary is slow
const spawn = time("/usr/bin/true", [], pre("x"), n);
console.log(`${bin}\nkinds.json: 200 kinds, ${size} bytes. ${n} runs each. Times in ms.`);
console.log(`${"starting /usr/bin/true".padEnd(32)} mean ${spawn.mean.toFixed(2)}  p95 ${spawn.p95.toFixed(2)}`);
let ok = true;
for (const [name, args, input, common] of cases) {
  const r = time(bin, args, input, n);
  const verdict = common ? (r.mean < 5 ? "ok, under 5 ms" : "TOO SLOW") : "rare path";
  if (common && r.mean >= 5) ok = false;
  console.log(`${name.padEnd(32)} mean ${r.mean.toFixed(2)}  p95 ${r.p95.toFixed(2)}  ${verdict}`);
}
process.exit(ok ? 0 : 1);
