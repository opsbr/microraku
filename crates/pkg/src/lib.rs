//! `pkg`: `microraku pkg`, the package manager for MicroRaku
//! distributions from the zef ecosystem (ADR 0013, phase 2; user and
//! author guide in `docs/packages.md`).
//!
//! * [`index`]: `360.zef.pm` filtered to `MicroRaku::` distributions,
//!   cached per user with ETag revalidation.
//! * [`deps`]: the dependency rules; [`resolve`]: trust tiers and the
//!   resolver; `dist::Lock` (crate `dist`) is `microraku.lock`.
//! * [`fetch`]: curl as a subprocess; [`extract`]: tarball verification,
//!   tar as a subprocess and the safe store into `.microraku/dists/`.
//! * [`json`]: a strict JSON reader/writer; SHA-1/SHA-256 are in `dist`.
//! * [`commands`] and [`cli`]: the commands; [`check`]: `pkg check`.
//! * [`fixture`]: deterministic tarballs and index for tests.
//!
//! Host only (std). No dependencies besides `dist`.

pub mod check;
pub mod cli;
pub mod commands;
pub mod deps;
pub mod extract;
pub mod fetch;
pub mod fixture;
pub mod index;
pub mod json;
pub mod project;
pub mod resolve;
pub mod settings;
pub mod text;

/// This MicroRaku's version (the workspace version), compared with
/// `microraku.min-version`.
pub const SELF_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The `dist` crate (identities, versions, the lock), re-exported for
/// callers that only depend on `pkg`.
pub use dist;
