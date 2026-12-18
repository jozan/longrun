//! Test folders under `target/test-tmp`, removed when dropped.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

pub struct TestDir(PathBuf);

impl TestDir {
    pub fn new(name: &str) -> Self {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-tmp")
            .join(format!("{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TestDir(dir)
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Shell-hostile text for property tests.
pub fn nasty(max: usize) -> impl proptest::strategy::Strategy<Value = String> {
    use proptest::prelude::*;
    const PIECES: &[&str] = &[
        "'",
        "\"",
        "\\",
        "$",
        "(",
        ")",
        "`",
        "\n",
        " ",
        ";",
        "&",
        "|",
        "<",
        ">",
        "!",
        "*",
        "?",
        "#",
        "~",
        "{",
        "}",
        "[",
        "]",
        "%",
        "^",
        "=",
        "-",
        "--x",
        "a",
        "B",
        "7",
        "é",
        "日",
        "\t",
        "\r",
        "'\\''",
        "$(",
        "${",
        "<<EOF\n",
        "\nEOF\n",
        "&&",
        "||",
        "2>&1",
        "\u{1}",
        "\u{7f}",
        "x y",
        "%s",
        "\\n",
        "$'",
        "\u{1b}[0m",
        "make",
        "timeout 5 ",
    ];
    prop::collection::vec(prop::sample::select(PIECES), 0..max).prop_map(|v| v.concat())
}
