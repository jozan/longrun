#!/usr/bin/env node
// Turns the longrun hooks on or off in a Claude Code settings file (plan 5.4).
//
//   node scripts/rollout.js add 1    step 1, record only: the two post hooks
//   node scripts/rollout.js add 2    step 2, wrapping: the pre hook
//   node scripts/rollout.js undo 2   removes what step 2 added
//   node scripts/rollout.js undo 1   removes what step 1 added
//
// --file <path> picks another file (default ~/.claude/settings.json).
// It adds to the existing hooks and never replaces them. It saves a backup
// next to the file first, writes a temp file and renames it, and checks the
// result with `jq -e`.
"use strict";
const fs = require("fs");
const os = require("os");
const path = require("path");
const { execFileSync } = require("child_process");

const BIN = path.join(os.homedir(), ".cargo/bin/longrun");
const STEPS = {
  1: { PostToolUse: "post", PostToolUseFailure: "post" },
  2: { PreToolUse: "pre" },
};

function usage() {
  console.error("usage: node scripts/rollout.js add|undo 1|2 [--file <settings.json>]");
  process.exit(2);
}

const [action, step, ...rest] = process.argv.slice(2);
if (!["add", "undo"].includes(action) || !STEPS[step]) usage();
let file = path.join(os.homedir(), ".claude/settings.json");
if (rest.length === 2 && rest[0] === "--file") file = path.resolve(rest[1]);
else if (rest.length) usage();

const isOurs = (h, which) =>
  h && h.type === "command" && h.command === BIN && JSON.stringify(h.args) === JSON.stringify(["hook", which]);

const text = fs.readFileSync(file, "utf8");
const settings = JSON.parse(text);
settings.hooks = settings.hooks || {};
let changed = 0;

for (const [event, which] of Object.entries(STEPS[step])) {
  const groups = settings.hooks[event] || [];
  if (action === "add") {
    if (groups.some((g) => (g.hooks || []).some((h) => isOurs(h, which)))) continue;
    groups.push({ matcher: "Bash", hooks: [{ type: "command", command: BIN, args: ["hook", which], timeout: 5 }] });
    settings.hooks[event] = groups;
    changed++;
  } else {
    const kept = [];
    for (const g of groups) {
      const hooks = (g.hooks || []).filter((h) => !isOurs(h, which));
      changed += (g.hooks || []).length - hooks.length;
      if (hooks.length) kept.push({ ...g, hooks });
      else if (!(g.hooks || []).some((h) => isOurs(h, which))) kept.push(g);
    }
    if (kept.length) settings.hooks[event] = kept;
    else delete settings.hooks[event];
  }
}
if (!Object.keys(settings.hooks).length) delete settings.hooks;

if (!changed) {
  console.log(`Nothing to ${action}: step ${step} is ${action === "add" ? "already on" : "not on"} in ${file}.`);
  process.exit(0);
}
// Write to the real file, so that a symlinked settings file keeps its link.
// The backup and the temp file go next to the real file.
const real = fs.realpathSync(file);
const mode = fs.statSync(real).mode & 0o777;
const backup = `${real}.longrun-backup-${new Date().toISOString().replace(/[:.]/g, "-")}`;
fs.writeFileSync(backup, text, { mode, flag: "wx" });
const tmp = `${real}.longrun-tmp`;
// A stale temp file goes first. `wx` then makes a new file, and never
// follows a link.
fs.rmSync(tmp, { force: true });
fs.writeFileSync(tmp, JSON.stringify(settings, null, 2) + "\n", { mode, flag: "wx" });
fs.renameSync(tmp, real);
execFileSync("jq", ["-e", ".", real], { stdio: ["ignore", "ignore", "inherit"] });
console.log(`${action} step ${step}: ${changed} hook entries in ${file}. Backup: ${backup}`);
console.log(`Undo: node ${path.relative(process.cwd(), __filename)} ${action === "add" ? "undo" : "add"} ${step}${rest.length ? ` --file ${file}` : ""}`);
