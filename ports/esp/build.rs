//! Selects the board, generates its partition table and the constants the
//! firmware includes, bakes the prelude blob in, and selects the linker
//! scripts (ADR 0018 D3).
//!
//! **Board.** `esp_logic::boards` holds the board definitions. The build's
//! Cargo features must select exactly one board (`board-<name>`, one of
//! `boards::BOARDS`), be built for its chip's target, carry no other
//! chip's feature, and ask for
//! `gc-psram` only on a board with PSRAM; anything else fails here with one
//! sentence. `board.rs` in `OUT_DIR` (included by `main.rs`) names the
//! board definition, the size profile (`standalone-repl` on: `full`; off:
//! `tethered`), the run-time values of the build (`RUN`: the `gc-psram`
//! build's on an S3 board with that feature), the chip and the board's
//! name as a macro; the console is a `cfg` (`console_usj`,
//! `console_uart0`), and so are the C6's DTR (`console_dtr`), a BOOT
//! button (`boot_button`) and the hardware stack backstop
//! (`debug_backstop`).
//!
//! **Partition table.** The board's flash plan (`port_common::layout`) is
//! the single source of truth for flash (ADR 0010, ADR 0018 D6):
//! `partitions.csv` and `partitions.bin` in `OUT_DIR` are generated from it
//! (`esp_logic::partitions`), and the checked-in copy the runners give
//! espflash (`partitions.csv`, the S3 boards' `partitions-8mb.csv`) must equal
//! the generated one, or the build fails
//! with one sentence. The firmware compares the table on flash with the
//! same entries at boot.
//!
//! **Prelude.** As in `ports/rp2/build.rs`: compiled by the host
//! `microraku --compile-prelude --blob` (`MICRORAKU_BIN`, else the newest
//! host build; `MICRORAKU_PRELUDE=<file.mrpl>` or `=none`), checked, and
//! included in the firmware as a 16-byte aligned static. Unlike the Picos,
//! an ESP app image carries only the app partition, so the blob lives in
//! the app's flash (rodata, read through the app's own cache mapping) and
//! the firmware's `Flash::mapped` hands it out for the plan's prelude
//! region (`src/flash.rs`): one ELF, flashed by one `espflash flash`,
//! always carries its own prelude. The `mr_prelude` partition stays
//! reserved.
//!
//! **Linking.** esp-hal's `linkall.x` (its build script puts it on the
//! search path), and the port's `rom-functions.x` (ADR 0018 D8): the chip's
//! `ld/rom-functions-<chip>.x`, written into `OUT_DIR` under exactly that
//! name, which shadows esp-rom-sys's (cargo passes this package's `-L`
//! first) and leaves out the ROM's libgcc and rvfp scripts, so the float
//! and 64-bit helpers come from compiler-builtins. `tools/check-esp-elf`
//! checks the linked ELF for it. Link arguments are emitted here rather
//! than as rustflags in `.cargo/config.toml`, so a `RUSTFLAGS` from the
//! environment (the root justfile exports one for mold, tools/esp-cargo
//! clears it for the S3) cannot silently drop them. The S3 links with the
//! esp toolchain's `rust-lld` (`.cargo/config.toml`).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use esp_logic::boards::{self, BoardDef, Console, Profile, SelectError};
use esp_logic::partitions;
use port_common::prelude::PreludeBlob;

fn main() {
    check_esp_config();
    let board = select_board();
    let profile = if feature("standalone-repl") {
        Profile::Full
    } else {
        Profile::Tethered
    };
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set by cargo"));
    let manifest =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set"));
    println!("cargo:rerun-if-changed=build.rs");

    // The partition table.
    let entries = partitions::entries(&board.link.flash);
    let mut csv = String::new();
    partitions::csv(&entries, &mut |s| csv.push_str(s));
    fs::write(out.join("partitions.csv"), &csv).expect("write partitions.csv");
    fs::write(out.join("partitions.bin"), partitions::binary(&entries))
        .expect("write partitions.bin");
    let name = partitions::file_name(&board.link.flash);
    let checked_in = manifest.join(name);
    println!("cargo:rerun-if-changed={}", checked_in.display());
    if fs::read_to_string(&checked_in).ok().as_deref() != Some(csv.as_str()) {
        fail(&format!(
            "ports/esp/{name} is not the table of the flash plan: replace it with {}",
            out.join("partitions.csv").display()
        ));
    }

    // The console, as a cfg. main.rs wires UART0 to the chip's UART0 pins
    // (the C3's GPIO21/20, the S3's GPIO43/44).
    if let Console::Uart0 { tx, rx } = board.console {
        let (ctx, crx) = board.chip.uart0_pins();
        if (tx, rx) != (ctx, crx) || board.chip == esp_logic::chip::Chip::Esp32c6 {
            fail(&format!(
                "board {}: main.rs wires UART0 to the C3's GPIO21/20 or the S3's GPIO43/44, \
                 not {tx} and {rx}",
                board.name
            ));
        }
    }
    println!("cargo::rustc-check-cfg=cfg(console_usj)");
    println!("cargo::rustc-check-cfg=cfg(console_dtr)");
    println!("cargo::rustc-check-cfg=cfg(console_uart0)");
    println!("cargo::rustc-check-cfg=cfg(boot_button)");
    println!("cargo::rustc-check-cfg=cfg(debug_backstop)");
    if board.debug_backstop {
        println!("cargo:rustc-cfg=debug_backstop");
    }
    match board.console {
        Console::UsbSerialJtag { senses_dtr } => {
            println!("cargo:rustc-cfg=console_usj");
            if senses_dtr {
                println!("cargo:rustc-cfg=console_dtr");
            }
        }
        Console::Uart0 { .. } => println!("cargo:rustc-cfg=console_uart0"),
    }
    // main.rs takes the BOOT button as the chip's (GPIO9 on the C3 and C6,
    // GPIO0 on the S3).
    match board.boot_button {
        Some(b) if b == board.chip.boot_button() => println!("cargo:rustc-cfg=boot_button"),
        Some(other) => fail(&format!(
            "board {}: main.rs reads the BOOT button on GPIO{}, not GPIO{other}",
            board.name,
            board.chip.boot_button()
        )),
        None => {}
    }
    let psram = feature("gc-psram");
    fs::write(out.join("board.rs"), board_rs(board, profile, psram)).expect("write board.rs");

    // ADR 0018 D8: our rom-functions.x, found before esp-rom-sys's.
    let rom = manifest.join(format!("ld/rom-functions-{}.x", board.chip.name()));
    println!("cargo:rerun-if-changed={}", rom.display());
    let script =
        fs::read_to_string(&rom).unwrap_or_else(|e| fail(&format!("{}: {e}", rom.display())));
    if script.lines().any(|l| {
        l.trim_start().starts_with("INCLUDE") && (l.contains(".libgcc.") || l.contains(".rvfp."))
    }) {
        fail(&format!(
            "{} includes the ROM's libgcc or rvfp script: the float helpers must come from \
             compiler-builtins (ADR 0018 D8)",
            rom.display()
        ));
    }
    fs::write(out.join("rom-functions.x"), script).expect("write rom-functions.x");
    // The jump tables of RAM code (LLVM puts a function's into
    // `.rodata.<its symbol>`) go into RAM with it: esp-hal's `.data`
    // includes this file (`ESP_HAL_CONFIG_USE_RWDATA_LD_HOOK`,
    // `.cargo/config.toml`). The interpreter loop's (legacy and v0
    // mangling both carry `13microraku_esp2vm9run_slice`), and esp-hal's
    // GPIO interrupt entry (`#[ram]` in esp-hal, which on the C3 dispatches
    // through a table: the pin edges' path), and Embassy's `__pender`
    // (esp-rtos, `#[ram]`, which the S3's LLVM compiles to a table: the
    // interrupt executor's wake-up). tools/check-esp-elf fails if
    // a RAM function still dispatches through a table in flash.
    fs::write(
        out.join("rwdata_hook.x"),
        "/* ports/esp/build.rs: jump tables of RAM code, in RAM. */\n\
         *(.rodata.*13microraku_esp2vm9run_slice*)\n\
         *(.rodata.*7esp_hal4gpio6wakeup10entry_hook*)\n\
         *(.rodata.__pender*)\n",
    )
    .expect("write rwdata_hook.x");
    println!("cargo:rustc-link-search={}", out.display());
    println!("cargo:rustc-link-arg-bins=-Tlinkall.x");

    let root = manifest
        .join("../..")
        .canonicalize()
        .expect("the repository root");
    let blob = prelude_blob(&root, &out, board);
    fs::write(out.join("prelude.mrpl"), &blob).expect("write prelude.mrpl");
    fs::write(
        out.join("prelude.rs"),
        format!(
            "/// The prelude blob, 16-byte aligned (its images run in place).\n\
             pub static PRELUDE: Aligned<{}> = Aligned(*include_bytes!({:?}));\n",
            blob.len(),
            out.join("prelude.mrpl").display().to_string()
        ),
    )
    .expect("write prelude.rs");
}

/// The esp-config keys of `.cargo/config.toml` (ADR 0018 D9,
/// `esp_logic::config`) must be in the environment: cargo reads that file
/// only when it runs in `ports/esp` (or below), not for `--manifest-path
/// ports/esp/Cargo.toml` from elsewhere, and without the keys esp-rtos
/// arms a watchpoint inside the GC heap, a boot loop on the board.
fn check_esp_config() {
    for (key, want) in esp_logic::config::ESP_CONFIG {
        println!("cargo:rerun-if-env-changed={key}");
        if env::var(key).ok().as_deref() != Some(want) {
            fail(&format!(
                "{key} is not {want}: build from ports/esp, whose .cargo/config.toml sets it \
                 (ADR 0018 D9)"
            ));
        }
    }
}

/// Whether the build has the firmware crate's feature `name` on.
fn feature(name: &str) -> bool {
    let var = format!("CARGO_FEATURE_{}", name.to_uppercase().replace('-', "_"));
    println!("cargo:rerun-if-env-changed={var}");
    env::var_os(var).is_some()
}

/// The board the features select (ADR 0018 D3), or a one-sentence error.
fn select_board() -> &'static BoardDef {
    let target = env::var("TARGET").expect("TARGET is set by cargo");
    match boards::select(feature, &target) {
        Ok(b) => b,
        Err(e) => fail(&match e {
            SelectError::NoBoard => {
                let all: Vec<&str> = boards::BOARDS.iter().map(|b| b.feature).collect();
                format!(
                    "no board selected: build with --features BOARD, one of {} \
                     (or `cargo c6`, `cargo c3`, `tools/esp-cargo s3`)",
                    all.join(", ")
                )
            }
            SelectError::TwoBoards(a, b) => format!(
                "two boards selected ({} and {}): a firmware is built for one board",
                a.feature, b.feature
            ),
            SelectError::WrongTarget(b) => format!(
                "board {} is an {}: build with --target {}{}",
                b.name,
                b.chip.name().to_uppercase(),
                b.chip.target(),
                if b.chip.needs_esp_toolchain() {
                    " and Espressif's esp toolchain (ADR 0018 D1: nix develop .#esp)"
                } else {
                    ""
                }
            ),
            SelectError::OtherChip(b, c) => format!(
                "board {} is an {}: drop the feature {} (the {} chip)",
                b.name,
                b.chip.name().to_uppercase(),
                c.feature(),
                c.name().to_uppercase()
            ),
            SelectError::NoPsram(b) => {
                format!("board {} has no PSRAM: drop the feature gc-psram", b.name)
            }
        }),
    }
}

/// `board.rs`: the board definition and size profile for the firmware
/// (`include!`d by `main.rs`), and the board's name as a macro for
/// `concat!`.
fn board_rs(b: &BoardDef, profile: Profile, psram: bool) -> String {
    let konst = b.name.to_uppercase().replace('-', "_");
    let profile = match profile {
        Profile::Full => "Full",
        Profile::Tethered => "Tethered",
    };
    format!(
        "// Generated by build.rs from esp_logic::boards. Do not edit.\n\
         /// The board this firmware is built for (its `board-*` feature).\n\
         pub const BOARD: esp_logic::boards::BoardDef = esp_logic::boards::{konst};\n\
         /// The size profile (`standalone-repl` on: full; off: tethered).\n\
         pub const PROFILE: esp_logic::boards::Profile = esp_logic::boards::Profile::{profile};\n\
         /// Whether the GC heap is PSRAM (`gc-psram`).\n\
         pub const PSRAM_GC: bool = {psram};\n\
         /// The run-time values of this build (the `gc-psram` build's with PSRAM).\n\
         pub const RUN: port_common::board::RunTime = *BOARD.run_of(PSRAM_GC);\n\
         /// The board's chip.\n\
         pub const CHIP: esp_logic::chip::Chip = BOARD.chip;\n\
         /// The board's name as a literal (for `concat!`).\n\
         macro_rules! board_name {{\n    () => {{\n        {name:?}\n    }};\n}}\n",
        name = b.name,
    )
}

/// The prelude blob to bake in (empty with `MICRORAKU_PRELUDE=none`).
fn prelude_blob(root: &Path, out: &Path, board: &BoardDef) -> Vec<u8> {
    let region = board.link.flash.prelude;
    println!("cargo:rerun-if-env-changed=MICRORAKU_BIN");
    println!("cargo:rerun-if-env-changed=MICRORAKU_PRELUDE");
    let blob = match env::var("MICRORAKU_PRELUDE").ok().filter(|v| !v.is_empty()) {
        Some(v) if v == "none" => {
            println!(
                "cargo:warning=MICRORAKU_PRELUDE=none: building without a prelude; \
                 this firmware cannot run Raku code"
            );
            return Vec::new();
        }
        Some(path) => {
            println!("cargo:rerun-if-changed={path}");
            fs::read(&path).unwrap_or_else(|e| fail(&format!("MICRORAKU_PRELUDE={path}: {e}")))
        }
        None => compile_prelude(root, out),
    };
    if blob.len() > region.size as usize {
        fail(&format!(
            "the prelude blob is {} bytes; the prelude region holds {}",
            blob.len(),
            region.size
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
            "no host microraku to compile the prelude with: build it first \
             (cargo build --release -p port-host), set MICRORAKU_BIN=/path/to/microraku \
             (tools/build-esp does this), or MICRORAKU_PRELUDE=none to build a firmware \
             without a prelude",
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

/// Warns when a source of the host tool is newer than the tool.
fn warn_if_stale(root: &Path, bin: &Path) {
    let Some(built) = mtime(bin) else { return };
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for c in [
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
    ] {
        newest_file(&root.join("crates").join(c), &mut newest);
    }
    if let Some((t, f)) = newest {
        if t > built {
            println!(
                "cargo:warning=the host microraku ({}) is older than {}; rebuild it \
                 (cargo build --release -p port-host) so the prelude matches this firmware",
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

/// Stops the build with one sentence.
fn fail(msg: &str) -> ! {
    eprintln!("error: {msg}");
    panic!("{msg}");
}
