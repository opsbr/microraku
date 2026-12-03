//! Where `pkg` gets its index and tarballs, and its limits.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Size, count and time limits for downloads and extraction (ADR 0013,
/// "Fetching and extracting"). Tests shrink them.
#[derive(Clone, Debug)]
pub struct Limits {
    /// Largest tarball downloaded.
    pub max_tarball: u64,
    /// Largest uncompressed size (gzip ISIZE, and the extracted tree).
    pub max_unpacked: u64,
    /// Most archive entries.
    pub max_entries: usize,
    /// Longest entry name.
    pub max_name: usize,
    /// Largest file stored (META6.json, each module).
    pub max_file: u64,
    /// Longest a `tar` run may take.
    pub tar_timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_tarball: 8 * 1024 * 1024,
            max_unpacked: 64 * 1024 * 1024,
            max_entries: 10_000,
            max_name: 1024,
            max_file: dist::lock::MAX_MODULE_BYTES,
            tar_timeout: Duration::from_secs(60),
        }
    }
}

/// Settings from the environment (or set by tests).
#[derive(Clone, Debug)]
pub struct Settings {
    /// `MICRORAKU_PKG_INDEX`: an index to read instead of the cached
    /// default (a path, or a `file://` or `https://` URL).
    pub index: Option<String>,
    /// `MICRORAKU_PKG_MIRROR`: a base URL or directory for tarball paths.
    pub mirror: String,
    /// The per-user cache directory.
    pub cache_dir: PathBuf,
    /// `--offline` or `MICRORAKU_PKG_OFFLINE`: never download over the
    /// network (`file://` URLs and paths still work).
    pub offline: bool,
    /// The tar program (`MICRORAKU_PKG_TAR`, default `tar`).
    pub tar: String,
    /// Limits.
    pub limits: Limits,
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// Whether an environment flag is set (anything but empty, `0`, `false`
/// or `no`).
pub fn flag(name: &str) -> bool {
    env(name).is_some_and(|v| !matches!(v.to_ascii_lowercase().as_str(), "0" | "false" | "no"))
}

/// The per-user cache directory: `$MICRORAKU_PKG_CACHE`, else
/// `$XDG_CACHE_HOME/microraku`, else the platform's cache directory
/// (`~/Library/Caches/microraku` on macOS, `%LOCALAPPDATA%\microraku` on
/// Windows, `~/.cache/microraku` elsewhere).
pub fn user_cache_dir() -> PathBuf {
    if let Some(d) = env("MICRORAKU_PKG_CACHE") {
        return PathBuf::from(d);
    }
    if let Some(d) = env("XDG_CACHE_HOME") {
        return Path::new(&d).join("microraku");
    }
    if cfg!(windows) {
        if let Some(d) = env("LOCALAPPDATA") {
            return Path::new(&d).join("microraku");
        }
    }
    let home =
        env(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_else(|| ".".into());
    if cfg!(target_os = "macos") {
        Path::new(&home).join("Library/Caches/microraku")
    } else {
        Path::new(&home).join(".cache/microraku")
    }
}

impl Settings {
    /// Settings from the environment.
    pub fn from_env() -> Settings {
        Settings {
            index: env("MICRORAKU_PKG_INDEX"),
            mirror: env("MICRORAKU_PKG_MIRROR")
                .unwrap_or_else(|| crate::index::DEFAULT_MIRROR.into()),
            cache_dir: user_cache_dir(),
            offline: flag("MICRORAKU_PKG_OFFLINE"),
            tar: env("MICRORAKU_PKG_TAR").unwrap_or_else(|| "tar".into()),
            limits: Limits::default(),
        }
    }

    /// Offline settings with the cache in `dir/cache` and an index at
    /// `dir/index.json`, for tests.
    pub fn for_tests(dir: &Path) -> Settings {
        Settings {
            index: Some(dir.join("index.json").to_string_lossy().into_owned()),
            mirror: dir.to_string_lossy().into_owned(),
            cache_dir: dir.join("cache"),
            offline: true,
            tar: "tar".into(),
            limits: Limits::default(),
        }
    }
}
