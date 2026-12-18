//! The history file (plan 4.8): the last 10 runs of each kind.
//!
//! Readers take no lock. Writers take `kinds.lock`, write `kinds.json.tmp`,
//! and rename it over `kinds.json`, so a reader always sees a whole file.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::{rules, time};

/// Kinds not seen for this long are dropped.
pub const DROP_AFTER_SECS: i64 = 90 * 86_400;

const FILE: &str = "kinds.json";
const TMP: &str = "kinds.json.tmp";
const LOCK: &str = "kinds.lock";
/// Bigger files read as empty. 200 kinds take about 200 KB.
const MAX_FILE: u64 = 8 << 20;

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    /// It ended by itself. `code` holds its exit code when known.
    Exit,
    /// The wrapper cut it off at its limit. `secs` is the limit.
    CutOff,
    /// It was stopped from outside (task stopped, Ctrl-C).
    Stopped,
    /// Claude moved it to the background at the Bash timeout.
    TimeoutPassed,
}

/// One run of a kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub start: String,
    pub secs: u64,
    pub end: End,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i32>,
}

/// The whole file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct History {
    pub version: u32,
    pub kinds: BTreeMap<String, Kind>,
}

impl Default for History {
    fn default() -> Self {
        History {
            version: 1,
            kinds: BTreeMap::new(),
        }
    }
}

/// One kind: when it was last seen, and its last runs, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kind {
    pub last_seen: String,
    pub runs: Vec<Run>,
}

/// The state folder with `kinds.json` and `kinds.lock`.
pub struct Store {
    dir: PathBuf,
}

impl Store {
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Store { dir: dir.into() }
    }

    /// `LONGRUN_STATE_DIR`, or `~/.local/state/longrun`. Must be absolute.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let dir = match std::env::var_os("LONGRUN_STATE_DIR") {
            Some(d) if !d.is_empty() => PathBuf::from(d),
            _ => Path::new(&std::env::var_os("HOME")?).join(".local/state/longrun"),
        };
        dir.is_absolute().then(|| Store::new(dir))
    }

    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Reads the file without a lock. Missing or broken reads as empty.
    #[must_use]
    pub fn read(&self) -> History {
        self.try_read().unwrap_or_default()
    }

    fn try_read(&self) -> Option<History> {
        if !fs::symlink_metadata(&self.dir).ok()?.is_dir() {
            return None;
        }
        // Not a symlink, a FIFO or a huge file. O_NOFOLLOW refuses a symlink,
        // and O_NONBLOCK keeps a FIFO from blocking the open. Then the open
        // file itself is checked, so a swap after a check can not fool it.
        let f = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.dir.join(FILE))
            .ok()?;
        let meta = f.metadata().ok()?;
        if !meta.is_file() || meta.len() > MAX_FILE {
            return None;
        }
        let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
        f.take(MAX_FILE + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > MAX_FILE {
            return None;
        }
        let h: History = serde_json::from_slice(&bytes).ok()?;
        (h.version == 1).then_some(h)
    }

    /// Records a run of a kind (full key and command key), if the rules say
    /// to store it. Takes the lock,
    /// waiting at most `wait`. Returns whether the run was stored.
    ///
    /// # Errors
    ///
    /// When the folder, the lock or the file can not be used.
    pub fn record(
        &self,
        key: &str,
        command_key: &str,
        run: Run,
        now: i64,
        wait: Duration,
    ) -> io::Result<bool> {
        // Most runs are short runs of unknown kinds: no lock, no write.
        if !rules::should_store(self.read().kinds.contains_key(key), &run, command_key) {
            return Ok(false);
        }
        self.make_dir()?;
        let _lock = self.lock(wait)?;
        let mut h = self.read();
        if !rules::should_store(h.kinds.contains_key(key), &run, command_key) {
            return Ok(false);
        }
        let kind = h.kinds.entry(key.to_string()).or_insert_with(|| Kind {
            last_seen: String::new(),
            runs: Vec::new(),
        });
        kind.runs.push(run);
        let extra = kind.runs.len().saturating_sub(rules::WINDOW);
        kind.runs.drain(..extra);
        kind.last_seen = time::format(now);
        h.kinds
            .retain(|_, k| time::parse(&k.last_seen).is_some_and(|t| now - t <= DROP_AFTER_SECS));
        self.write(&h)?;
        Ok(true)
    }

    /// Makes the folder (0700). Refuses a symlink.
    fn make_dir(&self) -> io::Result<()> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)?;
        let meta = fs::symlink_metadata(&self.dir)?;
        if !meta.is_dir() {
            return Err(io::Error::other("the state folder is not a folder"));
        }
        if meta.permissions().mode() & 0o777 != 0o700 {
            fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }

    /// Takes the lock, waiting at most `wait`. Unlocks when dropped.
    fn lock(&self, wait: Duration) -> io::Result<File> {
        // O_NOFOLLOW refuses a symlink. Then the open file itself must be a
        // regular file.
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(self.dir.join(LOCK))?;
        if !f.metadata()?.is_file() {
            return Err(io::Error::other("the lock is not a file"));
        }
        let t0 = Instant::now();
        loop {
            match f.try_lock() {
                Ok(()) => return Ok(f),
                Err(fs::TryLockError::WouldBlock) if t0.elapsed() < wait => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(fs::TryLockError::WouldBlock) => return Err(io::ErrorKind::TimedOut.into()),
                Err(fs::TryLockError::Error(e)) => return Err(e),
            }
        }
    }

    /// Writes a new file (0600) and renames it over the old one.
    fn write(&self, h: &History) -> io::Result<()> {
        let tmp = self.dir.join(TMP);
        match fs::remove_file(&tmp) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        // create_new does not follow a symlink.
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let mut bytes = serde_json::to_vec_pretty(h)?;
        bytes.push(b'\n');
        f.write_all(&bytes)?;
        drop(f);
        fs::rename(&tmp, self.dir.join(FILE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;
    use crate::time;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    const NOW: i64 = 1_797_587_588; // 2026-12-18T09:53:08Z
    const WAIT: Duration = Duration::from_secs(2);

    fn run(end: End, secs: u64) -> Run {
        Run {
            start: time::format(NOW - i64::try_from(secs).unwrap()),
            secs,
            end,
            code: (end == End::Exit).then_some(0),
        }
    }

    fn store(t: &TestDir) -> Store {
        Store::new(t.path("state"))
    }

    fn mode(p: &Path) -> u32 {
        fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn missing_file_reads_empty() {
        let t = TestDir::new("hist-missing");
        assert_eq!(store(&t).read(), History::default());
    }

    #[test]
    fn broken_file_reads_empty() {
        let t = TestDir::new("hist-broken");
        let s = store(&t);
        fs::create_dir_all(s.dir()).unwrap();
        for text in [
            "",
            "not json",
            "{\"version\":2,\"kinds\":{}}",
            "{\"version\":1,\"kinds\":{\"a\":{\"last_seen\":\"x\",\"runs\":[{\"start\":\"x\",\"secs\":-5,\"end\":\"exit\"}]}}}",
            "{\"version\":1,\"kinds\":{\"a\":{\"last_seen\":\"x\",\"runs\":[{\"start\":\"x\",\"secs\":1e30,\"end\":\"exit\"}]}}}",
            "{\"version\":1,\"kinds\":{\"a\":{\"last_seen\":\"x\",\"runs\":[{\"start\":\"x\",\"secs\":5,\"end\":\"boom\"}]}}}",
            "[1,2,3]",
        ] {
            fs::write(s.dir().join("kinds.json"), text).unwrap();
            assert_eq!(s.read(), History::default(), "{text}");
        }
    }

    #[test]
    fn plan_example_reads() {
        let t = TestDir::new("hist-example");
        let s = store(&t);
        fs::create_dir_all(s.dir()).unwrap();
        fs::write(
            s.dir().join("kinds.json"),
            r#"{
  "version": 1,
  "kinds": {
    "halo-client-db: yarn check": {
      "last_seen": "2026-12-18T10:00:00Z",
      "runs": [
        { "start": "2026-12-18T09:53:08Z", "secs": 412, "end": "exit", "code": 0 }
      ]
    }
  }
}"#,
        )
        .unwrap();
        let h = s.read();
        let k = &h.kinds["halo-client-db: yarn check"];
        assert_eq!(k.runs[0].secs, 412);
        assert_eq!(k.runs[0].code, Some(0));
    }

    #[test]
    fn short_run_of_new_kind_is_not_stored() {
        let t = TestDir::new("hist-short");
        let s = store(&t);
        assert!(
            !s.record("p: make", "make", run(End::Exit, 59), NOW, WAIT)
                .unwrap()
        );
        assert!(
            !s.record("p: make", "make", run(End::Stopped, 999), NOW, WAIT)
                .unwrap()
        );
        assert!(!s.dir().join("kinds.json").exists());
    }

    #[test]
    fn short_run_of_a_seeded_kind_is_stored() {
        let t = TestDir::new("hist-seeded");
        let s = store(&t);
        assert!(
            s.record("p: yarn check", "yarn check", run(End::Exit, 5), NOW, WAIT)
                .unwrap()
        );
        assert_eq!(s.read().kinds["p: yarn check"].runs.len(), 1);
    }

    #[test]
    fn kind_added_at_60_s_then_all_runs_stored() {
        let t = TestDir::new("hist-add");
        let s = store(&t);
        assert!(
            s.record("p: make", "make", run(End::Exit, 60), NOW, WAIT)
                .unwrap()
        );
        assert!(
            s.record("p: make", "make", run(End::Exit, 2), NOW + 1, WAIT)
                .unwrap()
        );
        assert!(
            s.record("p: make", "make", run(End::Stopped, 3), NOW + 2, WAIT)
                .unwrap()
        );
        let k = &s.read().kinds["p: make"];
        let secs: Vec<u64> = k.runs.iter().map(|r| r.secs).collect();
        assert_eq!(secs, [60, 2, 3]);
        assert_eq!(k.last_seen, time::format(NOW + 2));
    }

    #[test]
    fn trims_to_ten_runs() {
        let t = TestDir::new("hist-trim");
        let s = store(&t);
        for i in 0..13 {
            s.record(
                "k",
                "k",
                run(End::Exit, 100 + i),
                NOW + i64::try_from(i).unwrap(),
                WAIT,
            )
            .unwrap();
        }
        let runs = &s.read().kinds["k"].runs;
        assert_eq!(runs.len(), 10);
        assert_eq!(runs[0].secs, 103);
        assert_eq!(runs[9].secs, 112);
    }

    #[test]
    fn drops_kinds_not_seen_for_90_days() {
        let t = TestDir::new("hist-drop");
        let s = store(&t);
        s.record(
            "old",
            "old",
            run(End::Exit, 100),
            NOW - DROP_AFTER_SECS - 1,
            WAIT,
        )
        .unwrap();
        s.record(
            "recent",
            "recent",
            run(End::Exit, 100),
            NOW - DROP_AFTER_SECS + 1,
            WAIT,
        )
        .unwrap();
        s.record("new", "new", run(End::Exit, 100), NOW, WAIT)
            .unwrap();
        let h = s.read();
        assert!(!h.kinds.contains_key("old"));
        assert!(h.kinds.contains_key("recent"));
        assert!(h.kinds.contains_key("new"));
    }

    #[test]
    fn folder_and_file_modes() {
        let t = TestDir::new("hist-modes");
        let s = store(&t);
        s.record("k", "k", run(End::Exit, 100), NOW, WAIT).unwrap();
        assert_eq!(mode(s.dir()), 0o700);
        assert_eq!(mode(&s.dir().join("kinds.json")), 0o600);
        assert_eq!(mode(&s.dir().join("kinds.lock")), 0o600);
        assert!(!s.dir().join("kinds.json.tmp").exists());
    }

    #[test]
    fn loose_folder_mode_is_fixed() {
        let t = TestDir::new("hist-loose");
        let s = store(&t);
        fs::create_dir_all(s.dir()).unwrap();
        fs::set_permissions(s.dir(), fs::Permissions::from_mode(0o755)).unwrap();
        s.record("k", "k", run(End::Exit, 100), NOW, WAIT).unwrap();
        assert_eq!(mode(s.dir()), 0o700);
    }

    #[test]
    fn symlinked_file_is_not_followed() {
        let t = TestDir::new("hist-link");
        let s = store(&t);
        fs::create_dir_all(s.dir()).unwrap();
        let target = t.path("target.json");
        let mut other = History::default();
        other.kinds.insert(
            "other".into(),
            Kind {
                last_seen: time::format(NOW),
                runs: vec![run(End::Exit, 100)],
            },
        );
        let good = serde_json::to_string(&other).unwrap();
        fs::write(&target, &good).unwrap();
        std::os::unix::fs::symlink(&target, s.dir().join("kinds.json")).unwrap();
        std::os::unix::fs::symlink(&target, s.dir().join("kinds.json.tmp")).unwrap();
        assert_eq!(s.read(), History::default());
        s.record("k", "k", run(End::Exit, 100), NOW, WAIT).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), good);
        assert!(
            fs::symlink_metadata(s.dir().join("kinds.json"))
                .unwrap()
                .is_file()
        );
    }

    #[test]
    fn symlinked_folder_or_lock_is_refused() {
        let t = TestDir::new("hist-linkdir");
        fs::create_dir_all(t.path("real")).unwrap();
        std::os::unix::fs::symlink(t.path("real"), t.path("state")).unwrap();
        assert!(
            store(&t)
                .record("k", "k", run(End::Exit, 100), NOW, WAIT)
                .is_err()
        );
        assert!(!t.path("real/kinds.json").exists());

        let t = TestDir::new("hist-linklock");
        let s = store(&t);
        fs::create_dir_all(s.dir()).unwrap();
        std::os::unix::fs::symlink(t.path("elsewhere"), s.dir().join("kinds.lock")).unwrap();
        assert!(s.record("k", "k", run(End::Exit, 100), NOW, WAIT).is_err());
        assert!(!t.path("elsewhere").exists());
    }

    #[test]
    fn fifo_does_not_hang() {
        let t = TestDir::new("hist-fifo");
        let s = store(&t);
        fs::create_dir_all(s.dir()).unwrap();
        let st = std::process::Command::new("/usr/bin/mkfifo")
            .arg(s.dir().join("kinds.json"))
            .status()
            .unwrap();
        assert!(st.success());
        assert_eq!(s.read(), History::default());
        // A FIFO lock is refused, and does not hang either.
        fs::remove_file(s.dir().join("kinds.json")).unwrap();
        mkfifo(&s.dir().join("kinds.lock"));
        assert!(s.record("k", "k", run(End::Exit, 100), NOW, WAIT).is_err());
    }

    /// Runs `swap` and `work` over and over, each in its own thread, for
    /// about a second. `work` must not hang.
    fn race(swap: impl Fn() + Send + 'static, work: impl Fn() + Send + 'static) {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        let stop = Arc::new(AtomicBool::new(false));
        let swapper = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    swap();
                }
            })
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    work();
                }
                let _ = tx.send(());
            })
        };
        std::thread::sleep(Duration::from_secs(1));
        stop.store(true, Ordering::Relaxed);
        swapper.join().unwrap();
        assert!(
            rx.recv_timeout(Duration::from_secs(3)).is_ok(),
            "the worker hangs"
        );
        worker.join().unwrap();
    }

    fn mkfifo(p: &Path) {
        let st = std::process::Command::new("/usr/bin/mkfifo")
            .arg(p)
            .status()
            .unwrap();
        assert!(st.success());
    }

    #[test]
    fn file_swapped_while_read_is_never_followed_and_never_hangs() {
        let t = TestDir::new("hist-race-read");
        let s = store(&t);
        fs::create_dir_all(s.dir()).unwrap();
        let mut other = History::default();
        other.kinds.insert(
            "other".into(),
            Kind {
                last_seen: time::format(NOW),
                runs: vec![run(End::Exit, 100)],
            },
        );
        fs::write(t.path("other.json"), serde_json::to_string(&other).unwrap()).unwrap();
        fs::write(t.path("good.json"), "{\"version\":1,\"kinds\":{}}").unwrap();
        mkfifo(&t.path("fifo"));
        let (dir, root, state) = (s.dir().to_path_buf(), t.path(""), t.path("state"));
        let followed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen = followed.clone();
        race(
            move || {
                let file = dir.join("kinds.json");
                for (i, from) in ["good.json", "fifo"].into_iter().enumerate() {
                    let tmp = dir.join(format!("swap{i}"));
                    let _ = fs::hard_link(root.join(from), &tmp);
                    let _ = fs::rename(&tmp, &file);
                }
                let _ = std::os::unix::fs::symlink(root.join("other.json"), dir.join("swap2"));
                let _ = fs::rename(dir.join("swap2"), &file);
            },
            move || {
                if Store::new(state.clone()).read().kinds.contains_key("other") {
                    seen.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            },
        );
        assert!(
            !followed.load(std::sync::atomic::Ordering::Relaxed),
            "a symlink was followed"
        );
    }

    #[test]
    fn lock_swapped_for_a_symlink_is_never_followed() {
        let t = TestDir::new("hist-race-lock");
        let s = store(&t);
        s.record("k", "k", run(End::Exit, 100), NOW, WAIT).unwrap();
        let (dir, state, elsewhere) = (s.dir().to_path_buf(), t.path("state"), t.path("elsewhere"));
        let target = elsewhere.clone();
        race(
            move || {
                let lock = dir.join("kinds.lock");
                let _ = fs::write(dir.join("swap0"), "");
                let _ = fs::rename(dir.join("swap0"), &lock);
                let _ = std::os::unix::fs::symlink(&target, dir.join("swap1"));
                let _ = fs::rename(dir.join("swap1"), &lock);
            },
            move || {
                let _ = Store::new(state.clone()).lock(WAIT);
            },
        );
        assert!(!elsewhere.exists(), "the lock followed a symlink");
    }

    #[test]
    fn too_big_file_reads_empty() {
        let t = TestDir::new("hist-big");
        let s = store(&t);
        fs::create_dir_all(s.dir()).unwrap();
        // A valid file with one kind, padded past the cap.
        let mut h = History::default();
        h.kinds.insert(
            "k".into(),
            Kind {
                last_seen: time::format(NOW),
                runs: vec![run(End::Exit, 100)],
            },
        );
        let mut bytes = serde_json::to_vec(&h).unwrap();
        bytes.extend(std::iter::repeat_n(b' ', 9 << 20));
        fs::write(s.dir().join("kinds.json"), bytes).unwrap();
        assert!(fs::metadata(s.dir().join("kinds.json")).unwrap().len() > 8 << 20);
        assert_eq!(s.read(), History::default());
    }

    #[test]
    fn held_lock_times_out() {
        let t = TestDir::new("hist-lock");
        let s = store(&t);
        s.record("k", "k", run(End::Exit, 100), NOW, WAIT).unwrap();
        let lock = File::open(s.dir().join("kinds.lock")).unwrap();
        lock.lock().unwrap();
        let t0 = Instant::now();
        let r = s.record(
            "k",
            "k",
            run(End::Exit, 100),
            NOW,
            Duration::from_millis(200),
        );
        assert!(r.is_err());
        assert!(t0.elapsed() < Duration::from_secs(1));
        drop(lock);
        assert!(s.record("k", "k", run(End::Exit, 100), NOW, WAIT).unwrap());
    }

    #[test]
    fn twenty_writers_at_once() {
        let t = TestDir::new("hist-threads");
        let dir = t.path("state");
        let handles: Vec<_> = (0..20)
            .map(|i| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    Store::new(dir)
                        .record(
                            &format!("kind {i}"),
                            "tool",
                            run(End::Exit, 100),
                            NOW,
                            Duration::from_secs(10),
                        )
                        .unwrap()
                })
            })
            .collect();
        for h in handles {
            assert!(h.join().unwrap());
        }
        assert_eq!(Store::new(dir).read().kinds.len(), 20);
    }
}
