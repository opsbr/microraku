//! `xtask board [--port PORT] [NAME [KEY]]`: the board definitions of both
//! firmware ports for the shell tools, which cannot read Rust constants:
//! the rp2 boards (`rp2_logic::boards`, ADR 0014 D6) and the ESP boards
//! (`esp_logic::boards`, ADR 0018 D3). `tools/run-hw` and
//! `tools/build-rp2` take the target, the Cargo feature, the USB product
//! string and the firmware's file name from here.
//!
//! Without a name, lists the boards (`NAME CHIP`, the rp2 boards first),
//! or one port's with `--port rp2|esp`; with a name, prints `KEY VALUE`
//! lines; with a key, prints that value alone. Every board has the keys
//! `port`, `name`, `chip`, `target`, `feature`, `chip_feature`,
//! `default_profile`, `elf`, `elf_tethered`, the flash plan's, the RAM
//! split's, the REPL's and the images' limits, `clock_hz`, `watchdog_ms`
//! and `test_pins`; each port adds its own (rp2: the probe-rs chip, the UF2
//! family, the USB product, how to put the board in BOOTSEL by hand
//! (`bootsel_how`); esp: the console, espflash's chip, flash size
//! and mode, the stack, guard, PSRAM, LED and BOOT button).

use esp_logic::boards as esp;
use rp2_logic::boards::{self as rp2, GcHeap, Led, Profile, RunTime, RUST_HEAP_IDLE};

/// A board of either port.
#[derive(Clone, Copy)]
pub enum Board {
    /// `ports/rp2`.
    Rp2(&'static rp2::BoardDef),
    /// `ports/esp`.
    Esp(&'static esp::BoardDef),
}

/// The ports, by the name `--port` takes.
pub const PORTS: [&str; 2] = ["rp2", "esp"];

impl Board {
    /// The board's name.
    pub fn name(self) -> &'static str {
        match self {
            Board::Rp2(b) => b.name,
            Board::Esp(b) => b.name,
        }
    }

    /// The board's chip's name.
    pub fn chip(self) -> &'static str {
        match self {
            Board::Rp2(b) => b.chip.name(),
            Board::Esp(b) => b.chip.name(),
        }
    }

    /// The port's name (`rp2`, `esp`).
    pub fn port(self) -> &'static str {
        match self {
            Board::Rp2(_) => "rp2",
            Board::Esp(_) => "esp",
        }
    }

    pub fn toolchain(self) -> &'static str {
        match self {
            Board::Esp(b) if b.chip.needs_esp_toolchain() => "esp",
            _ => "stable",
        }
    }

    pub fn default_profile(self) -> &'static str {
        match self {
            Board::Rp2(b) => b.default_profile.name(),
            Board::Esp(b) => b.default_profile.name(),
        }
    }
}

/// Every board, the rp2 port's first.
pub fn all() -> Vec<Board> {
    rp2::BOARDS
        .iter()
        .map(Board::Rp2)
        .chain(esp::BOARDS.iter().map(Board::Esp))
        .collect()
}

/// A board by name.
pub fn by_name(name: &str) -> Option<Board> {
    all().into_iter().find(|b| b.name() == name)
}

const TOOLCHAINS: [&str; 2] = ["stable", "esp"];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Gate,
    Budgets,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lists {
    Both,
    Gate,
    GateCheck,
    Budgets,
}

impl Lists {
    fn includes(self, purpose: Purpose) -> bool {
        match self {
            Lists::Both => true,
            Lists::Gate | Lists::GateCheck => purpose == Purpose::Gate,
            Lists::Budgets => purpose == Purpose::Budgets,
        }
    }
}

const EXTRA_BUILDS: [(&str, &str, Lists); 10] = [
    ("pico", "tethered", Lists::Both),
    ("pico", "full+test-commands", Lists::GateCheck),
    ("pico2", "tethered", Lists::Gate),
    ("nano-rp2040", "tethered", Lists::Gate),
    ("esp32c3-rust", "tethered", Lists::Both),
    ("esp32c6-devkitc", "full+test-commands", Lists::GateCheck),
    ("esp32s3-devkitc", "tethered", Lists::Both),
    ("esp32s3-devkitc", "psram", Lists::Both),
    (
        "esp32s3-devkitc",
        "full+test-commands+sp-monitor-probe",
        Lists::GateCheck,
    ),
    ("esp32s3-qemu", "psram", Lists::Budgets),
];

#[derive(Clone, Copy)]
pub struct Build {
    pub board: Board,
    pub profile: &'static str,
    pub check: bool,
}

impl Build {
    fn line(self) -> String {
        let check = if self.check { " check" } else { "" };
        format!("{} {}{check}\n", self.board.name(), self.profile)
    }
}

fn gate_links_firmware(board: Board) -> bool {
    matches!(board, Board::Esp(_))
}

pub fn builds(purpose: Purpose) -> Vec<Build> {
    let mut out = Vec::new();
    for board in all() {
        let extras = EXTRA_BUILDS
            .iter()
            .filter(|(name, ..)| *name == board.name())
            .map(|&(_, profile, lists)| (profile, lists));
        for (profile, lists) in
            std::iter::once((board.default_profile(), Lists::Both)).chain(extras)
        {
            if lists.includes(purpose) {
                out.push(Build {
                    board,
                    profile,
                    check: lists == Lists::GateCheck
                        || (purpose == Purpose::Gate && !gate_links_firmware(board)),
                });
            }
        }
    }
    out
}

pub fn list_builds(
    list: &str,
    port: Option<&str>,
    toolchain: Option<&str>,
) -> Result<String, String> {
    let purpose = match list {
        "gate" => Purpose::Gate,
        "budgets" => Purpose::Budgets,
        _ => return Err(format!("no build list `{list}` (lists: gate, budgets)")),
    };
    known_port(port)?;
    if let Some(t) = toolchain.filter(|t| !TOOLCHAINS.contains(t)) {
        return Err(format!(
            "no toolchain `{t}` (toolchains: {})",
            TOOLCHAINS.join(", ")
        ));
    }
    Ok(builds(purpose)
        .into_iter()
        .filter(|b| port.is_none_or(|p| b.board.port() == p))
        .filter(|b| toolchain.is_none_or(|t| b.board.toolchain() == t))
        .map(Build::line)
        .collect())
}

fn known_port(port: Option<&str>) -> Result<(), String> {
    match port {
        Some(p) if !PORTS.contains(&p) => {
            Err(format!("no port `{p}` (ports: {})", PORTS.join(", ")))
        }
        _ => Ok(()),
    }
}

/// The keys and values of a board, in a stable order.
pub fn pairs(b: Board) -> Vec<(&'static str, String)> {
    match b {
        Board::Rp2(b) => rp2_pairs(b),
        Board::Esp(b) => esp_pairs(b),
    }
}

/// The keys both ports share, from the run-time half.
fn run_pairs(run: &RunTime, out: &mut Vec<(&'static str, String)>) {
    let repl = run.repl;
    let images = run.images;
    out.extend([
        ("max_depth", repl.max_depth.to_string()),
        ("stack_margin", repl.stack_margin.to_string()),
        ("eval_stack", repl.eval_stack.to_string()),
        ("repl_heap_reserve", repl.heap_reserve.to_string()),
        ("max_ram_image", images.max_ram_image.to_string()),
        ("repl_budget", images.repl_budget.to_string()),
        ("install_headroom", images.install_headroom.to_string()),
        ("rust_heap_limit", images.rust_heap_limit.to_string()),
        // The idle figure every board's Rust-heap contract is checked
        // against (the same for every board); tools/test-qemu-tether
        // checks that the booted firmware stays within it.
        ("rust_heap_idle", RUST_HEAP_IDLE.to_string()),
        ("clock_hz", run.clock_hz.to_string()),
        // The watchdog's period (port-neutral: `port_common::safeboot`,
        // the RP2040's doubled LOAD included): tools/run-hw times its
        // deliberate hang against it.
        (
            "watchdog_ms",
            (rp2_logic::safeboot::WATCHDOG_US / 1000).to_string(),
        ),
        // The unconnected pins t/hw's untagged edge and latency programs
        // drive (`TEST0`, `TEST1`; ADR 0018 D11).
        (
            "test_pins",
            format!("{} {}", run.pins.test[0], run.pins.test[1]),
        ),
    ]);
}

fn rp2_pairs(b: &rp2::BoardDef) -> Vec<(&'static str, String)> {
    let full = b.ram(Profile::Full);
    let mut v = vec![
        ("port", "rp2".to_string()),
        ("name", b.name.to_string()),
        ("chip", b.chip.name().to_string()),
        ("target", b.chip.target().to_string()),
        ("feature", b.feature.to_string()),
        ("chip_feature", b.chip.feature().to_string()),
        ("probe_chip", b.chip.probe_chip().to_string()),
        ("uf2_family", b.chip.uf2_family_name().to_string()),
        ("usb_product", b.usb.product.to_string()),
        ("bootsel_how", b.bootsel_how.to_string()),
        ("default_profile", b.default_profile.name().to_string()),
        ("elf", elf_name(b.name, "full")),
        ("elf_tethered", elf_name(b.name, "tethered")),
        ("flash_bytes", b.link.flash.flash_size.to_string()),
        ("firmware_bytes", b.link.flash.firmware.size.to_string()),
        ("rust_heap", full.rust_heap.to_string()),
        (
            "gc_heap",
            match full.gc_heap {
                GcHeap::Fixed(n) => n.to_string(),
                GcHeap::Rest => "rest".to_string(),
            },
        ),
    ];
    run_pairs(&b.run, &mut v);
    v
}

fn esp_pairs(b: &'static esp::BoardDef) -> Vec<(&'static str, String)> {
    let ram = b.link.ram;
    let mut v = vec![
        ("port", "esp".to_string()),
        ("name", b.name.to_string()),
        ("chip", b.chip.name().to_string()),
        ("target", b.chip.target().to_string()),
        ("feature", b.feature.to_string()),
        ("chip_feature", b.chip.feature().to_string()),
        // `esp` when the build needs Espressif's toolchain (tools/esp-cargo).
        ("toolchain", Board::Esp(b).toolchain().to_string()),
        ("espflash_chip", b.chip.name().to_string()),
        ("console", b.console.name().to_string()),
        ("default_profile", b.default_profile.name().to_string()),
        ("elf", elf_name(b.name, "full")),
        ("elf_tethered", elf_name(b.name, "tethered")),
        // The `gc-psram` build's ELF (S3 boards with PSRAM; tools/build-esp
        // BOARD psram).
        ("elf_psram", elf_name(b.name, "psram")),
        // The plan's size (4 MiB on the C6 and C3, 8 MiB on the S3, ADR
        // 0018 D6) and its partition table in ports/esp (espflash
        // --partition-table), the board's flash chip (--flash-size) and
        // mode (--flash-mode).
        ("flash_bytes", b.link.flash.flash_size.to_string()),
        (
            "partition_table",
            esp_logic::partitions::file_name(&b.link.flash).to_string(),
        ),
        ("flash_chip_bytes", b.link.flash_bytes.to_string()),
        ("flash_mode", b.link.flash_mode.name().to_string()),
        ("firmware_bytes", b.link.flash.firmware.size.to_string()),
        (
            "app_bytes",
            esp_logic::mmu::app(&b.link.flash).size.to_string(),
        ),
        ("rust_heap", ram.rust_heap.to_string()),
        // Carved at boot from what the statics leave (ADR 0018 D7).
        ("gc_heap", "carved".to_string()),
        ("stack", ram.stack.to_string()),
        ("guard", ram.guard.to_string()),
        (
            "psram_bytes",
            b.link.psram.map_or(0, |p| p.bytes).to_string(),
        ),
        (
            "led",
            match b.run.led {
                None => "none".to_string(),
                Some(Led::Gpio {
                    gpio,
                    active_low: false,
                }) => format!("gpio {gpio}"),
                Some(Led::Gpio {
                    gpio,
                    active_low: true,
                }) => format!("gpio-active-low {gpio}"),
                Some(Led::Ws2812 { gpio }) => format!("ws2812 {gpio}"),
            },
        ),
        (
            "boot_button",
            b.boot_button.map_or("none".to_string(), |g| g.to_string()),
        ),
        // Espressif's QEMU (ADR 0018 D12): no pads, no real time
        // (tools/run-hw: `# requires: pads` unmet, t/hw skipped).
        (
            "emulated",
            if b.emulated { "yes" } else { "no" }.to_string(),
        ),
        // What stops the deliberate overflow (ADR 0018 D9; run-hw's test
        // 10 is skipped with `none`).
        (
            "overflow_guard",
            b.overflow_guard().unwrap_or("none").replace(' ', "-"),
        ),
        // The mask ROM's instruction window, `0x<first> 0x<end>`: the
        // post-link check (tools/check-esp-elf, ADR 0018 D8) fails a float
        // or 64-bit helper that resolves there.
        (
            "rom_window",
            format!(
                "{:#010x} {:#010x}",
                b.chip.rom_window().base,
                b.chip.rom_window().end()
            ),
        ),
        // Main RAM as esp-hal gives it to the app, `0x<first> 0x<end>`.
        (
            "main_ram",
            format!(
                "{:#010x} {:#010x}",
                b.chip.main_ram().base,
                b.chip.main_ram().end()
            ),
        ),
    ];
    run_pairs(&b.run, &mut v);
    v
}

/// The file the tools copy a build to: `microraku-<board>[-<profile>].elf`
/// (cargo names every build after its port: `microraku-rp2`,
/// `microraku-esp`).
pub fn elf_name(board: &str, profile: &str) -> String {
    match profile {
        "full" => format!("microraku-{board}.elf"),
        _ => format!("microraku-{board}-{profile}.elf"),
    }
}

/// Runs the command (`--port` already split off); returns its output.
pub fn run(port: Option<&str>, positional: &[String]) -> Result<String, String> {
    known_port(port)?;
    let boards: Vec<Board> = all()
        .into_iter()
        .filter(|b| port.is_none_or(|p| b.port() == p))
        .collect();
    match positional {
        [] => Ok(boards
            .iter()
            .map(|b| format!("{} {}\n", b.name(), b.chip()))
            .collect()),
        [name, rest @ ..] => {
            let b = boards
                .iter()
                .copied()
                .find(|b| b.name() == name)
                .ok_or_else(|| {
                    let known: Vec<&str> = boards.iter().map(|b| b.name()).collect();
                    format!("no board `{name}` (boards: {})", known.join(", "))
                })?;
            let pairs = pairs(b);
            match rest {
                [] => Ok(pairs.iter().map(|(k, v)| format!("{k} {v}\n")).collect()),
                [key] => pairs
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| format!("{v}\n"))
                    .ok_or_else(|| {
                        let keys: Vec<&str> = pairs.iter().map(|(k, _)| *k).collect();
                        format!("board {name} has no key `{key}` (keys: {})", keys.join(" "))
                    }),
                _ => Err("usage: board [--port PORT] [NAME [KEY]]".to_string()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn lists_both_ports() {
        let listed = run(None, &[]).unwrap();
        assert_eq!(
            listed,
            run(Some("rp2"), &[]).unwrap() + &run(Some("esp"), &[]).unwrap()
        );
        assert_eq!(
            listed.lines().count(),
            rp2::BOARDS.len() + esp::BOARDS.len()
        );
        let mut names: Vec<&str> = listed
            .lines()
            .map(|l| l.split(' ').next().unwrap())
            .collect();
        for name in &names {
            assert_eq!(
                run(None, &s(&[name, "feature"])).unwrap(),
                format!("board-{name}\n")
            );
        }
        let n = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), n);
        assert!(run(Some("nrf"), &[])
            .unwrap_err()
            .contains("ports: rp2, esp"));
        assert!(run(Some("rp2"), &s(&["esp32c3-rust"])).is_err());
    }

    #[test]
    fn todays_build_lists() {
        let gate = "\
pico full check
pico tethered check
pico full+test-commands check
pico2 full check
pico2 tethered check
nano-rp2040 full check
nano-rp2040 tethered check
esp32c6-devkitc full
esp32c6-devkitc full+test-commands check
esp32c6-nesso full
esp32s3-devkitc full
esp32s3-devkitc tethered
esp32s3-devkitc psram
esp32s3-devkitc full+test-commands+sp-monitor-probe check
esp32s3-devkitc-v10 full
esp32s3-xiao full
esp32s3-papers3 full
esp32s3-nano full
esp32s3-qemu full
esp32c3-rust full
esp32c3-rust tethered
esp32c3-qemu full
";
        let budgets = "\
pico full
pico tethered
pico2 full
nano-rp2040 full
esp32c6-devkitc full
esp32c6-nesso full
esp32s3-devkitc full
esp32s3-devkitc tethered
esp32s3-devkitc psram
esp32s3-devkitc-v10 full
esp32s3-xiao full
esp32s3-papers3 full
esp32s3-nano full
esp32s3-qemu full
esp32s3-qemu psram
esp32c3-rust full
esp32c3-rust tethered
esp32c3-qemu full
";
        let board_of = |l: &str| l.split(' ').next().unwrap().to_string();
        let todays_boards: Vec<String> = gate.lines().map(board_of).collect();
        let of_todays_boards = |listed: String| -> String {
            listed
                .lines()
                .filter(|l| todays_boards.contains(&board_of(l)))
                .map(|l| format!("{l}\n"))
                .collect()
        };
        for (list, pinned) in [("gate", gate), ("budgets", budgets)] {
            let listed = of_todays_boards(list_builds(list, None, None).unwrap());
            assert_eq!(listed, pinned, "--builds {list}");
        }
        assert_eq!(
            of_todays_boards(list_builds("gate", Some("esp"), Some("stable")).unwrap()),
            "esp32c6-devkitc full\nesp32c6-devkitc full+test-commands check\n\
             esp32c6-nesso full\nesp32c3-rust full\nesp32c3-rust tethered\nesp32c3-qemu full\n"
        );
        assert_eq!(
            list_builds("gate", None, Some("esp")).unwrap(),
            list_builds("gate", Some("esp"), None)
                .unwrap()
                .lines()
                .filter(|l| l.starts_with("esp32s3-"))
                .map(|l| format!("{l}\n"))
                .collect::<String>()
        );
        assert!(list_builds("nightly", None, None)
            .unwrap_err()
            .contains("lists: gate, budgets"));
        assert!(list_builds("gate", Some("nrf"), None)
            .unwrap_err()
            .contains("ports: rp2, esp"));
        assert!(list_builds("gate", None, Some("nightly"))
            .unwrap_err()
            .contains("toolchains: stable, esp"));
        for (name, ..) in EXTRA_BUILDS {
            assert!(by_name(name).is_some(), "EXTRA_BUILDS names no board `{name}`");
        }
    }

    #[test]
    fn pico2_values() {
        let get = |k| run(None, &s(&["pico2", k])).unwrap();
        assert_eq!(get("port"), "rp2\n");
        assert_eq!(get("target"), "thumbv8m.main-none-eabihf\n");
        assert_eq!(get("feature"), "board-pico2\n");
        assert_eq!(get("probe_chip"), "RP235x\n");
        assert_eq!(get("uf2_family"), "rp2350-arm-s\n");
        assert_eq!(get("usb_product"), "microraku-pico2\n");
        assert_eq!(get("elf"), "microraku-pico2.elf\n");
        assert_eq!(get("elf_tethered"), "microraku-pico2-tethered.elf\n");
        assert_eq!(get("gc_heap"), "327680\n");
        assert_eq!(get("rust_heap_limit"), "32768\n");
        assert_eq!(get("max_depth"), "32\n");
        assert_eq!(get("test_pins"), "2 3\n");
    }

    #[test]
    fn pico_values() {
        let get = |k| run(None, &s(&["pico", k])).unwrap();
        assert_eq!(get("target"), "thumbv6m-none-eabi\n");
        assert_eq!(get("probe_chip"), "RP2040\n");
        assert_eq!(get("uf2_family"), "rp2040\n");
        assert_eq!(get("gc_heap"), "rest\n");
        assert_eq!(get("max_depth"), "20\n");
    }

    #[test]
    fn nano_rp2040_values() {
        let get = |k| run(Some("rp2"), &s(&["nano-rp2040", k])).unwrap();
        assert_eq!(get("chip"), "rp2040\n");
        assert_eq!(get("target"), "thumbv6m-none-eabi\n");
        assert_eq!(get("feature"), "board-nano-rp2040\n");
        assert_eq!(get("chip_feature"), "rp2040\n");
        assert_eq!(get("probe_chip"), "RP2040\n");
        assert_eq!(get("uf2_family"), "rp2040\n");
        assert_eq!(get("usb_product"), "microraku-nano-rp2040\n");
        assert_eq!(get("default_profile"), "full\n");
        assert_eq!(get("elf"), "microraku-nano-rp2040.elf\n");
        assert_eq!(get("elf_tethered"), "microraku-nano-rp2040-tethered.elf\n");
        assert_eq!(get("flash_bytes"), "2097152\n");
        assert_eq!(get("gc_heap"), "rest\n");
        assert_eq!(get("max_depth"), "20\n");
        assert_eq!(get("test_pins"), "25 15\n");
        assert_eq!(get("bootsel_how"), "connect REC to GND and press RST\n");
    }

    #[test]
    fn esp_values() {
        let get = |b, k| run(Some("esp"), &s(&[b, k])).unwrap();
        assert_eq!(get("esp32c6-devkitc", "port"), "esp\n");
        assert_eq!(
            get("esp32c6-devkitc", "target"),
            "riscv32imac-unknown-none-elf\n"
        );
        assert_eq!(get("esp32c6-devkitc", "feature"), "board-esp32c6-devkitc\n");
        assert_eq!(get("esp32c6-devkitc", "toolchain"), "stable\n");
        assert_eq!(get("esp32c6-devkitc", "console"), "usj\n");
        assert_eq!(get("esp32c6-devkitc", "led"), "ws2812 8\n");
        assert_eq!(get("esp32c6-devkitc", "test_pins"), "2 3\n");
        assert_eq!(get("esp32c6-devkitc", "flash_chip_bytes"), "8388608\n");
        assert_eq!(get("esp32c6-devkitc", "flash_mode"), "dio\n");
        assert_eq!(get("esp32c6-devkitc", "app_bytes"), "983040\n");
        assert_eq!(
            get("esp32c6-devkitc", "elf"),
            "microraku-esp32c6-devkitc.elf\n"
        );
        assert_eq!(get("esp32s3-devkitc", "toolchain"), "esp\n");
        assert_eq!(
            get("esp32s3-devkitc", "target"),
            "xtensa-esp32s3-none-elf\n"
        );
        assert_eq!(get("esp32s3-devkitc", "psram_bytes"), "8388608\n");
        assert_eq!(get("esp32s3-devkitc", "partition_table"), "partitions-8mb.csv\n");
        assert_eq!(get("esp32c6-devkitc", "partition_table"), "partitions.csv\n");
        assert_eq!(get("esp32s3-devkitc", "app_bytes"), "2031616\n");
        assert_eq!(
            get("esp32s3-devkitc", "elf_psram"),
            "microraku-esp32s3-devkitc-psram.elf\n"
        );
        assert_eq!(get("esp32s3-papers3", "test_pins"), "1 2\n");
        assert_eq!(get("esp32s3-papers3", "led"), "gpio 0\n");
        assert_eq!(get("esp32s3-nano", "test_pins"), "5 6\n");
        assert_eq!(get("esp32s3-nano", "led"), "gpio 48\n");
        assert_eq!(get("esp32s3-nano", "flash_chip_bytes"), "16777216\n");
        assert_eq!(get("esp32s3-nano", "psram_bytes"), "8388608\n");
        assert_eq!(get("esp32s3-nano", "boot_button"), "0\n");
        // The Nesso N1: no GPIO LED (the green one is an expander pin), no
        // BOOT button the firmware reads, HAT D2/D3 as the test pins.
        assert_eq!(get("esp32c6-nesso", "feature"), "board-esp32c6-nesso\n");
        assert_eq!(get("esp32c6-nesso", "target"), "riscv32imac-unknown-none-elf\n");
        assert_eq!(get("esp32c6-nesso", "toolchain"), "stable\n");
        assert_eq!(get("esp32c6-nesso", "console"), "usj\n");
        assert_eq!(get("esp32c6-nesso", "led"), "none\n");
        assert_eq!(get("esp32c6-nesso", "boot_button"), "none\n");
        assert_eq!(get("esp32c6-nesso", "test_pins"), "2 6\n");
        assert_eq!(get("esp32c6-nesso", "flash_chip_bytes"), "16777216\n");
        assert_eq!(get("esp32c6-nesso", "flash_bytes"), "4194304\n");
        assert_eq!(get("esp32c6-nesso", "partition_table"), "partitions.csv\n");
        assert_eq!(get("esp32c6-nesso", "overflow_guard"), "trigger-2\n");
        assert_eq!(get("esp32c6-nesso", "elf"), "microraku-esp32c6-nesso.elf\n");
        assert_eq!(get("esp32s3-qemu", "console"), "uart0\n");
        assert_eq!(get("esp32s3-qemu", "flash_chip_bytes"), "8388608\n");

        assert_eq!(get("esp32s3-xiao", "led"), "gpio-active-low 21\n");
        assert_eq!(get("esp32c3-rust", "led"), "gpio 7\n");
        assert_eq!(get("esp32c3-rust", "test_pins"), "3 4\n");
        assert_eq!(get("esp32c3-rust", "boot_button"), "9\n");
        assert_eq!(get("esp32c6-devkitc", "rom_window"), "0x40000000 0x4004ac00\n");
        assert_eq!(get("esp32c3-rust", "rom_window"), "0x40000000 0x40060000\n");
        assert_eq!(get("esp32c3-rust", "main_ram"), "0x3fc80000 0x3fcce400\n");
        assert_eq!(get("esp32c3-qemu", "console"), "uart0\n");
        assert_eq!(get("esp32c3-qemu", "led"), "gpio 7\n");
        assert_eq!(get("esp32s3-qemu", "led"), "gpio 21\n");
        assert_eq!(get("esp32c3-qemu", "emulated"), "yes\n");
        assert_eq!(get("esp32c3-rust", "emulated"), "no\n");
        assert_eq!(get("esp32c3-qemu", "overflow_guard"), "none\n");
        assert_eq!(get("esp32s3-qemu", "overflow_guard"), "DBREAK0\n");
        assert_eq!(get("esp32c6-devkitc", "overflow_guard"), "trigger-2\n");
        assert_eq!(get("esp32c3-qemu", "boot_button"), "none\n");
        assert_eq!(get("esp32c3-qemu", "gc_heap"), "carved\n");
        assert_eq!(get("esp32c3-qemu", "stack"), "57344\n");
    }

    #[test]
    fn every_key_once_and_errors() {
        let pico2 = run(None, &s(&["pico2"])).unwrap();
        assert!(pico2.starts_with("port rp2\nname pico2\nchip rp2350\n"));
        assert!(run(None, &s(&["pico3"]))
            .unwrap_err()
            .contains("boards: pico, pico2, nano-rp2040, esp32c6-devkitc"));
        assert!(run(None, &s(&["pico2", "nope"]))
            .unwrap_err()
            .contains("no key `nope`"));
        assert!(run(None, &s(&["pico2", "a", "b"])).is_err());
        for b in all() {
            let p = pairs(b);
            let mut keys: Vec<&str> = p.iter().map(|(k, _)| *k).collect();
            keys.sort_unstable();
            let n = keys.len();
            keys.dedup();
            assert_eq!(keys.len(), n, "{}: a key twice", b.name());
            // The keys every board has.
            for k in [
                "port",
                "name",
                "chip",
                "target",
                "feature",
                "default_profile",
                "elf",
                "elf_tethered",
                "flash_bytes",
                "rust_heap",
                "gc_heap",
                "max_depth",
                "test_pins",
                "watchdog_ms",
            ] {
                assert!(keys.contains(&k), "{}: no {k}", b.name());
            }
            // Every board's watchdog: 8 s (on the RP2040 through its
            // doubled LOAD, RP2040-E1).
            assert_eq!(
                run(None, &s(&[b.name(), "watchdog_ms"])).unwrap(),
                "8000\n",
                "{}",
                b.name()
            );
        }
        // The UF2 family names are ones `xtask uf2 --family` knows.
        for b in rp2::BOARDS {
            assert_eq!(
                crate::uf2::family(b.chip.uf2_family_name()),
                Ok(b.chip.uf2_family())
            );
        }
    }
}
