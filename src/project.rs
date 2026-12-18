//! The project part of a key (plan 4.1 step 9): the folder name of the main
//! git repo. Worktrees share it.

use std::io::Read;
use std::path::{Path, PathBuf};

/// The project of a working folder, or `None` outside a git repo.
#[must_use]
pub fn project(cwd: &Path) -> Option<String> {
    if !cwd.is_absolute() {
        return None;
    }
    let dir = cwd.ancestors().find(|d| d.join(".git").exists())?;
    let git = dir.join(".git");
    let root = if git.is_file() {
        main_repo(dir, &git).unwrap_or_else(|| dir.to_path_buf())
    } else {
        dir.to_path_buf()
    };
    let name = root.file_name()?.to_string_lossy();
    Some(
        name.chars()
            .map(|c| if c.is_control() { '?' } else { c })
            .collect(),
    )
}

/// For a worktree: `gitdir: <main>/.git/worktrees/<name>` gives `<main>`.
fn main_repo(dir: &Path, git: &Path) -> Option<PathBuf> {
    let mut text = String::new();
    std::fs::File::open(git)
        .ok()?
        .take(4096)
        .read_to_string(&mut text)
        .ok()?;
    let gitdir = text.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
    let gitdir = dir.join(gitdir);
    let (main, _) = gitdir.to_str()?.split_once("/.git/worktrees/")?;
    Some(PathBuf::from(main))
}

/// The command key in a full key: the part after `<project>: `.
#[must_use]
pub fn command_part(full_key: &str) -> &str {
    full_key.split_once(": ").map_or(full_key, |(_, c)| c)
}

/// The full key: `<project>: <command key>`, or the command key alone.
#[must_use]
pub fn full_key(project: Option<&str>, command_key: &str) -> String {
    match project {
        Some(p) => format!("{p}: {command_key}"),
        None => command_key.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;
    use std::fs;

    #[test]
    fn git_folder() {
        let t = TestDir::new("project-git");
        fs::create_dir_all(t.path("halo-client-db/.git")).unwrap();
        fs::create_dir_all(t.path("halo-client-db/ios/Pods")).unwrap();
        assert_eq!(
            project(&t.path("halo-client-db/ios/Pods")).as_deref(),
            Some("halo-client-db")
        );
        assert_eq!(
            project(&t.path("halo-client-db")).as_deref(),
            Some("halo-client-db")
        );
    }

    #[test]
    fn worktree_file() {
        let t = TestDir::new("project-worktree");
        fs::create_dir_all(t.path("main-repo/.git/worktrees/wt1")).unwrap();
        fs::create_dir_all(t.path("wt1/src")).unwrap();
        let gitdir = t.path("main-repo/.git/worktrees/wt1");
        fs::write(
            t.path("wt1/.git"),
            format!("gitdir: {}\n", gitdir.display()),
        )
        .unwrap();
        assert_eq!(project(&t.path("wt1/src")).as_deref(), Some("main-repo"));
    }

    #[test]
    fn other_git_file_uses_its_folder() {
        // A submodule: a relative gitdir, not in a worktrees folder.
        let t = TestDir::new("project-submodule");
        fs::create_dir_all(t.path("super/.git/modules/sub")).unwrap();
        fs::create_dir_all(t.path("super/sub")).unwrap();
        fs::write(t.path("super/sub/.git"), "gitdir: ../.git/modules/sub\n").unwrap();
        assert_eq!(project(&t.path("super/sub")).as_deref(), Some("sub"));
        // A broken file still names its folder.
        fs::create_dir_all(t.path("odd")).unwrap();
        fs::write(t.path("odd/.git"), "nonsense").unwrap();
        assert_eq!(project(&t.path("odd")).as_deref(), Some("odd"));
    }

    #[test]
    fn no_git() {
        assert_eq!(project(Path::new("/no-such-folder-longrun/a/b")), None);
        assert_eq!(project(Path::new("relative/path")), None);
        assert_eq!(project(Path::new("")), None);
        assert_eq!(project(Path::new("/")), None);
    }

    #[test]
    fn control_characters_are_replaced() {
        let t = TestDir::new("project-ctrl");
        fs::create_dir_all(t.path("a\u{1b}b/.git")).unwrap();
        assert_eq!(project(&t.path("a\u{1b}b")).as_deref(), Some("a?b"));
    }

    #[test]
    fn command_parts() {
        assert_eq!(command_part("halo-client-db: yarn check"), "yarn check");
        assert_eq!(command_part("p: tool sub: x"), "tool sub: x");
        assert_eq!(command_part("yarn check"), "yarn check");
    }

    #[test]
    fn keys() {
        assert_eq!(
            full_key(Some("halo-client-db"), "yarn check"),
            "halo-client-db: yarn check"
        );
        assert_eq!(full_key(None, "yarn check"), "yarn check");
    }
}
