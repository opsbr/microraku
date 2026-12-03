//! `dist`: MicroRaku distribution identities, versions and their matching,
//! `microraku.lock`, and the project and cache layout (ADR 0013, "The
//! interface between the phases").
//!
//! This is the whole interface between the package manager (`pkg`, which
//! writes `microraku.lock` and `.microraku/dists/`) and the host compiler
//! (`modules`, which reads them): phase 1 calls [`find_project_root`],
//! [`Lock::read`], [`LockedPackage::dir`] (and optionally
//! [`LockedPackage::verify_installed`]), [`VersionSpec::accepts_rakudo`]
//! and [`Identity`]'s `Display`.
//!
//! Host only (std); no dependencies.

pub mod identity;
pub mod lock;
pub mod root;
pub mod rules;
pub mod sha;
pub mod version;

pub use identity::Identity;
pub use lock::{Lock, LockedPackage};
pub use root::find_project_root;
pub use version::{Version, VersionSpec};

/// A project's (and a distribution's) manifest.
pub const MANIFEST_FILE: &str = "META6.json";
/// The lock file, next to the manifest.
pub const LOCK_FILE: &str = "microraku.lock";
/// The per-project cache directory, next to the manifest.
pub const CACHE_DIR: &str = ".microraku";
/// Installed distributions: `.microraku/dists/<sha256>/`.
pub const DISTS_DIR: &str = "dists";
/// The file list `pkg` writes into each installed distribution directory:
/// one `<sha256>  <relative path>` line per file.
pub const FILES_MANIFEST: &str = ".microraku-files";
/// The official auth: distributions published by the MicroRaku
/// maintainers' fez org. Change it here if the org name turns out to be
/// taken before the first release.
pub const OFFICIAL_AUTH: &str = "zef:microraku";
