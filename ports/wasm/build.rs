//! Embeds the prelude blob (ADR 0017 D1): the page boots a fresh flash
//! with it in the prelude region of `port_common::layout::SIM`, as a
//! firmware's ELF carries its prelude.
//!
//! The blob is compiled on the host by the same `microraku` that compiles
//! programs (`--compile-prelude --blob`), found as `ports/rp2/build.rs`
//! finds it:
//!
//! 1. `MICRORAKU_BIN`, if set;
//! 2. else the newest of `$CARGO_TARGET_DIR/{release,test-fast,debug}/microraku`
//!    (relative to the repository root) and
//!    `<repo>/target/{release,test-fast,debug}/microraku`.
//!
//! `MICRORAKU_PRELUDE=<file.mrpl>` uses a prebuilt blob instead (`xtask
//! test-wasm`, `budgets` and `playground` pass `target/wasm/prelude.mrpl`,
//! which they rewrite only when it changes, so a change that only relinks
//! the host tool does not relink the wasm), and
//! `MICRORAKU_PRELUDE=none` builds without one (`cargo check` and the host
//! tests, which load the blob from `MICRORAKU_PRELUDE_BLOB` at run time;
//! such a wasm boots and says that its prelude is missing).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use port_common::layout::SIM;
use port_common::prelude::PreludeBlob;

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set by cargo"));
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("set by cargo"))
        .join("../..")
        .canonicalize()
        .expect("the repository root");
    println!("cargo:rerun-if-changed=build.rs");
    let blob = prelude_blob(&root, &out);
    fs::write(out.join("prelude.mrpl"), &blob).expect("write prelude.mrpl");
    // `include_bytes!` embeds the bytes, not the path: the wasm carries no
    // path of this build (ADR 0017 D8).
    fs::write(
        out.join("prelude.rs"),
        "/// The prelude blob (empty when built with `MICRORAKU_PRELUDE=none`).\n\
         pub static PRELUDE: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/prelude.mrpl\"));\n",
    )
    .expect("write prelude.rs");
}

/// The prelude blob to embed (empty with `MICRORAKU_PRELUDE=none`).
fn prelude_blob(root: &Path, out: &Path) -> Vec<u8> {
    println!("cargo:rerun-if-env-changed=MICRORAKU_BIN");
    println!("cargo:rerun-if-env-changed=MICRORAKU_PRELUDE");
    let blob = match env::var("MICRORAKU_PRELUDE").ok().filter(|v| !v.is_empty()) {
        Some(v) if v == "none" => return Vec::new(),
        Some(path) => {
            println!("cargo:rerun-if-changed={path}");
            fs::read(&path).unwrap_or_else(|e| fail(&format!("MICRORAKU_PRELUDE={path}: {e}")))
        }
        None => compile_prelude(root, out),
    };
    if blob.len() > SIM.prelude.size as usize {
        fail(&format!(
            "the prelude blob is {} bytes; the prelude region holds {}",
            blob.len(),
            SIM.prelude.size
        ));
    }
    if let Err(e) = PreludeBlob::parse(&blob) {
        fail(&format!("the prelude blob is unusable: {}", e.as_str()));
    }
    blob
}

/// Runs the host `microraku --compile-prelude --blob`.
fn compile_prelude(root: &Path, out: &Path) -> Vec<u8> {
    let bin = host_microraku(root);
    println!("cargo:rerun-if-changed={}", bin.display());
    warn_if_stale(root, &bin);
    let dest = out.join("prelude-host.mrpl");
    let status = Command::new(&bin)
        .arg("--compile-prelude")
        .arg("--blob")
        .arg("-o")
        .arg(&dest)
        .status()
        .unwrap_or_else(|e| fail(&format!("cannot run {}: {e}", bin.display())));
    if !status.success() {
        fail(&format!(
            "{} --compile-prelude --blob failed ({status})",
            bin.display()
        ));
    }
    fs::read(&dest).unwrap_or_else(|e| fail(&format!("{}: {e}", dest.display())))
}

/// `MICRORAKU_BIN`, else the newest host build in the root target dir.
fn host_microraku(root: &Path) -> PathBuf {
    if let Some(bin) = env::var_os("MICRORAKU_BIN").filter(|v| !v.is_empty()) {
        let bin = PathBuf::from(bin);
        if !bin.is_file() {
            fail(&format!("MICRORAKU_BIN={} does not exist", bin.display()));
        }
        return bin;
    }
    println!("cargo:rerun-if-env-changed=CARGO_TARGET_DIR");
    let dirs = target_dirs(root);
    let candidates = dirs
        .iter()
        .flat_map(|d| ["release", "test-fast", "debug"].map(|p| d.join(p).join("microraku")))
        .filter_map(|p| Some((mtime(&p)?, p)));
    match candidates.max_by_key(|(t, _)| *t) {
        Some((_, p)) => p,
        None => fail(
            "no host microraku to compile the prelude with; build it first \
             (cd <repo> && cargo build --profile test-fast -p port-host), \
             or set MICRORAKU_BIN=/path/to/microraku, \
             or MICRORAKU_PRELUDE=none to build without a prelude",
        ),
    }
}

/// `$CARGO_TARGET_DIR` (relative to the repository root) if set, then
/// `<repo>/target`.
fn target_dirs(root: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(d) = env::var_os("CARGO_TARGET_DIR").filter(|v| !v.is_empty()) {
        dirs.push(root.join(PathBuf::from(d)));
    }
    let default = root.join("target");
    if !dirs.contains(&default) {
        dirs.push(default);
    }
    dirs
}

fn mtime(p: &Path) -> Option<SystemTime> {
    fs::metadata(p).ok()?.modified().ok()
}

/// Warns when a source of the host tool is newer than the tool: its
/// prelude would not match this build's builtins (the build id check).
fn warn_if_stale(root: &Path, bin: &Path) {
    let Some(built) = mtime(bin) else { return };
    let crates = [
        "bytecode",
        "parser",
        "compiler",
        "gc",
        "hal",
        "vm-core",
        "builtins",
        "prelude",
        "port-host",
        "tether",
    ];
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for c in crates {
        newest_file(&root.join("crates").join(c), &mut newest);
    }
    if let Some((t, f)) = newest {
        if t > built {
            println!(
                "cargo:warning=the host microraku ({}) is older than {}; rebuild it \
                 so the prelude matches this build",
                bin.display(),
                f.display()
            );
        }
    }
}

fn newest_file(dir: &Path, newest: &mut Option<(SystemTime, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.file_name().is_some_and(|n| n == "target" || n == "tests") {
            continue;
        }
        if p.is_dir() {
            newest_file(&p, newest);
        } else if let Some(t) = mtime(&p) {
            if newest.as_ref().is_none_or(|(n, _)| t > *n) {
                *newest = Some((t, p));
            }
        }
    }
}

fn fail(msg: &str) -> ! {
    eprintln!("error: {msg}");
    panic!("{msg}");
}
