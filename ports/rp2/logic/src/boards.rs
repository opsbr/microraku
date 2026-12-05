//! Board definitions as data (ADR 0014 D6): one `const` [`BoardDef`] per
//! board ([`PICO`], [`PICO2`], [`NANO_RP2040`]), checked at compile time like
//! `port_common::layout`'s flash plans, read by the firmware's build
//! script (board selection, `memory.x`), by the firmware (the run-time
//! values) and, through `xtask board`, by the shell tools.
//!
//! A definition has a **link-time** part ([`LinkTime`]: flash plan, boot
//! block, RAM split per size profile), baked into a firmware build, the
//! USB identity ([`Usb`]), and a **run-time** part
//! ([`port_common::board::RunTime`], shared with the other ports since ADR
//! 0018 D3: REPL and image limits, the LED, named pins, clock, the
//! `:bootsel` sentence), which the firmware reads as constants (releases
//! keep per-board builds, ADR 0019 D1, so no board blob reads it at run
//! time). Every board and the host keep the same global names: boards
//! differ in values, never in names (D6), so one VM build id serves every
//! board of a checkout.
//!
//! **The Rust-heap contract** (D3), checked by [`BoardDef::validate`] for
//! every profile through [`port_common::board::RunTime::check_rust_heap`]
//! against the stated idle figure [`RUST_HEAP_IDLE`].

use port_common::layout::{self, FlashPlan};

pub use port_common::board::{
    ImageLimits, Led, PinName, Pins, ReplLimits, RunTime, RUST_HEAP_IDLE, RUST_HEAP_LIMIT,
};

use crate::chip::Chip;

/// What the Picos' `:bootsel` prints before they reboot into the boot
/// ROM's USB bootloader.
pub const BOOTSEL: &str = "rebooting into the USB bootloader: flash with picotool or copy a UF2";

/// The Picos' named pins: `GP0` up to `GP28` (the header ends there), and
/// GPIO 2 and 3 as `TEST0` and `TEST1` (unconnected on a bare board).
pub const PICO_PINS: Pins = Pins {
    prefix: "GP",
    last: 28,
    test: [2, 3],
};

/// The Picos' LED: GPIO 25, active high.
pub const PICO_LED: Led = Led::Gpio {
    gpio: 25,
    active_low: false,
};

/// How the board's boot ROM finds the firmware.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Boot {
    /// An RP2040 second stage bootloader for a W25Q080-compatible flash
    /// (embassy-rp's `boot2-w25q080`) in the first 256 bytes of flash.
    Boot2W25q080,
    /// An RP2350 `IMAGE_DEF` block in the first 4 KiB of flash (embassy-rp
    /// emits it).
    ImageDef,
}

impl Boot {
    /// The firmware's Cargo feature that selects this boot block, if any:
    /// a build script cannot enable a dependency's feature, so the board
    /// feature turns it on and `build.rs` checks it matches.
    pub const fn feature(self) -> Option<&'static str> {
        match self {
            Boot::Boot2W25q080 => Some("boot2-w25q080"),
            Boot::ImageDef => None,
        }
    }
}

/// A size profile: what one firmware build of a board contains.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Profile {
    /// The standalone REPL: the parser and the compiler on the board.
    Full,
    /// Without them (`--no-default-features`): programs and REPL lines
    /// are compiled by `microraku --board` on the host.
    Tethered,
}

impl Profile {
    /// Both profiles.
    pub const ALL: [Profile; 2] = [Profile::Full, Profile::Tethered];

    /// The profile's name (`tethered` names the firmware files:
    /// `microraku-<board>-tethered.elf`).
    pub const fn name(self) -> &'static str {
        match self {
            Profile::Full => "full",
            Profile::Tethered => "tethered",
        }
    }
}

/// Where the stacks live.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Stacks {
    /// One main stack (MSP) at the top of RAM, everything the heaps and
    /// statics leave, guarded by `MSPLIM` (the RP2350). Its floor is the
    /// linker symbol `_stack_end`.
    Single,
    /// Thread mode on the process stack (PSP), `thread` bytes at the bottom
    /// of RAM; handlers on the main stack (MSP), `handler` bytes at the top
    /// of RAM with `guard` bytes of MPU no-access region below it (the
    /// RP2040, ADR 0014 D1). The thread stack's floor is the linker symbol
    /// `__microraku_thread_stack_bottom`.
    Split {
        /// Thread stack (the runtime, the VM, the compiler), bytes.
        thread: u32,
        /// Handler stack (interrupts, the Embassy executor), bytes.
        handler: u32,
        /// No-access guard below the handler stack, bytes.
        guard: u32,
    },
}

/// The GC heap's size.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum GcHeap {
    /// A fixed size; the stack takes the rest ([`Stacks::Single`]).
    Fixed(u32),
    /// What the stacks, the statics and the Rust heap leave.
    Rest,
}

/// The RAM split of one size profile.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct RamSplit {
    /// Where the stacks are and how large.
    pub stacks: Stacks,
    /// The Rust heap (the VM's tables, RAM images, compiles), bytes.
    pub rust_heap: u32,
    /// The GC heap (every Raku value).
    pub gc_heap: GcHeap,
}

/// Where the USB serial number comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Serial {
    /// The flash's 64-bit unique ID: on the RP2040, `picotool --ser`
    /// matches a board in BOOTSEL by it, so the same serial selects the
    /// board in both modes.
    FlashUniqueId,
    /// The chip's 64-bit ID from OTP (the RP2350).
    ChipId,
}

/// The board's USB device identity.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct Usb {
    /// Vendor ID (the pid.codes test pair: private use only).
    pub vid: u16,
    /// Product ID.
    pub pid: u16,
    /// Manufacturer string: `microraku` (`microraku --board auto` looks
    /// for it in `/dev/serial/by-id`).
    pub manufacturer: &'static str,
    /// Product string, `microraku-<board>` (`tools/run-hw` finds the
    /// console by it).
    pub product: &'static str,
    /// Serial number source.
    pub serial: Serial,
}

/// The link-time part of a board definition: baked into a build.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct LinkTime {
    /// The flash partition plan.
    pub flash: FlashPlan,
    /// The boot block.
    pub boot: Boot,
    /// The RAM split of the `full` profile.
    pub full: RamSplit,
    /// The RAM split of the `tethered` profile.
    pub tethered: RamSplit,
}

/// A board.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct BoardDef {
    /// The board's name (`pico`, `pico2`): its firmware is
    /// `microraku-<name>[-tethered].elf`, and the banner and `HELLO` say it.
    pub name: &'static str,
    /// The firmware's Cargo feature that selects the board:
    /// `board-<name>` (checked).
    pub feature: &'static str,
    /// The chip (link time: target, RAM, MMIO table; run time:
    /// `Board::chip()`).
    pub chip: Chip,
    /// The profile a plain build of the board makes (the Cargo default
    /// feature `standalone-repl` is the `full` profile).
    pub default_profile: Profile,
    /// Link-time part.
    pub link: LinkTime,
    /// USB identity.
    pub usb: Usb,
    /// Run-time part.
    pub run: RunTime,
}

/// The Raspberry Pi Pico 2 (RP2350A): today's values (ADR 0012's split
/// and limits), unchanged by ADR 0014.
pub const PICO2: BoardDef = BoardDef {
    name: "pico2",
    feature: "board-pico2",
    chip: Chip::Rp2350,
    default_profile: Profile::Full,
    link: LinkTime {
        flash: layout::RP2350,
        boot: Boot::ImageDef,
        // The stack takes the rest (~49.6 KiB with today's statics).
        full: RamSplit {
            stacks: Stacks::Single,
            rust_heap: 128 * 1024,
            gc_heap: GcHeap::Fixed(320 * 1024),
        },
        tethered: RamSplit {
            stacks: Stacks::Single,
            rust_heap: 128 * 1024,
            gc_heap: GcHeap::Fixed(320 * 1024),
        },
    },
    run: RunTime {
        repl: ReplLimits {
            max_depth: 32,
            stack_margin: 6 * 1024,
            eval_stack: 20 * 1024,
            heap_reserve: 48 * 1024,
        },
        images: ImageLimits {
            max_ram_image: 32 * 1024,
            repl_budget: 16 * 1024,
            install_headroom: 16 * 1024,
            rust_heap_limit: RUST_HEAP_LIMIT,
        },
        led: Some(PICO_LED),
        pins: PICO_PINS,
        clock_hz: 150_000_000,
        bootsel: BOOTSEL,
    },
    usb: Usb {
        vid: 0x1209,
        pid: 0x0001,
        manufacturer: "microraku",
        product: "microraku-pico2",
        serial: Serial::ChipId,
    },
};
const _: () = PICO2.validate();

/// The Raspberry Pi Pico (RP2040), ADR 0014 D3 and D6. The RAM split is
/// the one after the boot-RAM cuts (M6 step 4): a 64 KiB Rust heap in both
/// profiles, the GC heap the rest. The firmware is built since M6 step 5
/// (static RAM 25,072 B, so a GC heap of 141,840 B in the full profile
/// and 154,144 B tethered), but has not run on a Pico 1: everything it
/// does on silicon is UNVERIFIED. The QEMU v6m tether firmware runs with
/// this definition (`ports/qemu/build.rs`, M6 step 3), which measured on
/// ARMv6-M code: the deepest compile at `max_depth` 20 takes 27.9 KB of
/// the 32 KiB thread stack; compile-time code needs up to 11.2 KB of
/// stack once it starts (`eval_stack` = that + 4 KiB); 79,296 B of GC
/// heap are free after boot (with the QEMU board's statics).
pub const PICO: BoardDef = BoardDef {
    name: "pico",
    feature: "board-pico",
    chip: Chip::Rp2040,
    default_profile: Profile::Full,
    link: LinkTime {
        flash: layout::PICO,
        boot: Boot::Boot2W25q080,
        full: RamSplit {
            stacks: Stacks::Split {
                thread: 32 * 1024,
                handler: 4 * 1024,
                guard: 1024,
            },
            rust_heap: 64 * 1024,
            gc_heap: GcHeap::Rest,
        },
        tethered: RamSplit {
            stacks: Stacks::Split {
                thread: 20 * 1024,
                handler: 4 * 1024,
                guard: 1024,
            },
            rust_heap: 64 * 1024,
            gc_heap: GcHeap::Rest,
        },
    },
    run: RunTime {
        repl: ReplLimits {
            max_depth: 20,
            stack_margin: 2 * 1024,
            eval_stack: 15 * 1024,
            heap_reserve: 40 * 1024,
        },
        images: ImageLimits {
            max_ram_image: 16 * 1024,
            repl_budget: 16 * 1024,
            install_headroom: 16 * 1024,
            rust_heap_limit: RUST_HEAP_LIMIT,
        },
        led: Some(PICO_LED),
        pins: PICO_PINS,
        clock_hz: 125_000_000,
        bootsel: BOOTSEL,
    },
    usb: Usb {
        vid: 0x1209,
        pid: 0x0001,
        manufacturer: "microraku",
        product: "microraku-pico",
        serial: Serial::FlashUniqueId,
    },
};
const _: () = PICO.validate();

/// The Arduino Nano RP2040 Connect (ABX00053; the RP2040's tier-2
/// board, M6): the Pico's chip, so the Pico's link-time
/// part (flash plan, boot2, both RAM splits), limits and clock; its own
/// pins, `LED`, `:bootsel` sentence and USB product string. Not run on
/// silicon yet: everything it does there is UNVERIFIED.
///
/// **Flash.** Arduino's bill of materials lists an AT25SF128A (16 MB,
/// U5), but Arduino also mounted an ISSI part on a batch (pico-sdk
/// commit cd4e53a, PR #537, by Arduino: "we were forced to mount an
/// alternative part number in a batch"), and moved the board to the
/// W25Q080 boot2, "requiring that the sticky bit [QE] has already been
/// programmed during production"; pico-sdk's board header and
/// arduino-pico (`boot2_w25q080_2_padded_checksum`) use it today. So the
/// board boots with the Pico's boot2 (embassy-rp's `boot2-w25q080`), not
/// `boot2-at25sf128a` (which embassy-rp 0.10.0 has, but which would not
/// suit the ISSI batch). The flash plan is the Pico's 2 MiB one
/// (`layout::PICO`): the firmware uses the first 2 MiB of the 16 MB chip
/// and leaves the rest, as the C6 boards leave half of theirs. The USB
/// serial is the flash's unique ID (`0x4B`), as on the Pico: Arduino's
/// mbed core reads it the same way (`flash_get_unique_id`) for its own
/// USB serial. The clock is the Pico's too: a 12 MHz MEMS oscillator
/// (U7, DSC6111) on XIN.
///
/// **Pins** (Arduino's D/A numbers are not GPIO numbers): D0 GPIO1 (RX),
/// D1 GPIO0 (TX), D2 GPIO25, D3 15, D4 16, D5 17, D6 18, D7 19, D8 20, D9
/// 21, D10 5, D11 7, D12 4, D13 6; A0-A3 GPIO26-29; A4/A5 GPIO12/13 (I2C0
/// SDA/SCL, 4.7 kΩ pull-ups, shared with the LSM6DSOX IMU and the
/// ATECC608A crypto chip); A6/A7 are the NINA-W102's ADC, not the
/// RP2040's. Wired on the board, on no header: GPIO2 (the NINA's GPIO0,
/// its boot strap), GPIO3 (the NINA's RESET_N, 220 kΩ pull-up: low holds
/// the module in reset), GPIO8-11 and 14 (SPI1 to the NINA: CIPO, CS,
/// ACK, COPI, SCK; also its UART), GPIO22/23 (the MP34DT06 microphone's
/// PDM data and clock), GPIO24 (the IMU's INT1). The rp2 port refuses no
/// GPIO (the Pico's GPIO 23, 24 and 29 are not refused either), so every
/// GPIO is named, `GP0` to `GP29` (A3 is GPIO29); a program that drives
/// GPIO8, 10 or 24 as an output fights the NINA's or the IMU's output.
/// The RGB LED is the NINA's (its GPIO 25-27), not the RP2040's.
///
/// **`LED`**: D13's orange LED (DL2) on GPIO6 (also SPI0 SCK), switched by
/// a 2N7002 with a 976 kΩ gate pull-down: lit when high.
/// **`TEST0`/`TEST1`**: D2 and D3 (GPIO25, GPIO15), neighbours on the
/// digital header with nothing else on them (as D2/D3 on the Nano ESP32);
/// for `t/hw` leave them **unconnected** (the pin tests use the pins' own
/// pulls as a wire-free edge source).
///
/// **The console** is the RP2040's USB (the firmware's CDC), as on the
/// Pico. **BOOTSEL**: the board has no BOOTSEL button: the REC pin
/// (JP2-13, next to GND) is the flash's chip select (`QSPI_CSn`), so
/// connecting REC to GND and pressing RST starts the boot ROM's USB
/// bootloader (Arduino's technical reference). Arduino's double tap of
/// RST and its 1200-baud touch of the USB serial port are its own
/// firmware's, which this firmware does not have (the touch reached the
/// boot ROM, `2e8a:0003`, on the user's board from Arduino's firmware,
/// 2026-12-04); under MicroRaku `:bootsel` and the tether's `bootsel`
/// work as on the Pico.
///
/// Sources: Arduino's ABX00053 datasheet (the AT25SF128A-MHB-T, "Board
/// Recovery", the JP1/JP2 headers, REC = BOOTSEL), its schematic (V3.4,
/// 2021-05-10: every net above), its full pinout, its technical reference
/// ("Forcing Bootloader": REC to GND, then RST), ArduinoCore-mbed's
/// `variants/NANO_RP2040_CONNECT` (`variant.cpp`: the D/A to GPIO map and
/// the internal pins; `pins_arduino.h`: NINA_RESETN, SPIWIFI_SS/ACK, PDM,
/// INT_IMU), arduino-pico's `variants/arduino_nano_connect/pins_arduino.h`
/// and `boards.txt`, pico-sdk's `boards/arduino_nano_rp2040_connect.h`
/// (LED 6, UART 0/1, I2C 12/13, `PICO_BOOT_STAGE2_CHOOSE_W25Q080`, 16 MB,
/// `PICO_FLASH_SPI_CLKDIV` 2) and embassy-rp 0.10.0's boot2 features.
/// UNVERIFIED until the board is on the bench: the user's board's flash
/// part (AT25SF128A or the ISSI one) and that the W25Q080 boot2 boots it,
/// that its unique ID reads back (the USB serial and `picotool --ser`),
/// the LED and the test pins' pulls on silicon, and every figure measured
/// so far on the v6m QEMU lane for the Pico.
pub const NANO_RP2040: BoardDef = BoardDef {
    name: "nano-rp2040",
    feature: "board-nano-rp2040",
    chip: Chip::Rp2040,
    default_profile: Profile::Full,
    link: PICO.link,
    run: RunTime {
        led: Some(NANO_RP2040_LED),
        pins: NANO_RP2040_PINS,
        bootsel: NANO_RP2040_BOOTSEL,
        ..PICO.run
    },
    usb: Usb {
        product: "microraku-nano-rp2040",
        ..PICO.usb
    },
};
const _: () = NANO_RP2040.validate();

/// The Nano RP2040 Connect's `:bootsel`: the firmware reboots into the
/// USB bootloader as a Pico's does; by hand, it takes the REC pin.
pub const NANO_RP2040_BOOTSEL: &str = "rebooting into the USB bootloader: flash with picotool or copy a UF2 (by hand: connect REC to GND and press RST)";

/// The Nano RP2040 Connect's named pins: `GP0` up to `GP29` (A3 is
/// GPIO29), and D2 and D3 (GPIO25, GPIO15) as `TEST0` and `TEST1`.
pub const NANO_RP2040_PINS: Pins = Pins {
    prefix: "GP",
    last: 29,
    test: [25, 15],
};

/// The Nano RP2040 Connect's `LED`: D13's LED on GPIO6, lit when high.
pub const NANO_RP2040_LED: Led = Led::Gpio {
    gpio: 6,
    active_low: false,
};

/// Every board, in the order the tools list them.
pub static BOARDS: [BoardDef; 3] = [PICO, PICO2, NANO_RP2040];

/// Static RAM the checks leave room for: the Pico 2's measured `.data` +
/// `.bss` (22,976 B) rounded up, plus the v6m RAM loop's ~1.9 KB.
const STATIC_ALLOWANCE: u32 = 26 * 1024;

/// The no-access region below SRAM that guards a split layout's thread
/// stack (ADR 0014 D1): larger than every frame of that stack (the
/// largest is `Runtime::new`'s, ~5 KB), so an overflowing frame cannot
/// step over it into memory that exists.
pub const LOW_GUARD: u32 = 8 * 1024;

/// The addresses of a split-stack layout ([`Stacks::Split`]), from the
/// bottom of RAM up:
///
/// ```text
/// low_guard   .. thread_bottom   MPU no-access (below SRAM)
/// thread_bottom .. thread_top    thread stack (PSP), grows down to thread_bottom
/// thread_top  .. guard           .data, .bss, the Rust heap, the GC heap (the rest)
/// guard       .. handler_bottom  MPU no-access
/// handler_bottom .. handler_top  handler stack (MSP): cortex-m-rt's _stack_end .. _stack_start
/// ```
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct SplitMap {
    /// Lowest address of the thread stack (its software floor,
    /// `__microraku_thread_stack_bottom`): the start of RAM.
    pub thread_bottom: u32,
    /// Top of the thread stack (`__microraku_thread_stack_top`, the initial
    /// PSP) and start of the linker's `RAM` region.
    pub thread_top: u32,
    /// Start of the guard below the handler stack: the end of the linker's
    /// `RAM` region and of the GC heap.
    pub guard: u32,
    /// Lowest address of the handler stack (`_stack_end`).
    pub handler_bottom: u32,
    /// Top of the handler stack (`_stack_start`): the end of RAM.
    pub handler_top: u32,
    /// Start of the guard below RAM ([`LOW_GUARD`] bytes up to
    /// `thread_bottom`).
    pub low_guard: u32,
}

impl BoardDef {
    /// The RAM split of `profile`.
    pub const fn ram(&self, profile: Profile) -> RamSplit {
        match profile {
            Profile::Full => self.link.full,
            Profile::Tethered => self.link.tethered,
        }
    }

    /// The fixed GC heap size of `profile`, or `None` when the GC heap is
    /// what the rest of RAM leaves (computed at link time).
    pub const fn gc_heap(&self, profile: Profile) -> Option<u32> {
        match self.ram(profile).gc_heap {
            GcHeap::Fixed(n) => Some(n),
            GcHeap::Rest => None,
        }
    }

    /// Where a split-stack layout puts the stacks and their guards in the
    /// chip's RAM (ADR 0014 D1), or `None` for a single stack. The
    /// firmware's `build.rs` writes these addresses into `memory.x`; the
    /// firmware arms the MPU guards from them.
    pub const fn split_map(&self, profile: Profile) -> Option<SplitMap> {
        let Stacks::Split {
            thread,
            handler,
            guard,
        } = self.ram(profile).stacks
        else {
            return None;
        };
        let (base, size) = self.chip.ram();
        let handler_top = base + size;
        let handler_bottom = handler_top - handler;
        Some(SplitMap {
            thread_bottom: base,
            thread_top: base + thread,
            guard: handler_bottom - guard,
            handler_bottom,
            handler_top,
            low_guard: base - LOW_GUARD,
        })
    }

    /// The GC heap of `profile` in bytes when the firmware's static RAM
    /// (`.data` + `.bss`, everything in RAM but the stacks and the two
    /// heaps) is `static_bytes`: the fixed size, or what a split layout
    /// leaves (the arithmetic of ADR 0014 D3's split tables; the linker
    /// computes the real value from the same terms, 16-byte aligned).
    pub const fn gc_heap_with_statics(&self, profile: Profile, static_bytes: u32) -> u32 {
        let split = self.ram(profile);
        match (split.gc_heap, self.split_map(profile)) {
            (GcHeap::Fixed(n), _) => n,
            (GcHeap::Rest, Some(m)) => m
                .guard
                .saturating_sub(m.thread_top + static_bytes + split.rust_heap),
            (GcHeap::Rest, None) => 0,
        }
    }

    /// The GPIO a name means on this board: `LED`, `TEST0`, `TEST1` or
    /// `GP0` up to the last header pin ([`RunTime::pin`]; a Pico's LED is
    /// a plain GPIO, [`BoardDef::validate`]).
    pub fn pin(&self, name: &str) -> Option<u8> {
        match self.run.pin(name)? {
            PinName::Gpio(n) => Some(n),
            PinName::Led(_) => None,
        }
    }

    /// The compile-time checks of a definition (call in a `const`):
    /// the boot block matches the chip, the flash plan is valid, each
    /// profile's RAM split fits the chip and keeps the Rust-heap contract.
    pub const fn validate(&self) {
        self.link.flash.validate();
        assert!(
            is_board_feature(self.feature.as_bytes(), self.name.as_bytes()),
            "a board's feature is board-<name>"
        );
        match (self.chip, self.link.boot) {
            (Chip::Rp2040, Boot::Boot2W25q080) | (Chip::Rp2350, Boot::ImageDef) => {}
            _ => panic!("the boot block does not suit the chip"),
        }
        let r = &self.run;
        r.validate();
        assert!(r.pins.last < 30, "bank 0 has 30 GPIOs");
        match r.led {
            Some(Led::Gpio {
                gpio,
                active_low: false,
            }) => assert!(gpio < 30, "the LED is not on a bank 0 GPIO"),
            Some(_) => panic!("a Pico's LED is a plain GPIO"),
            None => {}
        }
        self.validate_ram(Profile::Full);
        self.validate_ram(Profile::Tethered);
    }

    const fn validate_ram(&self, profile: Profile) {
        let split = self.ram(profile);
        let (_, ram) = self.chip.ram();
        // The Rust-heap contract (ADR 0014 D3).
        self.run
            .check_rust_heap(split.rust_heap, matches!(profile, Profile::Full));
        let fixed = match (split.stacks, split.gc_heap) {
            (Stacks::Single, GcHeap::Fixed(gc)) => {
                // The stack (the rest) must hold the deepest compile at the
                // board's max_depth (~7.2 KB + 0.9 KB per level on the M33,
                // ADR 0014) plus the margin.
                let stack = ram - STATIC_ALLOWANCE - split.rust_heap - gc;
                assert!(
                    stack >= 7_400 + 920 * self.run.repl.max_depth + self.run.repl.stack_margin,
                    "the stack left over is too small for max_depth"
                );
                split.rust_heap + gc
            }
            (
                Stacks::Split {
                    thread,
                    handler,
                    guard,
                },
                GcHeap::Rest,
            ) => {
                assert!(
                    handler >= 1024 && guard >= 1024,
                    "handler stack and guard too small"
                );
                assert!(
                    thread % 1024 == 0 && handler % 1024 == 0,
                    "stacks in whole KiB"
                );
                // PMSAv6 regions are a power of two, at least 256 B, at
                // an address aligned to their size.
                let (base, _) = self.chip.ram();
                let top = base + ram;
                assert!(
                    crate::mpu::no_access(0, top - handler - guard, guard).is_some(),
                    "the handler stack's guard is not an MPU region"
                );
                assert!(
                    crate::mpu::no_access(0, base - LOW_GUARD, LOW_GUARD).is_some(),
                    "the guard below RAM is not an MPU region"
                );
                thread + handler + guard + split.rust_heap
            }
            _ => panic!("one region takes the rest: the stack (Single) or the GC heap (Split)"),
        };
        assert!(
            fixed + STATIC_ALLOWANCE < ram,
            "the RAM split does not fit the chip"
        );
    }
}

/// Whether `feature` is `board-<name>`.
const fn is_board_feature(feature: &[u8], name: &[u8]) -> bool {
    const PREFIX: &[u8] = b"board-";
    if feature.len() != PREFIX.len() + name.len() {
        return false;
    }
    let mut i = 0;
    while i < feature.len() {
        let want = if i < PREFIX.len() {
            PREFIX[i]
        } else {
            name[i - PREFIX.len()]
        };
        if feature[i] != want {
            return false;
        }
        i += 1;
    }
    true
}

#[cfg(test)]
impl core::fmt::Debug for BoardDef {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "BoardDef({})", self.name)
    }
}

/// A board by name.
pub fn by_name(name: &str) -> Option<&'static BoardDef> {
    BOARDS.iter().find(|b| b.name == name)
}

/// Why a firmware build's features and target select no board (the
/// firmware's `build.rs` says it in one sentence, ADR 0014 D1).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum SelectError {
    /// No `board-*` feature.
    NoBoard,
    /// Two `board-*` features.
    TwoBoards(&'static BoardDef, &'static BoardDef),
    /// The target is not the board's chip's.
    WrongTarget(&'static BoardDef),
    /// The other chip's feature is on too.
    OtherChip(&'static BoardDef, Chip),
    /// A boot block feature the board does not use.
    WrongBoot(&'static BoardDef, &'static str),
}

/// Every boot block feature the firmware has.
pub const BOOT_FEATURES: [&str; 1] = ["boot2-w25q080"];

/// The board a firmware build makes: exactly one `board-<name>` feature,
/// built for its chip's target, with no other chip's feature and no boot
/// block feature but the board's. `feature` says whether the build has a
/// feature of the firmware crate on.
pub fn select(
    feature: impl Fn(&str) -> bool,
    target: &str,
) -> Result<&'static BoardDef, SelectError> {
    let mut found: Option<&'static BoardDef> = None;
    for b in BOARDS.iter() {
        if feature(b.feature) {
            if let Some(first) = found {
                return Err(SelectError::TwoBoards(first, b));
            }
            found = Some(b);
        }
    }
    let b = found.ok_or(SelectError::NoBoard)?;
    if target != b.chip.target() {
        return Err(SelectError::WrongTarget(b));
    }
    for c in [Chip::Rp2040, Chip::Rp2350] {
        if c != b.chip && feature(c.feature()) {
            return Err(SelectError::OtherChip(b, c));
        }
    }
    for f in BOOT_FEATURES {
        if feature(f) && b.link.boot.feature() != Some(f) {
            return Err(SelectError::WrongBoot(b, f));
        }
    }
    Ok(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pico2_keeps_todays_values() {
        let b = PICO2;
        assert_eq!(b.chip, Chip::Rp2350);
        assert!(b.link.flash == layout::RP2350);
        assert_eq!(b.gc_heap(Profile::Full), Some(320 * 1024));
        assert_eq!(b.ram(Profile::Full).rust_heap, 128 * 1024);
        assert_eq!(b.ram(Profile::Full).stacks, Stacks::Single);
        assert_eq!(b.run.repl.max_depth, 32);
        assert_eq!(b.run.repl.stack_margin, 6 * 1024);
        assert_eq!(b.run.repl.eval_stack, 20 * 1024);
        assert_eq!(b.run.repl.heap_reserve, 48 * 1024);
        assert_eq!(b.run.images.max_ram_image, 32 * 1024);
        assert_eq!(b.run.images.repl_budget, 16 * 1024);
        assert_eq!(b.run.images.install_headroom, 16 * 1024);
        assert_eq!(b.usb.product, "microraku-pico2");
        assert_eq!(b.usb.serial, Serial::ChipId);
        assert_eq!(b.run.bootsel, BOOTSEL);
    }

    #[test]
    fn pico_follows_adr_0014() {
        let b = PICO;
        assert_eq!(b.chip, Chip::Rp2040);
        assert!(b.link.flash == layout::PICO);
        assert_eq!(b.link.boot.feature(), Some("boot2-w25q080"));
        assert_eq!(
            b.ram(Profile::Full).stacks,
            Stacks::Split {
                thread: 32 * 1024,
                handler: 4 * 1024,
                guard: 1024
            }
        );
        assert_eq!(b.gc_heap(Profile::Full), None);
        let Stacks::Split { thread, .. } = b.ram(Profile::Tethered).stacks else {
            panic!("split stacks");
        };
        assert_eq!(thread, 20 * 1024);
        assert_eq!(b.run.repl.max_depth, 20);
        assert_eq!(b.run.repl.stack_margin, 2 * 1024);
        assert_eq!(b.run.repl.eval_stack, 15 * 1024);
        assert_eq!(b.run.repl.heap_reserve, 40 * 1024);
        assert_eq!(b.run.images.max_ram_image, 16 * 1024);
        assert_eq!(b.usb.product, "microraku-pico");
        assert_eq!(b.usb.serial, Serial::FlashUniqueId);
        assert_eq!(b.run.clock_hz, 125_000_000);
    }

    /// The contract with the stated idle figure, written out (the `const`
    /// checks enforce it; this shows the margins).
    #[test]
    fn rust_heap_contract_margins() {
        for b in &BOARDS {
            for p in Profile::ALL {
                let heap = b.ram(p).rust_heap;
                let left = heap - RUST_HEAP_IDLE - b.run.images.max_ram_image;
                assert!(left >= RUST_HEAP_LIMIT, "{} {}: {left}", b.name, p.name());
            }
        }
        // Pico 2: 131,072 - 12,973 - 32,768 = 85,331 B for natives.
        assert_eq!(128 * 1024 - RUST_HEAP_IDLE - 32 * 1024, 85_331);
        // Pico: 65,536 - 12,973 - 16,384 = 36,179 B (3,411 above the 32 KiB
        // limit); REPL 52,563 >= 40,960.
        assert_eq!(64 * 1024 - RUST_HEAP_IDLE - 16 * 1024, 36_179);
        assert_eq!(64 * 1024 - RUST_HEAP_IDLE, 52_563);
    }

    #[test]
    fn the_picos_split_map() {
        let m = PICO.split_map(Profile::Full).unwrap();
        assert_eq!(m.low_guard, 0x1FFF_E000);
        assert_eq!(m.thread_bottom, 0x2000_0000);
        assert_eq!(m.thread_top, 0x2000_8000);
        assert_eq!(m.guard, 0x2004_0C00);
        assert_eq!(m.handler_bottom, 0x2004_1000);
        assert_eq!(m.handler_top, 0x2004_2000);
        let t = PICO.split_map(Profile::Tethered).unwrap();
        assert_eq!(t.thread_top, 0x2000_5000);
        assert_eq!((t.guard, t.handler_bottom), (m.guard, m.handler_bottom));
        assert!(PICO2.split_map(Profile::Full).is_none());
        // Both guards are MPU regions (PMSAv6: a power of two, aligned).
        assert!(crate::mpu::no_access(0, m.low_guard, LOW_GUARD).is_some());
        assert!(crate::mpu::no_access(1, m.guard, m.handler_bottom - m.guard).is_some());
    }

    /// ADR 0014 D3's split tables, with the Pico 2's 22,976 B of statics:
    /// 143,936 B of GC heap in the full profile, 156,224 B tethered.
    #[test]
    fn gc_heap_from_the_statics() {
        assert_eq!(PICO.gc_heap_with_statics(Profile::Full, 22_976), 143_936);
        assert_eq!(
            PICO.gc_heap_with_statics(Profile::Tethered, 22_976),
            156_224
        );
        // Every byte of RAM is accounted for.
        let m = PICO.split_map(Profile::Full).unwrap();
        let (_, ram) = Chip::Rp2040.ram();
        assert_eq!(
            (m.thread_top - m.thread_bottom)
                + 22_976
                + 64 * 1024
                + 143_936
                + (m.handler_bottom - m.guard)
                + (m.handler_top - m.handler_bottom),
            ram
        );
        assert_eq!(
            PICO2.gc_heap_with_statics(Profile::Full, 22_976),
            320 * 1024
        );
    }

    #[test]
    fn named_pins() {
        for b in [&PICO, &PICO2] {
            assert_eq!(b.pin("LED"), Some(25));
            assert_eq!(b.pin("TEST0"), Some(2));
            assert_eq!(b.pin("TEST1"), Some(3));
            assert_eq!(b.pin("GP0"), Some(0));
            assert_eq!(b.pin("GP28"), Some(28));
            assert_eq!(b.pin("GP29"), None);
            assert_eq!(b.pin("GP"), None);
            assert_eq!(b.pin("GP01"), None);
            assert_eq!(b.pin("GP+5"), None);
            assert_eq!(b.pin("GP-1"), None);
            assert_eq!(b.pin("GP100"), None);
            assert_eq!(b.pin("led"), None);
            assert_eq!(b.pin("25"), None);
        }
    }

    /// The Nano RP2040 Connect: the Pico's chip, link-time part and
    /// limits; its own pins, LED, `:bootsel` and USB product.
    #[test]
    fn nano_rp2040_is_a_pico_with_its_own_pins() {
        let b = NANO_RP2040;
        assert_eq!(b.chip, Chip::Rp2040);
        assert!(b.link == PICO.link);
        assert!(b.link.flash == layout::PICO);
        assert_eq!(b.link.boot.feature(), Some("boot2-w25q080"));
        assert_eq!(b.default_profile, Profile::Full);
        assert_eq!(b.run.repl, PICO.run.repl);
        assert_eq!(b.run.images, PICO.run.images);
        assert_eq!(b.run.clock_hz, 125_000_000);
        assert_eq!(b.usb.product, "microraku-nano-rp2040");
        assert_eq!(b.usb.serial, Serial::FlashUniqueId);
        assert_eq!((b.usb.vid, b.usb.pid), (PICO.usb.vid, PICO.usb.pid));
        assert_eq!(b.run.bootsel, NANO_RP2040_BOOTSEL);
        assert!(b.run.bootsel.contains("REC to GND"));
        assert_eq!(b.split_map(Profile::Full), PICO.split_map(Profile::Full));
        // D13's LED; D2 and D3 as the test pins.
        assert_eq!(b.pin("LED"), Some(6));
        assert_eq!(b.pin("TEST0"), Some(25));
        assert_eq!(b.pin("TEST1"), Some(15));
        // Every GPIO is named: A3 is GPIO29.
        assert_eq!(b.pin("GP0"), Some(0));
        assert_eq!(b.pin("GP29"), Some(29));
        assert_eq!(b.pin("GP30"), None);
        assert_eq!(b.pin("D13"), None);
    }

    #[test]
    fn lookup_by_name() {
        assert_eq!(by_name("pico").map(|b| b.chip), Some(Chip::Rp2040));
        assert_eq!(by_name("pico2").map(|b| b.chip), Some(Chip::Rp2350));
        assert_eq!(by_name("nano-rp2040").map(|b| b.chip), Some(Chip::Rp2040));
        assert!(by_name("pico3").is_none());
        for b in &BOARDS {
            assert_eq!(b.feature, ["board-", b.name].concat());
        }
        assert!(!is_board_feature(b"board-pico", b"pico2"));
        assert!(!is_board_feature(b"board-pico3", b"pico2"));
    }

    fn with<'a>(on: &'a [&'a str]) -> impl Fn(&str) -> bool + 'a {
        move |f| on.contains(&f)
    }

    #[test]
    fn selection() {
        const V8: &str = "thumbv8m.main-none-eabihf";
        const V6: &str = "thumbv6m-none-eabi";
        let pico2 = with(&["board-pico2", "rp235xa", "standalone-repl"]);
        assert_eq!(select(pico2, V8).map(|b| b.name), Ok("pico2"));
        let pico = with(&["board-pico", "rp2040", "boot2-w25q080"]);
        assert_eq!(select(pico, V6).map(|b| b.name), Ok("pico"));
        let nano = with(&["board-nano-rp2040", "rp2040", "boot2-w25q080"]);
        assert_eq!(select(nano, V6).map(|b| b.name), Ok("nano-rp2040"));
        assert_eq!(
            select(with(&["board-pico", "board-nano-rp2040"]), V6),
            Err(SelectError::TwoBoards(&BOARDS[0], &BOARDS[2]))
        );
        assert_eq!(
            select(with(&["board-nano-rp2040", "rp235xa"]), V6),
            Err(SelectError::OtherChip(&BOARDS[2], Chip::Rp2350))
        );
        assert_eq!(select(with(&["rp235xa"]), V8), Err(SelectError::NoBoard));
        assert_eq!(
            select(with(&["board-pico", "board-pico2"]), V8),
            Err(SelectError::TwoBoards(&BOARDS[0], &BOARDS[1]))
        );
        assert_eq!(
            select(with(&["board-pico"]), V8),
            Err(SelectError::WrongTarget(&BOARDS[0]))
        );
        assert_eq!(
            select(with(&["board-pico2"]), V6),
            Err(SelectError::WrongTarget(&BOARDS[1]))
        );
        assert_eq!(
            select(with(&["board-pico2", "rp2040"]), V8),
            Err(SelectError::OtherChip(&BOARDS[1], Chip::Rp2040))
        );
        assert_eq!(
            select(with(&["board-pico2", "boot2-w25q080"]), V8),
            Err(SelectError::WrongBoot(&BOARDS[1], "boot2-w25q080"))
        );
    }
}
