//! Developer tooling for microraku: the spec-test runner, roast fudging and
//! counting, differential tests against reference implementations, and the
//! budget (ratchet) checks.
//!
//! The crate is std-only and has no dependencies. Every subcommand lives in its
//! own module as plain functions over explicit inputs (paths, binaries, option
//! structs) so it can be unit-tested without touching the real repository; the
//! binary (`src/main.rs`) only parses arguments and picks defaults.
//!
//! Output conventions shared by all subcommands (see `docs/testing.md`):
//!
//! - A blocking failure is a line `FAIL <suite>:<id> ...`.
//! - A failure listed in `flaky-tests.txt` / `known-divergences.txt` is a line
//!   `FLAKY <suite>:<id> ...` or `KNOWN <suite>:<id> ...` and never fails.
//! - A subcommand that cannot run yet (no interpreter, no roast checkout)
//!   prints `SKIP <suite>: <reason>` and exits 0.
//! - Summary lines start with `# `.

pub mod board;
pub mod budgets;
pub mod cli;
pub mod diff;
pub mod difftest;
pub mod elf;
pub mod fudge;
pub mod hwlog;
pub mod idlist;
pub mod json;
pub mod mmu;
pub mod playground;
pub mod roast;
pub mod runner;
pub mod spec;
pub mod tap;
pub mod toml;
pub mod uf2;
pub mod usbreset;
pub mod util;
pub mod wasm;
