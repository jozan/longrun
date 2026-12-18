//! The wrapper (plan 3.2, 4.3 to 4.5). It runs a command in its own process
//! group, applies the limit, keeps the Mac awake, and records how it ended.
//! It prints nothing of its own, except one line when it cuts a run off.

use std::io::Write;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use crate::history::{End, Run, Store};
use crate::{note, project, sys, time};

const CAFFEINATE: &str = "/usr/bin/caffeinate";
/// After SIGTERM, the group gets this long before SIGKILL.
const KILL_AFTER: Duration = Duration::from_secs(10);
/// How often the wrapper looks at the clock and at signals.
const TICK: Duration = Duration::from_millis(100);
/// The longest wait for the history lock.
const LOCK_WAIT: Duration = Duration::from_secs(5);
const USAGE: &str = "usage:
  longrun run --key <key> --limit <secs> [--awake] -- <command>
  longrun run --key <key> --watch-only -- <command>";

/// The command's process group, once it runs. Read by the signal handler.
static GROUP: AtomicI32 = AtomicI32::new(0);
/// The first stop signal the wrapper got, or 0.
static SIGNAL: AtomicI32 = AtomicI32::new(0);

extern "C" fn on_signal(sig: i32) {
    let _ = SIGNAL.compare_exchange(0, sig, Ordering::SeqCst, Ordering::SeqCst);
    sys::kill_group(GROUP.load(Ordering::SeqCst), sig);
}

#[derive(Debug, PartialEq, Eq)]
enum Mode {
    Full { limit: u64, awake: bool },
    WatchOnly,
}

#[derive(Debug, PartialEq, Eq)]
struct Args {
    key: String,
    mode: Mode,
    command: String,
}

/// Reads the flags in order. `--key` and `--limit` always take the next
/// argument, even `--`. The first `--` in a flag's place ends the flags, and
/// exactly one argument, the command, follows it.
fn parse(args: &[String]) -> Option<Args> {
    let (mut key, mut limit, mut awake, mut watch) = (None, None, false, false);
    let mut it = args.iter();
    let command = loop {
        match it.next()?.as_str() {
            "--key" => key = Some(it.next()?.clone()),
            "--limit" => limit = Some(it.next()?.parse::<u64>().ok().filter(|&l| l > 0)?),
            "--awake" => awake = true,
            "--watch-only" => watch = true,
            "--" => break it.next()?,
            _ => return None,
        }
    };
    if it.next().is_some() {
        return None;
    }
    let mode = match (limit, watch, awake) {
        (Some(limit), false, _) => Mode::Full { limit, awake },
        (None, true, false) => Mode::WatchOnly,
        _ => return None,
    };
    Some(Args {
        key: key?,
        mode,
        command: command.clone(),
    })
}

/// `longrun run …`. Returns the exit code.
#[must_use]
pub fn main(args: &[String]) -> i32 {
    let Some(args) = parse(args) else {
        let _ = writeln!(std::io::stderr(), "{USAGE}");
        return 2;
    };
    run(&args, Store::from_env().as_ref())
}

/// The command always runs in zsh, with the options Claude Code's Bash tool
/// sets, so it runs as the permission check judged it. The option list is
/// copied from Claude Code 2.1.352's Bash tool. The command is passed as
/// `$1`, never put into the script. `eval` first drops it from the arguments,
/// so the command sees `$0` = `/bin/zsh` and no arguments, as in Claude Code.
const SHELL: &str = "/bin/zsh";
const SCRIPT: &str = r#"\builtin setopt NO_EXTENDED_GLOB NO_BARE_GLOB_QUAL NO_BRACE_CCL NO_MAGIC_EQUAL_SUBST NO_RC_QUOTES NO_EQUALS; \builtin eval "\builtin shift; $1""#;

/// How the run ended, when the wrapper ended it.
#[derive(Clone, Copy)]
enum Ending {
    CutOff,
    Stopped(i32),
}

fn run(args: &Args, store: Option<&Store>) -> i32 {
    let start = time::now();
    let t0 = Instant::now();
    sys::on_stop_signals(on_signal);
    let child = Command::new(SHELL)
        .args(["-c", SCRIPT, SHELL, &args.command])
        .process_group(0)
        .spawn();
    let child = match child {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "longrun: can not start {SHELL}: {e}");
            return 127;
        }
    };
    let group = i32::try_from(child.id()).unwrap_or(0);
    GROUP.store(group, Ordering::SeqCst);
    let mut caffeinate = match args.mode {
        Mode::Full { awake: true, .. } => keep_awake(),
        _ => None,
    };
    let limit = match args.mode {
        Mode::Full { limit, .. } => Some(limit),
        Mode::WatchOnly => None,
    };
    let record = |end: End, secs: u64, code: Option<i32>| {
        if let Some(store) = store {
            let run = Run {
                start: time::format(start),
                secs,
                end,
                code,
            };
            let command_key = project::command_part(&args.key);
            let _ = store.record(&args.key, command_key, run, time::now(), LOCK_WAIT);
        }
    };

    let (tx, rx) = mpsc::channel();
    let mut child: Child = child;
    std::thread::spawn(move || {
        let _ = tx.send(child.wait());
    });
    let mut ending: Option<(Ending, Instant)> = None;
    let status = loop {
        match rx.recv_timeout(TICK) {
            Ok(status) => break status.ok(),
            Err(RecvTimeoutError::Disconnected) => break None,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if let Some((_, since)) = ending {
            if since.elapsed() >= KILL_AFTER {
                sys::kill_group(group, sys::SIGKILL);
            }
            continue;
        }
        let sig = SIGNAL.load(Ordering::SeqCst);
        if sig != 0 {
            sys::kill_group(group, sig);
            ending = Some((Ending::Stopped(sig), Instant::now()));
            record(End::Stopped, t0.elapsed().as_secs(), None);
        } else if let Some(limit) = limit.filter(|&l| t0.elapsed().as_secs() >= l) {
            sys::kill_group(group, sys::SIGTERM);
            let _ = writeln!(
                std::io::stderr(),
                "longrun: cut off at its {} limit ({}).",
                note::duration(limit),
                args.key
            );
            ending = Some((Ending::CutOff, Instant::now()));
            record(End::CutOff, limit, None);
        }
    };
    // A signal that came just as the command ended still means stopped.
    let sig = SIGNAL.load(Ordering::SeqCst);
    if ending.is_none() && sig != 0 {
        sys::kill_group_if_alive(group, sig);
        ending = Some((Ending::Stopped(sig), Instant::now()));
        record(End::Stopped, t0.elapsed().as_secs(), None);
    }
    // After a cut-off or a stop, the rest of the group goes too. Background
    // jobs ignore SIGINT, so what is left gets SIGTERM, then SIGKILL.
    if let Some((_, since)) = ending {
        sys::kill_group(group, sys::SIGTERM);
        while sys::group_alive(group) && since.elapsed() < KILL_AFTER {
            std::thread::sleep(TICK);
        }
        sys::kill_group_if_alive(group, sys::SIGKILL);
    }
    if let Some(c) = caffeinate.as_mut() {
        let _ = c.kill();
        let _ = c.wait();
    }
    match ending {
        Some((Ending::CutOff, _)) => 124,
        Some((Ending::Stopped(sig), _)) => 128 + sig,
        None => {
            let (end, code) = own_end(status);
            record(end, t0.elapsed().as_secs(), code);
            exit_code(status)
        }
    }
}

/// How a run that the wrapper did not end is stored. Killed by a stop
/// signal from outside (`kill` or `pkill`) is stopped, not ended by itself.
/// zsh turns a child killed so into the exit code 128 + the signal.
fn own_end(status: Option<ExitStatus>) -> (End, Option<i32>) {
    let stopped = status.is_some_and(|s| {
        matches!(
            s.signal(),
            Some(sys::SIGTERM | sys::SIGINT | sys::SIGHUP | sys::SIGKILL)
        ) || matches!(s.code(), Some(129 | 130 | 137 | 143))
    });
    if stopped {
        (End::Stopped, None)
    } else {
        (End::Exit, Some(exit_code(status)))
    }
}

/// The command's exit code. Killed by a signal: 128 + the signal, as shells do.
fn exit_code(status: Option<ExitStatus>) -> i32 {
    status.map_or(1, |s| {
        s.code()
            .or_else(|| s.signal().map(|sig| 128 + sig))
            .unwrap_or(1)
    })
}

/// `caffeinate -i -w <our pid>`: it ends when the wrapper ends, even if the
/// wrapper is killed (plan 4.5).
fn keep_awake() -> Option<Child> {
    Command::new(CAFFEINATE)
        .args(["-i", "-w", &std::process::id().to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn parses_both_modes() {
        assert_eq!(
            parse(&args(&[
                "--key", "k", "--limit", "60", "--awake", "--", "make"
            ])),
            Some(Args {
                key: "k".into(),
                mode: Mode::Full {
                    limit: 60,
                    awake: true
                },
                command: "make".into()
            })
        );
        assert_eq!(
            parse(&args(&["--key", "k", "--watch-only", "--", "-- x"])).map(|a| a.mode),
            Some(Mode::WatchOnly)
        );
        // A key of `--` is a key.
        assert_eq!(
            parse(&args(&["--key", "--", "--watch-only", "--", "--"])),
            Some(Args {
                key: "--".into(),
                mode: Mode::WatchOnly,
                command: "--".into()
            })
        );
    }
}
