//! Small filesystem and process helpers shared by the subcommands.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Name of the interpreter binary built by `port-host`.
pub const MICRORAKU_BIN: &str = "microraku";

/// Returns the repository root.
///
/// `MICRORAKU_ROOT` overrides it; otherwise it is two levels above this
/// crate's manifest directory (`crates/xtask`).
pub fn repo_root() -> PathBuf {
    if let Some(root) = env::var_os("MICRORAKU_ROOT") {
        return absolute(Path::new(&root));
    }
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Locates the `microraku` binary.
///
/// Order: `explicit` (a `--bin` flag), `$MICRORAKU_BIN`, then
/// `test-fast/` and `debug/` under `$CARGO_TARGET_DIR` (if set) and under
/// `<root>/target`. Returns `None` when nothing executable is found. An
/// explicit path is resolved with [`resolve_program`].
pub fn find_microraku(root: &Path, explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return Some(resolve_program(p));
    }
    if let Some(p) = env::var_os("MICRORAKU_BIN") {
        if !p.is_empty() {
            return Some(resolve_program(Path::new(&p)));
        }
    }
    let mut target_dirs = Vec::new();
    if let Some(dir) = env::var_os("CARGO_TARGET_DIR") {
        // Like cargo, a relative CARGO_TARGET_DIR is relative to the cwd.
        target_dirs.push(absolute(Path::new(&dir)));
    }
    target_dirs.push(root.join("target"));
    for dir in target_dirs {
        for profile in ["test-fast", "debug"] {
            let candidate = dir.join(profile).join(exe_name(MICRORAKU_BIN));
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// Checks that `binary` is a working interpreter, not a stub: it must print
/// `1` and exit 0 for `-e 'say 1'` within 10 seconds. Returns why not.
///
/// `roast` and `difftest` use this to print `SKIP` instead of failing every
/// case while `port-host` is still a placeholder (before M1).
pub fn probe_microraku(binary: &Path) -> Result<(), String> {
    let mut cmd = std::process::Command::new(binary);
    cmd.args(["-e", "say 1"]);
    let out = crate::runner::run_split(cmd, std::time::Duration::from_secs(10));
    if out.success() && out.stdout.trim() == "1" {
        return Ok(());
    }
    let mut why = format!("`{} -e 'say 1'`: {}", binary.display(), out.describe_exit());
    if let Some(line) = out
        .stderr
        .lines()
        .chain(out.stdout.lines())
        .find(|l| !l.trim().is_empty())
    {
        why.push_str(": ");
        why.push_str(&truncate(line.trim(), 100));
    }
    Err(why)
}

/// Resolves a program given on the command line or in the environment so it
/// can be run from any working directory: a bare name (`raku`) is looked up
/// on `PATH` (and kept as-is if not found), anything with a directory part is
/// made absolute against the current directory.
pub fn resolve_program(p: &Path) -> PathBuf {
    if p.components().count() == 1 && !p.is_absolute() {
        if let Some(name) = p.to_str() {
            return which(name).unwrap_or_else(|| p.to_path_buf());
        }
    }
    absolute(p)
}

/// Searches `PATH` for an executable called `name`.
pub fn which(name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    env::split_paths(&path)
        .map(|dir| dir.join(exe_name(name)))
        .find(|p| is_executable(p))
}

fn exe_name(name: &str) -> String {
    format!("{name}{}", env::consts::EXE_SUFFIX)
}

/// True if `path` is a regular file that the current user may execute.
pub fn is_executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Collects files under `paths` (files are taken as-is, directories are
/// walked recursively) whose extension is one of `exts`. The paths are made
/// absolute (so they stay valid for a child run in another directory), sorted
/// and deduplicated.
pub fn collect_files(paths: &[PathBuf], exts: &[&str]) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for p in paths {
        let meta = fs::metadata(p)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", p.display())))?;
        if meta.is_dir() {
            walk(&absolute(p), exts, &mut out)?;
        } else {
            out.push(absolute(p));
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

fn walk(dir: &Path, exts: &[&str], out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            walk(&path, exts, out)?;
        } else if path
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|e| exts.contains(&e))
        {
            out.push(path);
        }
    }
    Ok(())
}

/// Displays `path` relative to `root` when it lies inside it.
pub fn display_rel(root: &Path, path: &Path) -> String {
    let abs = absolute(path);
    let root_abs = absolute(root);
    match abs.strip_prefix(&root_abs) {
        Ok(rel) => rel.display().to_string(),
        Err(_) => path.display().to_string(),
    }
}

/// Makes `path` absolute against the current directory without resolving
/// symlinks, and canonicalises it when possible.
pub fn absolute(path: &Path) -> PathBuf {
    if let Ok(p) = fs::canonicalize(path) {
        return p;
    }
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .map(|d| d.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

/// 64-bit FNV-1a over a sequence of byte slices.
pub fn fnv1a64(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for &b in *part {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        // Separator so ("ab", "c") and ("a", "bc") hash differently.
        h ^= 0xff;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Normalises a relative path written by hand in a list file (roast
/// whitelist, side file): strips leading `./` and turns `\` into `/`, so
/// `./S02-types/x.t` and `S02-types/x.t` compare equal.
pub fn normalize_rel(path: &str) -> String {
    let mut p = path.trim();
    while let Some(rest) = p.strip_prefix("./") {
        p = rest.trim_start_matches('/');
    }
    p.replace('\\', "/")
}

/// Truncates `s` to at most `max` characters, appending `...` when cut.
pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

/// Reads a whole file, returning `None` if it does not exist.
pub fn read_optional(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Number of worker threads to use by default.
pub fn default_jobs() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
}

#[cfg(test)]
pub(crate) mod testutil {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A fresh, empty temporary directory removed on drop.
    pub struct TempDir(pub PathBuf);

    impl TempDir {
        pub fn new(tag: &str) -> TempDir {
            static N: AtomicUsize = AtomicUsize::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("xtask-test-{tag}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }

        pub fn path(&self) -> &std::path::Path {
            &self.0
        }

        /// Writes `contents` to `rel` (creating parent directories).
        pub fn write(&self, rel: &str, contents: &str) -> PathBuf {
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, contents).unwrap();
            p
        }

        /// Writes an executable shell script.
        #[cfg(unix)]
        pub fn script(&self, rel: &str, body: &str) -> PathBuf {
            use std::os::unix::fs::PermissionsExt;
            let p = self.write(rel, &format!("#!/bin/sh\n{body}\n"));
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::TempDir;
    use super::*;

    #[test]
    fn collect_files_walks_and_filters() {
        let t = TempDir::new("collect");
        t.write("a/x.raku", "");
        t.write("a/b/y.raku", "");
        t.write("a/b/z.txt", "");
        let files = collect_files(&[t.path().join("a")], &["raku"]).unwrap();
        let names: Vec<_> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap().to_string())
            .collect();
        assert_eq!(names, ["y.raku", "x.raku"]);
    }

    #[test]
    fn collect_files_reports_missing_path() {
        let t = TempDir::new("missing");
        assert!(collect_files(&[t.path().join("nope")], &["raku"]).is_err());
    }

    #[test]
    fn fnv_separates_parts() {
        assert_ne!(fnv1a64(&[b"ab", b"c"]), fnv1a64(&[b"a", b"bc"]));
        assert_eq!(fnv1a64(&[b"x"]), fnv1a64(&[b"x"]));
    }

    #[test]
    fn truncate_counts_chars() {
        assert_eq!(truncate("hello", 10), "hello");
        assert_eq!(truncate("hello world", 8), "hello...");
    }

    #[test]
    fn display_rel_strips_root() {
        let t = TempDir::new("rel");
        let f = t.write("t/spec/a.raku", "");
        assert_eq!(display_rel(t.path(), &f), "t/spec/a.raku");
    }
}
