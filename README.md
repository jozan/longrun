# longrun

longrun learns which shell commands run long in Claude Code. A long command
runs in the background, with a learned time limit, and the Mac stays awake
while it runs. Nobody keeps a list by hand.

The plan behind it: `long-command-tool-plan.md` (in `halo-telemetry-resources`).

## How it works

- **Hooks.** `longrun hook post` times every Bash call. `longrun hook pre`
  wraps a long kind: it moves it to the background, with a limit and
  keep-awake, and tells the model why.
- **Wrapper.** `longrun run` runs the command in its own process group, in
  zsh with the same options as Claude Code's Bash tool. It cuts it off at the
  limit, keeps the Mac awake with `caffeinate`, and records
  how the run ended.
- **Kinds.** A kind is the program, its subcommand words and its flag names,
  with the project in front: `halo-client-db: yarn check`. Values, paths,
  numbers and quoted text are dropped.
- **Rules.** Long: the slowest of the last 10 runs took 60 s or more. Limit:
  3 times that, between 10 min and 4 h. A short list of known long commands
  (the seed) covers the first runs.
- **History.** `~/.local/state/longrun/kinds.json`, the last 10 runs of each
  kind. `LONGRUN_STATE_DIR` changes the folder.

A hook error never blocks a command: the hook prints nothing and the command
runs as written.

## Use

```sh
cargo install --path .        # puts ~/.cargo/bin/longrun in place
longrun list                  # each kind, long or not, its limit, its runs
```

Turn it on in `~/.claude/settings.json`, one step at a time:

```sh
node scripts/rollout.js add 1    # record only: the post hooks
node scripts/rollout.js add 2    # wrapping: the pre hook
node scripts/rollout.js undo 2   # and back
node scripts/rollout.js undo 1
```

## Develop

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo build --release && node scripts/speed.js   # hooks under 5 ms
node scripts/e2e.js   # headless claude -p: about 3 min, a few cents
```

`scripts/e2e.js` never touches `~/.claude/settings.json`. Run it again after a
Claude Code update: the wrapper depends on how Claude Code runs Bash commands.

Some tests start real shells (`sh`, `zsh`, `bash`), `caffeinate` and `pmset`,
so they run on macOS only.
