//! Packs the suite staged by `tools/run-qemu` and selects the linker script.
//!
//! `MICRORAKU_QEMU_SUITE` names a manifest, one entry per line, fields
//! separated by a tab, paths relative to the manifest's directory:
//!
//! ```text
//! # comment
//! prelude <bundle.mrbc>
//! program <name> <key> <flags> <exit status> <image.mrbc> <expected.stdout>
//! ```
//!
//! `flags` is `-` or a comma-separated list of `echo` (show the output in
//! the TAP stream) and `icount` (report `# icount <key> <n>`). Without the
//! variable the suite is empty (zero bytes), and the firmware skips it.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use port_common::suite::{Program, SuiteBuilder, FLAG_ECHO, FLAG_ICOUNT};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set by cargo"));
    fs::write(out.join("memory.x"), include_bytes!("../memory.x")).expect("write memory.x");
    fs::write(out.join("suite.x"), include_bytes!("suite.x")).expect("write suite.x");
    println!("cargo:rustc-link-search={}", out.display());
    println!("cargo:rerun-if-changed=../memory.x");
    println!("cargo:rerun-if-changed=suite.x");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=MICRORAKU_QEMU_SUITE");
    println!("cargo:rustc-link-arg-bins=--nmagic");
    println!("cargo:rustc-link-arg-bins=-Tsuite.x");

    let bytes = match env::var_os("MICRORAKU_QEMU_SUITE") {
        Some(m) if !m.is_empty() => pack(Path::new(&m))
            .unwrap_or_else(|e| panic!("MICRORAKU_QEMU_SUITE={}: {e}", Path::new(&m).display())),
        _ => Vec::new(),
    };
    fs::write(out.join("suite.bin"), &bytes).expect("write suite.bin");
    fs::write(
        out.join("suite_len.rs"),
        format!("pub const SUITE_LEN: usize = {};\n", bytes.len()),
    )
    .expect("write suite_len.rs");
}

/// Reads a file the manifest names and asks cargo to rebuild when it changes.
fn read(dir: &Path, rel: &str) -> Result<Vec<u8>, String> {
    let path = dir.join(rel);
    println!("cargo:rerun-if-changed={}", path.display());
    fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

fn pack(manifest: &Path) -> Result<Vec<u8>, String> {
    println!("cargo:rerun-if-changed={}", manifest.display());
    let text = fs::read_to_string(manifest).map_err(|e| format!("cannot read: {e}"))?;
    let dir = manifest.parent().unwrap_or(Path::new("."));
    let mut suite = SuiteBuilder::new();
    let mut preludes = 0;
    for (n, line) in text.lines().enumerate() {
        let err = |m: &str| format!("line {}: {m}", n + 1);
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        match f.as_slice() {
            ["prelude", bundle] => {
                preludes += 1;
                suite.prelude("prelude", &read(dir, bundle).map_err(|e| err(&e))?);
            }
            ["program", name, key, flags, status, image, expect] => {
                let mut bits = 0;
                for flag in flags.split(',').filter(|f| *f != "-") {
                    bits |= match flag {
                        "echo" => FLAG_ECHO,
                        "icount" => FLAG_ICOUNT,
                        other => return Err(err(&format!("unknown flag '{other}'"))),
                    };
                }
                let exit_status: i32 = status
                    .parse()
                    .map_err(|_| err(&format!("bad exit status '{status}'")))?;
                suite.program(&Program {
                    name,
                    key,
                    flags: bits,
                    image: &read(dir, image).map_err(|e| err(&e))?,
                    expect: &read(dir, expect).map_err(|e| err(&e))?,
                    exit_status,
                });
            }
            _ => {
                return Err(err(
                    "expected 'prelude<TAB>FILE' or 'program' with 6 tab-separated fields",
                ))
            }
        }
    }
    if preludes != 1 {
        return Err(format!(
            "expected exactly one prelude line, found {preludes}"
        ));
    }
    Ok(suite.finish())
}
