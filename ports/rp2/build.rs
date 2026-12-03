//! Selects the board, generates `memory.x` from its definition, bakes the
//! prelude blob into the firmware ELF, and selects the linker scripts.
//!
//! **Board.** `rp2_logic::boards` holds the board definitions (ADR 0014
//! D6). The build's Cargo features must select exactly one board
//! (`board-pico2`, `board-pico`), be built for its chip's target, and
//! carry no other chip's or boot block's feature; anything else fails
//! here with one sentence. `board.rs` in `OUT_DIR` (included by
//! `main.rs`) names the board and the size profile (`standalone-repl`
//! on: `full`; off: `tethered`).
//!
//! **Memory map.** The board's flash plan (`port_common::layout`) is the
//! single source of truth for flash (ADR 0010): the linker's `FLASH`
//! region is the plan's firmware region and `PRELUDE` its prelude region.
//! RAM is the chip's (`rp2_logic::chip::Chip::ram`); on the RP2350 the
//! 512 KiB of striped main SRAM plus the two 4 KiB scratch banks SRAM8 and
//! SRAM9, which follow it directly (`0x2008_0000`, `0x2008_1000`): core 1
//! is never started, so, as the Pico SDK does for core 0, the top of the
//! stack lives there. The stack is the rest of RAM above the heaps, from
//! cortex-m-rt's `_stack_start` (the end of RAM) down to `_stack_end`.
//!
//! **Prelude.** The prelude is compiled on the host by the same `microraku`
//! that compiles programs for this board (`--compile-prelude --blob`), and
//! linked into the `.microraku_prelude` section at the prelude region's
//! address, so one ELF (and one UF2) carries firmware and prelude, flashed
//! together and therefore always from one build. The host tool is found as
//! `tools/run-qemu` finds it:
//!
//! 1. `MICRORAKU_BIN`, if set;
//! 2. else the newest of `$CARGO_TARGET_DIR/{release,test-fast,debug}/microraku`
//!    (a relative `CARGO_TARGET_DIR` is taken from the repository root) and
//!    `<repo>/target/{release,test-fast,debug}/microraku`.
//!
//! `MICRORAKU_PRELUDE=<file.mrpl>` uses a prebuilt blob instead, and
//! `MICRORAKU_PRELUDE=none` builds without one (`cargo check`/`clippy` on a
//! machine without a host build; such a firmware boots and says that its
//! prelude is missing). A host tool older than the sources it was built
//! from gets a warning: its prelude would not match this firmware's
//! builtins, which the board refuses at boot (build id check).
//!
//! Link arguments are emitted here rather than as rustflags in
//! `.cargo/config.toml`, so a `RUSTFLAGS` from the environment (the root
//! justfile exports one for mold) cannot silently drop them.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use port_common::prelude::PreludeBlob;
use rp2_logic::boards::{self, BoardDef, Boot, Profile, SelectError, Stacks};

fn main() {
    let board = select_board();
    let profile = if feature("standalone-repl") {
        Profile::Full
    } else {
        Profile::Tethered
    };
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set by cargo"));
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("set by cargo"))
        .join("../..")
        .canonicalize()
        .expect("the repository root");
    fs::write(out.join("memory.x"), memory_x(board, profile)).expect("write memory.x");
    fs::write(out.join("board.rs"), board_rs(board, profile)).expect("write board.rs");
    println!("cargo:rustc-link-search={}", out.display());
    println!("cargo:rerun-if-changed=build.rs");

    println!("cargo:rustc-link-arg-bins=--nmagic");
    println!("cargo:rustc-link-arg-bins=-Tlink.x");
    if env::var_os("CARGO_FEATURE_DEFMT").is_some() {
        println!("cargo:rustc-link-arg-bins=-Tdefmt.x");
    }

    let blob = prelude_blob(&root, &out, board);
    fs::write(out.join("prelude.mrpl"), &blob).expect("write prelude.mrpl");
    fs::write(
        out.join("prelude.rs"),
        format!(
            "/// The prelude blob, at the start of the prelude region.\n\
             #[used]\n\
             #[link_section = \".microraku_prelude\"]\n\
             pub static PRELUDE: [u8; {}] = *include_bytes!({:?});\n",
            blob.len(),
            out.join("prelude.mrpl").display().to_string()
        ),
    )
    .expect("write prelude.rs");
}

/// Whether the build has the firmware crate's feature `name` on.
fn feature(name: &str) -> bool {
    let var = format!("CARGO_FEATURE_{}", name.to_uppercase().replace('-', "_"));
    println!("cargo:rerun-if-env-changed={var}");
    env::var_os(var).is_some()
}

/// The board the features select (ADR 0014 D1), or a one-sentence error.
fn select_board() -> &'static BoardDef {
    let target = env::var("TARGET").expect("TARGET is set by cargo");
    let b = match boards::select(feature, &target) {
        Ok(b) => b,
        Err(e) => fail(&match e {
            SelectError::NoBoard => {
                let all: Vec<&str> = boards::BOARDS.iter().map(|b| b.feature).collect();
                format!(
                    "no board selected: build with --features BOARD, one of {} \
                     (or `cargo pico2`)",
                    all.join(", ")
                )
            }
            SelectError::TwoBoards(a, b) => format!(
                "two boards selected ({} and {}): a firmware is built for one board",
                a.feature, b.feature
            ),
            SelectError::WrongTarget(b) => format!(
                "board {} is an {}: build with --target {}",
                b.name,
                b.chip.name().to_uppercase(),
                b.chip.target()
            ),
            SelectError::OtherChip(b, c) => format!(
                "board {} is an {}: drop the feature {} (the {} chip)",
                b.name,
                b.chip.name().to_uppercase(),
                c.feature(),
                c.name().to_uppercase()
            ),
            SelectError::WrongBoot(b, f) => format!(
                "board {} does not boot with {f}: drop that feature (it boots with {})",
                b.name,
                match b.link.boot {
                    Boot::ImageDef => "the RP2350's IMAGE_DEF",
                    Boot::Boot2W25q080 => "boot2-w25q080",
                }
            ),
        }),
    };
    if let Stacks::Split { .. } = b.link.full.stacks {
        fail(&format!(
            "board {} ({}) is not supported yet: its chip support (the split \
             PSP/MSP stacks, boot2, the ROM float shims) is M6 step 5 of ADR 0014",
            b.name,
            b.chip.name().to_uppercase()
        ));
    }
    b
}

/// `board.rs`: the board and size profile for the firmware (`include!`d
/// by `main.rs`), and the board's name as a macro for `concat!`.
fn board_rs(board: &BoardDef, profile: Profile) -> String {
    let konst = match board.name {
        "pico" => "PICO",
        "pico2" => "PICO2",
        other => fail(&format!("build.rs knows no constant for board {other}")),
    };
    let profile = match profile {
        Profile::Full => "Full",
        Profile::Tethered => "Tethered",
    };
    format!(
        "// Generated by build.rs from rp2_logic::boards. Do not edit.\n\
         /// The board this firmware is built for (its `board-*` feature).\n\
         pub const BOARD: rp2_logic::boards::BoardDef = rp2_logic::boards::{konst};\n\
         /// The size profile (`standalone-repl` on: full; off: tethered).\n\
         pub const PROFILE: rp2_logic::boards::Profile = rp2_logic::boards::Profile::{profile};\n\
         /// The board's chip.\n\
         pub const CHIP: rp2_logic::chip::Chip = BOARD.chip;\n\
         /// The board's name as a literal (for `concat!`).\n\
         macro_rules! board_name {{\n    () => {{\n        {name:?}\n    }};\n}}\n",
        name = board.name,
    )
}

fn memory_x(board: &BoardDef, profile: Profile) -> String {
    let p = board.link.flash;
    let xip = board.chip.xip_base();
    let (ram, ram_len) = board.chip.ram();
    // A split-stack (RP2040) layout is refused in `select_board` until
    // M6 step 5; a single stack takes the rest of RAM.
    debug_assert!(matches!(board.ram(profile).stacks, Stacks::Single));
    format!(
        "/* Generated by build.rs from rp2_logic::boards::{name} ({profile} profile). Do not edit. */
MEMORY {{
    FLASH   : ORIGIN = {flash:#010x}, LENGTH = {flash_len:#x}
    PRELUDE : ORIGIN = {pre:#010x}, LENGTH = {pre_len:#x}
    RAM     : ORIGIN = {ram:#010x}, LENGTH = {ram_len:#x}
}}
{SECTIONS}",
        name = board.name,
        profile = profile.name(),
        flash = p.firmware.xip_addr(xip),
        flash_len = p.firmware.size,
        pre = p.prelude.xip_addr(xip),
        pre_len = p.prelude.size,
    )
}

/// RP2350 boot ROM blocks, placed as in embassy-rp's rp235x examples: the
/// IMAGE_DEF block (emitted by embassy-rp in `.start_block`) must sit in the
/// first 4 KiB of flash, right after the vector table, for the boot ROM to
/// accept the image. Then the prelude, alone in its region.
const SECTIONS: &str = "
SECTIONS {
    .start_block : ALIGN(4)
    {
        __start_block_addr = .;
        KEEP(*(.start_block));
        KEEP(*(.boot_info));
    } > FLASH
} INSERT AFTER .vector_table;

/* .text starts after the boot ROM blocks. */
_stext = ADDR(.start_block) + SIZEOF(.start_block);

SECTIONS {
    /* picotool binary-info entries. */
    .bi_entries : ALIGN(4)
    {
        __bi_entries_start = .;
        KEEP(*(.bi_entries));
        . = ALIGN(4);
        __bi_entries_end = .;
    } > FLASH
} INSERT AFTER .text;

SECTIONS {
    /* Last in flash (after .data's load image and .gnu.sgstubs), so it can
     * hold a signature. Inserting it after .uninit instead, as some examples
     * do, would drag cortex-m-rt's `_stack_end` (= `.` after .uninit) into
     * flash and void the stack guard. */
    .end_block : ALIGN(4)
    {
        __end_block_addr = .;
        KEEP(*(.end_block));
    } > FLASH
} INSERT AFTER .gnu.sgstubs;

SECTIONS {
    /* The prelude blob (src/prelude.rs, generated by build.rs), alone at
     * the start of the prelude region of the program partition, where the
     * board runtime looks for it and runs its images in place. The
     * explicit address pins it to the start of the region. */
    .microraku_prelude ORIGIN(PRELUDE) :
    {
        __prelude_start = .;
        KEEP(*(.microraku_prelude));
        __prelude_end = .;
    } > PRELUDE
} INSERT AFTER .end_block;

PROVIDE(start_to_end = __end_block_addr - __start_block_addr);
PROVIDE(end_to_start = __start_block_addr - __end_block_addr);
";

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
        None => {
            let searched: Vec<String> = dirs
                .iter()
                .map(|d| format!("  {}/{{release,test-fast,debug}}/microraku", d.display()))
                .collect();
            fail(&format!(
                "no host microraku to compile the prelude with; searched:\n{}\n\
                 Build it first:  (cd <repo> && cargo build --release -p port-host)\n\
                 or set MICRORAKU_BIN=/path/to/microraku (tools/run-hw does this),\n\
                 or MICRORAKU_PRELUDE=none to build a firmware without a prelude",
                searched.join("\n")
            ))
        }
    }
}

/// Where a host build of the root workspace may be: `$CARGO_TARGET_DIR`
/// (relative to the repository root, as cargo resolves it from there) if
/// set, then `<repo>/target`.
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

fn fail(msg: &str) -> ! {
    eprintln!("error: {msg}");
    panic!("{msg}");
}
