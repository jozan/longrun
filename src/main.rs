use std::io::Write;

use longrun::hook::{self, Which};
use longrun::{list, wrapper};

const USAGE: &str = "usage:
  longrun hook pre|post
  longrun run --key <key> --limit <secs> [--awake] -- <command>
  longrun run --key <key> --watch-only -- <command>
  longrun list";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let code = match words[..] {
        ["hook", "pre"] => hook::main(Which::Pre),
        ["hook", "post"] => hook::main(Which::Post),
        // A broken hook entry: exit 2 would block every Bash call.
        ["hook", ..] => 0,
        ["list"] => list::main(),
        ["run", ..] => wrapper::main(args.get(1..).unwrap_or_default()),
        _ => {
            // Not 2: exit 2 from a hook would block the tool call.
            let _ = writeln!(std::io::stderr(), "{USAGE}");
            1
        }
    };
    std::process::exit(code);
}
