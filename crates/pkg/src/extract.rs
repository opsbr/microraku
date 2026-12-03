//! Verifying, unpacking and storing a distribution tarball (ADR 0013,
//! "Fetching and extracting", with the phase-2 changes).
//!
//! Tarballs are untrusted. The steps, each of which can refuse it:
//!
//! 1. [`verify_tarball`]: size limit; SHA-1 equals the registry path's
//!    basename (the content address); SHA-256 equals the lock's, when
//!    there is one; gzip magic; the gzip trailer's uncompressed size
//!    (ISIZE) within the limit.
//! 2. `tar -tzf -` (the archive on stdin, so a `:` in a path is never read
//!    as a remote host by GNU tar): entry count, name length, no absolute
//!    name, no `..` component. This is advisory (GNU tar escapes names,
//!    bsdtar does not, and the listing hides link targets); step 4 is the
//!    real defence.
//! 3. `tar -xzof -` into a fresh directory under `.microraku/tmp/`, killed
//!    after the time limit or when the directory grows past the size
//!    limit (polled).
//! 4. A walk with `symlink_metadata` (never following links): any symbolic
//!    link, hard link (`nlink > 1`, Unix), device, FIFO or socket refuses
//!    the archive; total size and entry count are re-checked.
//! 5. `META6.json` at the extracted root, or the root holds exactly one
//!    entry, a directory holding `META6.json` (Zeco's rule: fez's `dist/`,
//!    mi6's `Name-Version/`, flat); it must agree with the index or lock
//!    on name, version, auth, api, `microraku.min-version`, `provides` and
//!    dependencies; every `provides` path names a regular file reached
//!    without a link.
//! 6. Only `META6.json` and the `provides` files are copied (fresh files,
//!    default permissions) into a staging directory with a file list of
//!    their SHA-256s, which is renamed to `.microraku/dists/<sha256>/` in
//!    one step. The extraction directory is removed.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use dist::sha::{file_digests, sha256_hex};
use dist::{rules, Version, DISTS_DIR, FILES_MANIFEST, MANIFEST_FILE};

use crate::deps::{parse_depends, Dep};
use crate::index::{api_of, min_version_of, provides_of, temp_path};
use crate::json;
use crate::settings::{Limits, Settings};

/// What the archive's META6.json must say.
pub struct Expect<'a> {
    /// Distribution name.
    pub name: &'a str,
    /// Version (compared as text).
    pub version: &'a Version,
    /// Auth.
    pub auth: &'a str,
    /// Api.
    pub api: Option<&'a Version>,
    /// `microraku.min-version`.
    pub min_version: &'a Version,
    /// Module → path (any order).
    pub provides: &'a [(String, String)],
    /// Checks the archive's dependencies (the index's, or the lock's
    /// resolved ones).
    pub depends: &'a dyn Fn(&[Dep]) -> Result<(), String>,
}

/// Step 1: checks a downloaded tarball and returns its SHA-256.
pub fn verify_tarball(
    file: &Path,
    sha1: &str,
    sha256: Option<&str>,
    limits: &Limits,
) -> Result<String, String> {
    let len = std::fs::metadata(file)
        .map_err(|e| format!("{}: {e}", file.display()))?
        .len();
    if len > limits.max_tarball {
        return Err(format!(
            "the tarball is larger than {} bytes",
            limits.max_tarball
        ));
    }
    let (got1, got256, _) = file_digests(file).map_err(|e| format!("{}: {e}", file.display()))?;
    if got1 != sha1 {
        return Err(format!(
            "the download does not match its content address (sha1 {got1}, expected {sha1})"
        ));
    }
    if let Some(want) = sha256 {
        if got256 != want {
            return Err(format!(
                "the download's sha256 {got256} does not match microraku.lock ({want}); refusing to install"
            ));
        }
    }
    let mut f = std::fs::File::open(file).map_err(|e| e.to_string())?;
    let mut magic = [0u8; 2];
    if len < 20 || f.read_exact(&mut magic).is_err() || magic != [0x1f, 0x8b] {
        return Err("the download is not a gzip file".into());
    }
    let bytes = std::fs::read(file).map_err(|e| e.to_string())?;
    let isize = u32::from_le_bytes(bytes[bytes.len() - 4..].try_into().unwrap_or([0; 4]));
    if isize as u64 > limits.max_unpacked {
        return Err(format!(
            "the archive unpacks to {isize} bytes, more than the {} allowed",
            limits.max_unpacked
        ));
    }
    Ok(got256)
}

/// Total size and entry count of a directory tree, without following
/// links; stops counting once over `stop_after` bytes.
fn tree_size(dir: &Path, stop_after: u64) -> (u64, usize) {
    let mut total = 0u64;
    let mut count = 0usize;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            count += 1;
            if let Ok(m) = std::fs::symlink_metadata(e.path()) {
                total += m.len();
                if m.is_dir() {
                    stack.push(e.path());
                }
            }
            if total > stop_after {
                return (total, count);
            }
        }
    }
    (total, count)
}

/// Runs tar with the tarball on stdin. Returns stdout (when captured, at
/// most 1 MiB). Kills tar after the time limit, when stdout overflows, or
/// when `watch` grows past the size limit or entry count.
fn run_tar(
    settings: &Settings,
    args: &[OsString],
    tarball: &Path,
    capture: bool,
    watch: Option<&Path>,
) -> Result<Vec<u8>, String> {
    const MAX_LISTING: usize = 1024 * 1024;
    let limits = &settings.limits;
    let stdin = std::fs::File::open(tarball).map_err(|e| format!("{}: {e}", tarball.display()))?;
    let mut cmd = Command::new(&settings.tar);
    cmd.args(args)
        .stdin(Stdio::from(stdin))
        .stdout(if capture {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!(
                "{} not found on PATH (needed to unpack packages)",
                settings.tar
            )
        } else {
            format!("cannot run {}: {e}", settings.tar)
        }
    })?;
    let overflow = Arc::new(AtomicBool::new(false));
    let out_thread = child.stdout.take().map(|mut out| {
        let overflow = overflow.clone();
        std::thread::spawn(move || {
            let mut kept = Vec::new();
            let mut buf = [0u8; 8192];
            while let Ok(n) = out.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if kept.len() + n > MAX_LISTING {
                    overflow.store(true, Ordering::Relaxed);
                } else {
                    kept.extend_from_slice(&buf[..n]);
                }
            }
            kept
        })
    });
    let err_thread = child.stderr.take().map(|mut err| {
        std::thread::spawn(move || {
            let mut kept = Vec::new();
            let mut buf = [0u8; 4096];
            while let Ok(n) = err.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if kept.len() < 4096 {
                    kept.extend_from_slice(&buf[..n]);
                }
            }
            kept
        })
    });
    let start = Instant::now();
    let mut last_watch = Instant::now();
    let mut killed: Option<String> = None;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) => {}
            Err(e) => {
                killed = Some(format!("waiting for tar: {e}"));
                break None;
            }
        }
        if start.elapsed() > limits.tar_timeout {
            killed = Some(format!(
                "tar took longer than {} s",
                limits.tar_timeout.as_secs()
            ));
        } else if overflow.load(Ordering::Relaxed) {
            killed = Some("the archive listing is larger than 1 MiB".into());
        } else if let Some(dir) = watch {
            if last_watch.elapsed() >= Duration::from_millis(50) {
                last_watch = Instant::now();
                let (size, count) = tree_size(dir, limits.max_unpacked);
                if size > limits.max_unpacked {
                    killed = Some(format!(
                        "the archive unpacks to more than {} bytes",
                        limits.max_unpacked
                    ));
                } else if count > limits.max_entries {
                    killed = Some(format!(
                        "the archive has more than {} entries",
                        limits.max_entries
                    ));
                }
            }
        }
        if killed.is_some() {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let stdout = out_thread.and_then(|t| t.join().ok()).unwrap_or_default();
    let stderr = err_thread.and_then(|t| t.join().ok()).unwrap_or_default();
    if let Some(why) = killed {
        return Err(why);
    }
    match status {
        Some(s) if s.success() => Ok(stdout),
        _ => {
            let e = String::from_utf8_lossy(&stderr);
            let line = e
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("failed")
                .trim()
                .to_string();
            let line = crate::text::one_line(&line, 200);
            Err(format!("tar cannot unpack the archive: {line}"))
        }
    }
}

/// Step 2: the advisory name check over `tar -tzf -` output.
pub fn check_listing(listing: &[u8], limits: &Limits) -> Result<(), String> {
    let text = String::from_utf8_lossy(listing);
    let mut count = 0;
    for name in text.lines() {
        count += 1;
        if count > limits.max_entries {
            return Err(format!(
                "the archive has more than {} entries",
                limits.max_entries
            ));
        }
        if name.len() > limits.max_name {
            return Err(format!(
                "the archive has a name longer than {} bytes",
                limits.max_name
            ));
        }
        let b = name.as_bytes();
        let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
        if name.starts_with('/') || name.starts_with('\\') || drive {
            return Err(format!(
                "the archive has an absolute name ({})",
                short(name)
            ));
        }
        if name.split(['/', '\\']).any(|c| c == "..") {
            return Err(format!(
                "the archive has a name with '..' ({})",
                short(name)
            ));
        }
    }
    Ok(())
}

fn short(s: &str) -> String {
    let t: String = s
        .chars()
        .take(80)
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    if t.len() < s.len() {
        format!("{t}...")
    } else {
        t
    }
}

/// Step 4: refuses links and special files; checks size and count.
fn walk(
    dir: &Path,
    rel: &str,
    depth: usize,
    limits: &Limits,
    total: &mut u64,
    count: &mut usize,
) -> Result<(), String> {
    if depth > 64 {
        return Err("the archive nests directories too deeply".into());
    }
    let rd = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        let rel = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        *count += 1;
        if *count > limits.max_entries {
            return Err(format!(
                "the archive has more than {} entries",
                limits.max_entries
            ));
        }
        let m = std::fs::symlink_metadata(e.path()).map_err(|err| format!("{rel}: {err}"))?;
        let ft = m.file_type();
        if ft.is_symlink() {
            return Err(format!(
                "the archive contains a symbolic link ({}); refusing to install",
                short(&rel)
            ));
        } else if ft.is_dir() {
            walk(&e.path(), &rel, depth + 1, limits, total, count)?;
        } else if ft.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if m.nlink() > 1 {
                    return Err(format!(
                        "the archive contains a hard link ({}); refusing to install",
                        short(&rel)
                    ));
                }
            }
            *total += m.len();
            if *total > limits.max_unpacked {
                return Err(format!(
                    "the archive unpacks to more than {} bytes",
                    limits.max_unpacked
                ));
            }
        } else {
            return Err(format!(
                "the archive contains a special file ({}: a device, FIFO or socket); refusing to install",
                short(&rel)
            ));
        }
    }
    Ok(())
}

/// Step 5: the distribution root inside the extracted tree.
pub fn locate_root(dir: &Path) -> Result<PathBuf, String> {
    let is_file = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_file());
    if is_file(&dir.join(MANIFEST_FILE)) {
        return Ok(dir.to_path_buf());
    }
    let entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .collect();
    if entries.len() == 1 {
        let p = entries[0].path();
        if std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir())
            && is_file(&p.join(MANIFEST_FILE))
        {
            return Ok(p);
        }
    }
    Err("the archive has no META6.json at its root or in its single top-level directory".into())
}

/// Step 5: the archive's META6.json against the expectation.
pub fn check_meta(meta: &json::Value, expect: &Expect) -> Result<(), String> {
    let s = |k: &str| meta.get(k).and_then(json::Value::as_str);
    let mismatch = |what: &str, got: &str, want: &str| {
        Err(format!(
            "the archive's META6.json says {what} {}, but the index (or lock) says {want}",
            crate::text::one_line(got, 80)
        ))
    };
    if s("name") != Some(expect.name) {
        return mismatch("name", s("name").unwrap_or("(none)"), expect.name);
    }
    if s("version") != Some(expect.version.as_str()) {
        return mismatch(
            "version",
            s("version").unwrap_or("(none)"),
            expect.version.as_str(),
        );
    }
    if s("auth") != Some(expect.auth) {
        return mismatch("auth", s("auth").unwrap_or("(none)"), expect.auth);
    }
    let api = api_of(meta)?;
    if api.as_ref() != expect.api {
        let show = |a: Option<&Version>| a.map_or("(none)".to_string(), |v| v.to_string());
        return mismatch("api", &show(api.as_ref()), &show(expect.api));
    }
    let min = min_version_of(meta)?;
    if min.as_str() != expect.min_version.as_str() {
        return mismatch(
            "microraku.min-version",
            min.as_str(),
            expect.min_version.as_str(),
        );
    }
    let mut got = provides_of(meta)?;
    let mut want = expect.provides.to_vec();
    got.sort();
    want.sort();
    if got != want {
        return Err("the archive's META6.json provides differ from the index (or lock)".into());
    }
    let deps = parse_depends(expect.name, meta.get("depends"))?;
    (expect.depends)(&deps)
}

/// Removes a tree that tar made, first making its directories writable
/// (an archive can hold read-only directories). Never follows links.
pub fn remove_tree(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            if std::fs::symlink_metadata(&d).is_ok_and(|m| m.is_dir()) {
                let _ = std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700));
                if let Ok(rd) = std::fs::read_dir(&d) {
                    stack.extend(rd.flatten().map(|e| e.path()));
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Steps 2-6: unpacks a verified tarball and stores it as
/// `cache/dists/<sha256>/` (`cache` is the project's `.microraku/`).
/// Returns the installed directory.
pub fn install_tarball(
    tarball: &Path,
    cache: &Path,
    sha256: &str,
    expect: &Expect,
    settings: &Settings,
) -> Result<PathBuf, String> {
    let limits = &settings.limits;
    let tmp = cache.join("tmp");
    std::fs::create_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let listing = run_tar(settings, &["-tzf".into(), "-".into()], tarball, true, None)?;
    check_listing(&listing, limits)?;
    let x = temp_path(&tmp, "x");
    std::fs::create_dir(&x).map_err(|e| format!("{}: {e}", x.display()))?;
    let result = (|| {
        run_tar(
            settings,
            &[
                "-C".into(),
                x.clone().into_os_string(),
                "-xzof".into(),
                "-".into(),
            ],
            tarball,
            false,
            Some(&x),
        )?;
        let (mut total, mut count) = (0, 0);
        walk(&x, "", 0, limits, &mut total, &mut count)?;
        let root = locate_root(&x)?;
        let meta_path = dist::lock::regular_file_under(&root, MANIFEST_FILE)?;
        let meta_bytes = std::fs::read(&meta_path).map_err(|e| format!("META6.json: {e}"))?;
        let meta =
            json::parse_bytes(&meta_bytes).map_err(|e| format!("the archive's META6.json: {e}"))?;
        if !matches!(meta, json::Value::Object(_)) {
            return Err("the archive's META6.json is not an object".to_string());
        }
        check_meta(&meta, expect)?;
        for (_, p) in expect.provides {
            rules::check_provides_path(p)?;
            dist::lock::regular_file_under(&root, p).map_err(|e| format!("the archive: {e}"))?;
        }
        store(&root, cache, sha256, expect.provides)
    })();
    remove_tree(&x);
    result
}

/// Step 6: copies META6.json and the provides files into a staging
/// directory with their file list, then renames it into place.
fn store(
    root: &Path,
    cache: &Path,
    sha256: &str,
    provides: &[(String, String)],
) -> Result<PathBuf, String> {
    let staging = temp_path(&cache.join("tmp"), "s");
    let r = (|| {
        let mut list = String::from("# microraku pkg: sha256 and path of each installed file\n");
        let mut files: Vec<&str> = vec![MANIFEST_FILE];
        files.extend(provides.iter().map(|(_, p)| p.as_str()));
        for rel in files {
            let src = dist::lock::regular_file_under(root, rel)?;
            let data = std::fs::read(&src).map_err(|e| format!("{rel}: {e}"))?;
            let dst = rel.split('/').fold(staging.clone(), |p, c| p.join(c));
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            std::fs::write(&dst, &data).map_err(|e| format!("{}: {e}", dst.display()))?;
            list.push_str(&format!("{}  {rel}\n", sha256_hex(&data)));
        }
        std::fs::write(staging.join(FILES_MANIFEST), list).map_err(|e| e.to_string())?;
        let dists = cache.join(DISTS_DIR);
        std::fs::create_dir_all(&dists).map_err(|e| format!("{}: {e}", dists.display()))?;
        let target = dists.join(sha256);
        if let Ok(m) = std::fs::symlink_metadata(&target) {
            // Keep a good installed copy, but never one behind a link.
            if m.is_dir() && dist::lock::verify_files(&target, provides).is_ok() {
                remove_tree(&staging);
                return Ok(target);
            }
            let trash = temp_path(&cache.join("tmp"), "old");
            std::fs::rename(&target, &trash).map_err(|e| format!("{}: {e}", target.display()))?;
            remove_tree(&trash);
        }
        std::fs::rename(&staging, &target).map_err(|e| format!("{}: {e}", target.display()))?;
        Ok(target)
    })();
    if r.is_err() {
        remove_tree(&staging);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{gzip_stored, tar, TarEntry};

    #[test]
    fn listing_rules() {
        let l = Limits::default();
        assert!(check_listing(b"dist/\ndist/META6.json\n./x\n", &l).is_ok());
        for bad in [
            "/etc/passwd",
            "dist/../../x",
            "..",
            "C:/x",
            "\\x",
            "a\\..\\b",
        ] {
            assert!(check_listing(bad.as_bytes(), &l).is_err(), "{bad}");
        }
        let small = Limits {
            max_entries: 2,
            max_name: 5,
            ..Limits::default()
        };
        assert!(check_listing(b"a\nb\nc\n", &small).is_err());
        assert!(check_listing(b"abcdef\n", &small).is_err());
    }

    #[test]
    fn tarball_checks() {
        let dir = std::env::temp_dir().join(format!("pkg-verify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tgz = gzip_stored(&tar(&[TarEntry::file("a", b"x")]), None);
        let f = dir.join("a.tar.gz");
        std::fs::write(&f, &tgz).unwrap();
        let sha1 = dist::sha::sha1_hex(&tgz);
        let l = Limits::default();
        let sha256 = verify_tarball(&f, &sha1, None, &l).unwrap();
        assert_eq!(sha256, sha256_hex(&tgz));
        assert!(verify_tarball(&f, &sha1, Some(&sha256), &l).is_ok());
        assert!(verify_tarball(&f, &"0".repeat(40), None, &l)
            .unwrap_err()
            .contains("content address"));
        assert!(verify_tarball(&f, &sha1, Some(&"0".repeat(64)), &l)
            .unwrap_err()
            .contains("microraku.lock"));
        let small = Limits {
            max_tarball: 10,
            ..Limits::default()
        };
        assert!(verify_tarball(&f, &sha1, None, &small)
            .unwrap_err()
            .contains("larger"));
        let small = Limits {
            max_unpacked: 100,
            ..Limits::default()
        };
        assert!(verify_tarball(&f, &sha1, None, &small)
            .unwrap_err()
            .contains("unpacks to"));
        std::fs::write(&f, b"PK\x03\x04 not a gzip file at all").unwrap();
        let sha1 = dist::sha::sha1_hex(b"PK\x03\x04 not a gzip file at all");
        assert!(verify_tarball(&f, &sha1, None, &l)
            .unwrap_err()
            .contains("not a gzip"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
