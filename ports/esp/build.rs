//! Selects the board, generates its partition table and the constants the
//! firmware includes, and selects the linker scripts (ADR 0018 D3).
//!
//! **Board.** `esp_logic::boards` holds the board definitions. The build's
//! Cargo features must select exactly one board (`board-<name>`), be built
//! for its chip's target, carry no other chip's feature, and ask for
//! `gc-psram` only on a board with PSRAM; anything else fails here with one
//! sentence. `board.rs` in `OUT_DIR` (included by `main.rs`) names the
//! board, the size profile (`standalone-repl` on: `full`; off:
//! `tethered`) and the Rust heap; the console is a `cfg`
//! (`console_usj`, `console_uart0`).
//!
//! **Partition table.** The board's flash plan (`port_common::layout`) is
//! the single source of truth for flash (ADR 0010, ADR 0018 D6):
//! `partitions.csv` and `partitions.bin` in `OUT_DIR` are generated from it
//! (`esp_logic::partitions`), and the checked-in `partitions.csv` the
//! runners give espflash must equal the generated one, or the build fails
//! with one sentence.
//!
//! **Linking.** esp-hal's `linkall.x` (its build script puts it on the
//! search path). Link arguments are emitted here rather than as rustflags
//! in `.cargo/config.toml`, so a `RUSTFLAGS` from the environment (the root
//! justfile exports one for mold) cannot silently drop them.
//!
//! Step 5 adds the prelude blob (as `ports/rp2/build.rs`), the port's
//! `rom-functions.x` (ADR 0018 D8) and the RAM-placement inputs.

use std::env;
use std::fs;
use std::path::PathBuf;

use esp_logic::boards::{self, BoardDef, Console, Profile, SelectError};
use esp_logic::partitions;

fn main() {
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
    let checked_in = manifest.join("partitions.csv");
    println!("cargo:rerun-if-changed={}", checked_in.display());
    if fs::read_to_string(&checked_in).ok().as_deref() != Some(csv.as_str()) {
        fail(&format!(
            "ports/esp/partitions.csv is not the table of the flash plan: replace it with {}",
            out.join("partitions.csv").display()
        ));
    }

    // The console, as a cfg. main.rs wires UART0 to GPIO21/20 (the C3's
    // UART0 pins).
    if let Console::Uart0 { tx, rx } = board.console {
        if (tx, rx) != (21, 20) {
            fail(&format!(
                "board {}: main.rs wires UART0 to GPIO21 (TX) and GPIO20 (RX), not {tx} and {rx}",
                board.name
            ));
        }
    }
    println!("cargo::rustc-check-cfg=cfg(console_usj)");
    println!("cargo::rustc-check-cfg=cfg(console_uart0)");
    match board.console {
        Console::UsbSerialJtag { .. } => println!("cargo:rustc-cfg=console_usj"),
        Console::Uart0 { .. } => println!("cargo:rustc-cfg=console_uart0"),
    }
    fs::write(out.join("board.rs"), board_rs(board, profile)).expect("write board.rs");

    println!("cargo:rustc-link-arg-bins=-Tlinkall.x");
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
                     (or `cargo c6`, `cargo c3`)",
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

/// The constants `main.rs` includes.
fn board_rs(b: &BoardDef, profile: Profile) -> String {
    format!(
        "/// The board's name (banner, `HELLO`).\n\
         pub const BOARD: &str = {:?};\n\
         /// The chip's name (`Board::chip()`).\n\
         pub const CHIP: &str = {:?};\n\
         /// The size profile (`full`, `tethered`).\n\
         pub const PROFILE: &str = {:?};\n\
         /// The Rust heap in the reclaimed region, bytes (ADR 0018 D7).\n\
         pub const RUST_HEAP_BYTES: usize = {};\n",
        b.name,
        b.chip.name(),
        profile.name(),
        b.link.ram.rust_heap,
    )
}

/// Stops the build with one sentence.
fn fail(msg: &str) -> ! {
    eprintln!("error: {msg}");
    panic!("{msg}");
}
