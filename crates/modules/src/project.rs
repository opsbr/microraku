//! The project side of ADR 0013's interface between the phases, from the
//! `dist` crate (owned by `microraku pkg`): the lock, versions and their
//! matching, identities and the file layout are `dist`'s; this module adds
//! only what the compiler needs on top:
//!
//! * [`find_project_root`] runs `dist`'s root walk and expresses the result
//!   from the start directory, so messages keep relative paths (`lib/Foo`,
//!   `../lib`), as Rakudo's do;
//! * [`owned_by_me`] guards the implicit `lib/` of the project root.
//!
//! The lock is untrusted input (it comes with the repository): `dist`'s
//! reader validates every value the compiler turns into a path (`sha256`,
//! `provides`), and [`dist::LockedPackage::verify_installed`] checks the
//! installed files against the list `pkg` wrote when it stored them, so a
//! crafted lock or a changed cache cannot make the compiler read outside
//! `.microraku/dists/<sha256>/` or compile files `pkg` did not install.

use std::path::{Path, PathBuf};

pub use dist::lock::regular_file_under;
pub use dist::{Lock, LockedPackage, Version, VersionSpec, CACHE_DIR, LOCK_FILE, MANIFEST_FILE};

/// The project root for a program in `start` ([`dist::find_project_root`]:
/// the first directory from `start` up holding `microraku.lock` or
/// `META6.json`, stopping at `.git`, `$HOME`, another user's directory and
/// the filesystem root; `start` itself without a match), as a path from
/// `start` (`.`, `..`, `../..`) when `start` is relative.
pub fn find_project_root(start: &Path) -> PathBuf {
    let start = if start.as_os_str().is_empty() {
        Path::new(".")
    } else {
        start
    };
    // Canonical first, so `..` parts walk the real parents.
    let abs = std::fs::canonicalize(start).unwrap_or_else(|_| start.to_path_buf());
    let found = dist::find_project_root(&abs);
    if start.is_absolute() {
        return found;
    }
    relative_to_start(start, &abs, &found)
}

/// `found` (an ancestor of `abs`, the canonical `start`) expressed from
/// `start`, so messages keep relative paths (`../lib`, not `/home/...`).
fn relative_to_start(start: &Path, abs: &Path, found: &Path) -> PathBuf {
    let mut up = PathBuf::from(start);
    let mut cur = abs;
    while cur != found {
        up.push("..");
        match cur.parent() {
            Some(p) => cur = p,
            None => return found.to_path_buf(),
        }
    }
    normalize(&up)
}

/// Removes `a/..` pairs and `.` parts lexically (`t/spec/../..` → `.`).
fn normalize(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out: Vec<Component<'_>> = Vec::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => match out.last() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                _ => out.push(c),
            },
            other => out.push(other),
        }
    }
    let r: PathBuf = out.iter().collect();
    if r.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        r
    }
}

/// True if the current user owns `dir` (Unix; elsewhere always true). The
/// implicit `lib/` of a directory the user does not own is not searched (a
/// shared `/tmp` must not supply modules).
#[cfg(unix)]
pub fn owned_by_me(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    // The effective uid without libc: the owner of our own process
    // directory.
    let me = match std::fs::metadata("/proc/self") {
        Ok(m) => m.uid(),
        Err(_) => return true,
    };
    match std::fs::metadata(dir) {
        Ok(m) => m.uid() == me,
        Err(_) => false,
    }
}

#[cfg(not(unix))]
pub fn owned_by_me(_dir: &Path) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_roots_stay_relative() {
        let t = std::env::temp_dir().join(format!("modules-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("app/src/deep")).unwrap();
        std::fs::write(t.join("app/META6.json"), "{}").unwrap();
        let abs = std::fs::canonicalize(t.join("app/src/deep")).unwrap();
        assert_eq!(
            relative_to_start(Path::new("src/deep"), &abs, &std::fs::canonicalize(t.join("app")).unwrap()),
            PathBuf::from(".")
        );
        assert_eq!(
            relative_to_start(Path::new("deep"), &abs, &std::fs::canonicalize(t.join("app")).unwrap()),
            PathBuf::from("..")
        );
        // Absolute starts give absolute roots.
        assert_eq!(
            find_project_root(&abs),
            std::fs::canonicalize(t.join("app")).unwrap()
        );
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn normalize_removes_pairs() {
        assert_eq!(normalize(Path::new("t/spec/../..")), PathBuf::from("."));
        assert_eq!(normalize(Path::new("./a/../../b")), PathBuf::from("../b"));
    }
}
