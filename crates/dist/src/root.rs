//! Finding the project root (ADR 0013, "Finding modules", with the phase-2
//! changes).

use std::path::{Path, PathBuf};

use crate::{LOCK_FILE, MANIFEST_FILE};

/// The project root for a program in (or a REPL started in) `start`.
///
/// Walks from `start` up to the first directory holding `microraku.lock`
/// or `META6.json` (regular files) and returns it. The walk stops without
/// a match, returning `start`:
///
/// * after a directory holding `.git` (a directory, or the file a git
///   worktree has): a repository is never part of a project above it;
/// * after the user's home directory (`$HOME`, `%USERPROFILE%`);
/// * on Unix, before a directory owned by another user than `start`'s
///   owner: markers in shared directories such as `/tmp` or `/home`, which
///   another user can plant, are never used;
/// * at the filesystem root.
///
/// `start` is made absolute first (relative to the current directory);
/// symbolic links are not resolved.
pub fn find_project_root(start: &Path) -> PathBuf {
    let start = if start.is_absolute() {
        start.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|d| d.join(start))
            .unwrap_or_else(|_| start.to_path_buf())
    };
    let home = home_dir();
    let owner = owner_of(&start);
    let mut dir: &Path = &start;
    loop {
        if owner.is_some() && owner_of(dir) != owner {
            break;
        }
        for marker in [LOCK_FILE, MANIFEST_FILE] {
            if std::fs::symlink_metadata(dir.join(marker)).is_ok_and(|m| m.is_file()) {
                return dir.to_path_buf();
            }
        }
        if dir.join(".git").exists() || home.as_deref() == Some(dir) {
            break;
        }
        match dir.parent() {
            Some(p) => dir = p,
            None => break,
        }
    }
    start
}

fn home_dir() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

#[cfg(unix)]
fn owner_of(p: &Path) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(p).ok().map(|m| m.uid())
}

#[cfg(not(unix))]
fn owner_of(_: &Path) -> Option<u32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dist-root-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn finds_the_nearest_marker() {
        let t = tmp("near");
        std::fs::create_dir_all(t.join("app/src/deep")).unwrap();
        std::fs::write(t.join("app/META6.json"), "{}").unwrap();
        assert_eq!(find_project_root(&t.join("app/src/deep")), t.join("app"));
        std::fs::write(t.join("app/src/microraku.lock"), "").unwrap();
        assert_eq!(
            find_project_root(&t.join("app/src/deep")),
            t.join("app/src")
        );
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn stops_at_git_and_falls_back_to_start() {
        let t = tmp("git");
        std::fs::create_dir_all(t.join("repo/sub")).unwrap();
        std::fs::write(t.join("META6.json"), "{}").unwrap();
        // A worktree's .git is a file.
        std::fs::write(t.join("repo/.git"), "gitdir: elsewhere").unwrap();
        assert_eq!(find_project_root(&t.join("repo/sub")), t.join("repo/sub"));
        std::fs::remove_file(t.join("repo/.git")).unwrap();
        assert_eq!(find_project_root(&t.join("repo/sub")), t);
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn a_marker_directory_is_not_a_marker() {
        let t = tmp("dirmarker");
        std::fs::create_dir_all(t.join("a/META6.json")).unwrap();
        std::fs::write(t.join("a/.git"), "").unwrap();
        assert_eq!(find_project_root(&t.join("a")), t.join("a"));
        std::fs::remove_dir_all(&t).unwrap();
    }
}
