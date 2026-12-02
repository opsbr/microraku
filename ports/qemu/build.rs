//! Puts `memory.x` on the linker search path and selects cortex-m-rt's
//! `link.x`. Link arguments are emitted here rather than in
//! `.cargo/config.toml` rustflags, so a `RUSTFLAGS` from the environment (the
//! root justfile exports one for mold) cannot silently drop them.

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set by cargo"));
    fs::write(out.join("memory.x"), include_bytes!("memory.x")).expect("write memory.x");
    println!("cargo:rustc-link-search={}", out.display());
    println!("cargo:rerun-if-changed=memory.x");
    println!("cargo:rerun-if-changed=build.rs");

    println!("cargo:rustc-link-arg-bins=--nmagic");
    println!("cargo:rustc-link-arg-bins=-Tlink.x");
}
