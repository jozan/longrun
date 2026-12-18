//! The battery check (plan 4.6, L8): low means on battery at 15% or less.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const PMSET: &str = "/usr/bin/pmset";

/// On battery at this level or less, a new run gets no keep-awake.
pub const LOW_PERCENT: u8 = 15;

/// Reads `pmset -g batt` output. Returns the level when on battery and low.
/// Output it can't read gives `None`: keep the Mac awake.
#[must_use]
pub fn low_from(text: &str) -> Option<u8> {
    let mut lines = text.lines();
    if lines.next()? != "Now drawing from 'Battery Power'" {
        return None;
    }
    // ` -InternalBattery-0 (id=…)\t14%; discharging; …`
    let (_, rest) = lines.next()?.split_once('\t')?;
    let (level, _) = rest.split_once("%;")?;
    let level: u8 = level.parse().ok()?;
    (level <= LOW_PERCENT).then_some(level)
}

/// Runs `/usr/bin/pmset -g batt`, waiting at most 1 s.
#[must_use]
pub fn low() -> Option<u8> {
    let mut child = Command::new(PMSET)
        .args(["-g", "batt"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = (&mut out).take(64 << 10).read_to_string(&mut text);
        let _ = tx.send(text);
    });
    let text = rx.recv_timeout(Duration::from_secs(1));
    if text.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    low_from(&text.ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        let path = format!(
            "{}/tests/fixtures/pmset/{name}.txt",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn saved_outputs() {
        assert_eq!(low_from(&fixture("ac")), None);
        assert_eq!(low_from(&fixture("no-battery")), None);
        assert_eq!(low_from(&fixture("battery-32")), None);
        assert_eq!(low_from(&fixture("battery-17-real")), None);
        assert_eq!(low_from(&fixture("battery-15")), Some(15));
        assert_eq!(low_from(&fixture("battery-14")), Some(14));
    }

    #[test]
    fn unreadable_output_keeps_awake() {
        for text in [
            "",
            "Now drawing from 'Battery Power'\n",
            "Now drawing from 'Battery Power'\n -InternalBattery-0\tx%; discharging\n",
            "Now drawing from 'Battery Power'\n -InternalBattery-0\t999999999999%; discharging\n",
            "Now drawing from 'UPS Power'\n -InternalBattery-0\t5%; discharging\n",
            "garbage 5%",
        ] {
            assert_eq!(low_from(text), None, "{text:?}");
        }
    }

    #[test]
    fn real_pmset_is_fast_and_agrees() {
        let t = std::time::Instant::now();
        let got = low();
        assert!(t.elapsed() < Duration::from_secs(1));
        let out = Command::new("/usr/bin/pmset")
            .args(["-g", "batt"])
            .output()
            .unwrap();
        assert_eq!(got, low_from(&String::from_utf8_lossy(&out.stdout)));
    }
}
