//! The ESP board definitions as data (ADR 0014 D6, ADR 0018 D3): one
//! `const` [`BoardDef`] per board, checked at compile time like the rp2
//! boards and `port_common::layout`'s flash plans, read by the firmware's
//! build script (board selection, the partition table), by the firmware
//! (the run-time values) and, through `xtask board`, by the shell tools.
//!
//! A definition has a **link-time** part ([`LinkTime`]: flash plan, the
//! board's flash chip and mode, the RAM split, PSRAM), the console, the
//! pins the board refuses ([`Reserved`]), the BOOT button, and the
//! **run-time** part shared with the other ports
//! ([`port_common::board::RunTime`]).
//!
//! **RAM** (ADR 0018 D7, one shape on every chip, no linker script of our
//! own): the stack stays at the top of main RAM where esp-hal puts it; the
//! Rust heap is a static in the reclaimed region (`#[ram(reclaimed)]`);
//! the GC heap is carved at boot from `_stack_end_cpu0` up to a guard
//! below the stack ([`carve`]). The RISC-V stacks and `max_depth` are
//! fixed by tier 1's stack peaks (step 4: [`REPL_STACK_PEAK_RV32`]); the
//! S3's stack is checked against its firmware's own peak on Espressif's
//! QEMU (step 7: [`REPL_STACK_PEAK_XTENSA`]), its margin is still an
//! ESTIMATE.
//!
//! The M5Stack PaperS3 (`esp32s3-papers3`, step 6) was checked against
//! M5Stack's PaperS3 page (`docs.m5stack.com/en/core/PaperS3`: the e-ink
//! bus, microSD, the touch, RTC and IMU I2C bus, the buzzer, the battery
//! ADC, USB detection and the expansion port's G1/G2) and M5Unified's board
//! code (`m5stack/M5Unified`, `src/M5Unified.inl` and
//! `src/utility/Power_Class.inl`: I2C on 41/42, the power-off line on
//! GPIO44, the charge state on GPIO4, the LED on GPIO0) and M5GFX's panel
//! wiring (`m5stack/M5GFX`,
//! `src/board_detect/m5/generated/esp32s3_board_data.hpp`, namespace
//! `wiring::papers3`: data 6-12, 14, SPH 13, LE 15, CL 16, SPV 17, CKV
//! 18, OE 45, PWR 46), not a schematic.
//!
//! The boards' `TEST0`/`TEST1`, LED and pin numbers were checked against
//! the boards' documents in step 3: the ESP32-C3-DevKit-RUST-1's README
//! (`esp-rs/esp-rust-board`: GPIO3 and GPIO4 on the header, GPIO2 the
//! WS2812, GPIO7 the LED, GPIO8/10 the I2C bus), the ESP32-S3-DevKitC-1
//! user guide v1.1 (GPIO4/5 on J1, the RGB LED on GPIO38, v1.0 on GPIO48;
//! GPIO35-37 taken by Octal PSRAM), and CircuitPython's board files for
//! the ESP32-C6-DevKitC-1-N8 (`IO2`, `IO3`; NeoPixel GPIO8) and the XIAO
//! ESP32S3 (`D0` GPIO1, `D1` GPIO2; LED GPIO21), which are not schematics:
//! those two stay UNVERIFIED until a board is on the bench.

use port_common::board::{ImageLimits, Led, Pins, ReplLimits, RunTime, RUST_HEAP_LIMIT};
use port_common::layout::{self, FlashPlan};

pub use port_common::board::{PinName, RUST_HEAP_IDLE};

use crate::chip::{Arch, Chip, Span};
use crate::mmu;

/// A size profile: what one firmware build of a board contains (as the
/// rp2 port's; ADR 0014 D3). Every ESP board defaults to `Full`.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Profile {
    /// The standalone REPL: the parser and the compiler on the board.
    Full,
    /// Without them (`--no-default-features`).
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

/// The board's console (ADR 0018 D5).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Console {
    /// The chip's USB-Serial-JTAG (`303a:1001`, serial = MAC): `senses_dtr`
    /// on the C6 only; the C3 and S3 see bus activity, not an open port.
    UsbSerialJtag {
        /// Whether the firmware can read the host's DTR.
        senses_dtr: bool,
    },
    /// UART0 on two GPIOs (the QEMU boards).
    Uart0 {
        /// TX GPIO.
        tx: u8,
        /// RX GPIO.
        rx: u8,
    },
}

impl Console {
    /// The console's name for the tools (`usj`, `uart0`).
    pub const fn name(self) -> &'static str {
        match self {
            Console::UsbSerialJtag { .. } => "usj",
            Console::Uart0 { .. } => "uart0",
        }
    }
}

/// Why a board refuses a GPIO (ADR 0018 D11).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Why {
    /// The USB-Serial-JTAG's D-/D+: reconfiguring one drops the console.
    Usb,
    /// The module's SPI flash.
    Flash,
    /// The module's Octal PSRAM.
    Psram,
    /// The UART0 console of a QEMU board.
    Console,
    /// The board's own circuits (a display bus, a touch or I2C bus, an SD
    /// card, power control, a crystal): driving one could hang or power off
    /// the board, or stop a clock.
    Board,
}

/// A run of GPIOs a board refuses.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct Reserved {
    /// First GPIO.
    pub first: u8,
    /// Last GPIO (inclusive).
    pub last: u8,
    /// Why.
    pub why: Why,
}

const fn res(first: u8, last: u8, why: Why) -> Reserved {
    Reserved { first, last, why }
}

/// The flash interface mode the 2nd-stage bootloader uses (ADR 0018 D6).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum FlashMode {
    /// Dual I/O: espflash's default bootloader, safe on every board.
    Dio,
}

impl FlashMode {
    /// espflash's `--flash-mode` value.
    pub const fn name(self) -> &'static str {
        match self {
            FlashMode::Dio => "dio",
        }
    }
}

/// PSRAM on an S3 module (ADR 0018 D7).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum PsramKind {
    /// Octal, the `N*R8` modules and the S3R8 package (GPIO 33-37 taken).
    Octal,
}

/// A board's PSRAM and what a `gc-psram` build of it is.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct Psram {
    /// The interface, fixed (esp-hal's `Auto` is never used).
    pub kind: PsramKind,
    /// Size, bytes.
    pub bytes: u32,
    /// Clock, MHz: 40 (esp-hal does not tune Octal PSRAM at 80 MHz).
    pub mhz: u32,
    /// The run-time values of the `gc-psram` build, whose GC heap is all
    /// of PSRAM and whose Rust heap is the carved region: the Pico 2's
    /// image limits, a 48 KiB REPL reserve.
    pub run: RunTime,
}

/// The RAM split of a board (ADR 0018 D7): the same in both profiles.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct RamSplit {
    /// The stack asked for, bytes; the guard's rounding adds up to
    /// `guard_align - 1` more ([`carve`]).
    pub stack: u32,
    /// The guard below the stack, bytes: larger than the largest frame
    /// ([`LARGEST_FRAME`]), and a NAPOT range on RISC-V.
    pub guard: u32,
    /// The Rust heap in the reclaimed region, bytes.
    pub rust_heap: u32,
}

/// The link-time part of a board definition.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct LinkTime {
    /// The flash partition plan.
    pub flash: FlashPlan,
    /// The board's flash chip, bytes (espflash `--flash-size`; the plan
    /// uses 4 MiB of it).
    pub flash_bytes: u32,
    /// The flash mode.
    pub flash_mode: FlashMode,
    /// The RAM split.
    pub ram: RamSplit,
    /// PSRAM, if the module has it.
    pub psram: Option<Psram>,
}

/// A board.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct BoardDef {
    /// The board's name: its firmware is `microraku-<name>[-tethered].elf`,
    /// and the banner and `HELLO` say it.
    pub name: &'static str,
    /// The firmware's Cargo feature that selects the board:
    /// `board-<name>` (checked).
    pub feature: &'static str,
    /// The chip.
    pub chip: Chip,
    /// The profile a plain build of the board makes.
    pub default_profile: Profile,
    /// Link-time part.
    pub link: LinkTime,
    /// The console.
    pub console: Console,
    /// GPIOs refused to programs, besides the chip's
    /// [`Chip::refused_output`].
    pub reserved: &'static [Reserved],
    /// The BOOT button (the safe-boot gesture), if the board has one.
    pub boot_button: Option<u8>,
    /// Whether the firmware arms the hardware stack backstop (ADR 0018
    /// D9): on RISC-V debug trigger 2 over the guard and the ASSIST_DEBUG
    /// SP monitor; on the S3 the ASSIST_DEBUG region-write monitor over the
    /// guard (its DBREAK0 on the guard's top word is the CPU's and is armed
    /// on every S3 board). On the boards, yes; on the QEMU boards no:
    /// Espressif QEMU's RISC-V harts have two triggers, and neither machine
    /// has ASSIST_DEBUG, so a firmware that armed them would refuse to
    /// start there (or write registers nothing models). The software floor
    /// runs on every board.
    pub debug_backstop: bool,
    /// Whether the board is Espressif's QEMU (ADR 0018 D12, step 7): no
    /// pads (`GPIO_IN` reads 0 whatever a pin drives or its pull, and no
    /// pin interrupt fires), no real time and no USB. `tools/run-hw` reads
    /// it (`xtask board`'s `emulated`): such a board does not meet a
    /// program's `# requires: pads`, and the board-only programs
    /// `t/hw/*.raku`, which measure real pads and real time, are skipped.
    pub emulated: bool,
    /// Run-time part (the internal-RAM build).
    pub run: RunTime,
}

/// What an ESP board's `:bootsel` prints (ADR 0018 D5): the firmware does
/// not reboot into the ROM downloader (`FORCE_DOWNLOAD_BOOT` sticks).
pub const BOOTSEL: &str =
    "this board enters download mode through espflash's reset (or hold BOOT and press RESET); nothing to do";

/// What a QEMU board's `:bootsel` prints (`board_runtime::BoardInfo::NO_BOOTLOADER`).
pub const NO_BOOTLOADER: &str = "this board has no USB bootloader";

/// The largest stack frame (`Runtime::new`, M33, ADR 0018 D7): the guard
/// must be larger, so an overflowing frame cannot step over it.
pub const LARGEST_FRAME: u32 = 4_960;

/// The guard below the stack on every board.
pub const GUARD: u32 = 8 * 1024;

/// Static RAM the checks leave room for: ADR 0018 D7's ESTIMATE (31,240
/// B: the Pico 2's statics, the RAM loop +23%, console rings, esp-hal's
/// baseline) rounded up with room to spare. Step 5's firmware measured
/// 34,864 B on the C6 and 34,168 B on the C3-RUST (`_stack_end_cpu0` less
/// the RAM base; budgets.toml `[ram]` `<board>_static_bytes` ratchets
/// them); tier 1's tether board carves with this allowance, so a program
/// that fits there fits the firmware.
pub const STATIC_ALLOWANCE: u32 = 40 * 1024;

/// The S3's static allowance: its IRAM and DRAM are one SRAM, so the RAM
/// code and the vectors (`.rwdata_dummy`) count as statics too. Step 6's
/// firmware measured 50,804-57,300 B (`[ram]` `esp32s3_*_static_bytes`,
/// the `gc-psram` build the most); 64 KiB leaves room.
pub const STATIC_ALLOWANCE_XTENSA: u32 = 64 * 1024;

/// The static allowance of an architecture ([`STATIC_ALLOWANCE`] on RISC-V,
/// [`STATIC_ALLOWANCE_XTENSA`] on the S3).
pub const fn static_allowance(arch: Arch) -> u32 {
    match arch {
        Arch::RiscV => STATIC_ALLOWANCE,
        Arch::Xtensa => STATIC_ALLOWANCE_XTENSA,
    }
}

/// The smallest GC heap a board may carve with [`STATIC_ALLOWANCE`] of
/// statics: the 62,000 B a booted VM uses plus 64 KiB.
const MIN_GC_HEAP: u32 = 62_000 + 64 * 1024;

/// The standalone REPL's limits on RISC-V (ADR 0018 D7: the Pico 2's
/// `max_depth` and margin, a 40 KiB reserve).
const REPL_RV32: ReplLimits = ReplLimits {
    max_depth: 32,
    stack_margin: 6 * 1024,
    eval_stack: 20 * 1024,
    heap_reserve: 40 * 1024,
};

/// On the S3: an 8 KiB margin for window spills (ESTIMATE).
const REPL_S3: ReplLimits = ReplLimits {
    max_depth: 32,
    stack_margin: 8 * 1024,
    eval_stack: 20 * 1024,
    heap_reserve: 40 * 1024,
};

/// The Pico 1's image limits (ADR 0018 D7: the Rust heap is the reclaimed
/// region's 64-72 KiB).
const IMAGES_SMALL: ImageLimits = ImageLimits {
    max_ram_image: 16 * 1024,
    repl_budget: 16 * 1024,
    install_headroom: 16 * 1024,
    rust_heap_limit: RUST_HEAP_LIMIT,
};

/// The Pico 2's (an S3 `gc-psram` build).
const IMAGES_LARGE: ImageLimits = ImageLimits {
    max_ram_image: 32 * 1024,
    repl_budget: 16 * 1024,
    install_headroom: 16 * 1024,
    rust_heap_limit: RUST_HEAP_LIMIT,
};

/// The deepest compile at `max_depth` 32 on RISC-V, bytes: the RISC-V
/// tier-1 lanes' `repl-stack-peak-rv32` and `-rv32imc` (ports/qemu-esp,
/// the nesting transcript on the tether board, measured 2026-12-04 in ADR
/// 0018 step 4; the same on both). The M33 lane's is 35,333: RV32 code
/// needs about as much stack as Thumb-2 here, not the ×1.25 D7 assumed.
pub const REPL_STACK_PEAK_RV32: u32 = 34_525;
// The boards' check uses the M33's shape at their `max_depth`; it must
// cover the measured peak (budgets.toml [qemu] repl-stack-peak-rv32
// ratchets the peak itself).
const _: () = assert!(REPL_STACK_PEAK_RV32 <= 7_400 + 920 * 32);

/// The deepest compile at `max_depth` 32 on the S3, bytes: the
/// `esp32s3-qemu` firmware's own (`:info` repl-stack-peak after the
/// t/repl transcripts, its nesting and limits files included, on
/// Espressif's QEMU `esp32s3`: tier 1's firmware lane, ADR 0018 step 7,
/// 2026-12-04), so the board's code (esp-hal, esp-rtos, Embassy, the UART0
/// console) is in it; the `esp32c3-qemu` firmware's is 34,061. ×1.04 of
/// the M33's shape at 32, inside D7's ×1.3 ESTIMATE, which the check
/// below keeps (the Xtensa lane on the `sim` machine, which would measure
/// the VM-core suite's peaks and the margin, does not exist: step 7).
pub const REPL_STACK_PEAK_XTENSA: u32 = 38_341;
const _: () = assert!(REPL_STACK_PEAK_XTENSA <= (7_400 + 920 * 32) * 130 / 100);

/// What a board's own code adds to the QEMU board's stack peak: the Pico
/// 2's compile peak on hardware (`[hw.pico2] repl_stack_peak_bytes`,
/// 42,544 B: USB, the Embassy executor, the board's HAL) less its QEMU
/// lane's (35,333 B). The ESP boards' own figure is tier 2's (step 10).
pub const BOARD_STACK_EXTRA: u32 = 7_211;

/// The RISC-V boards' RAM: a 56 KiB stack, the 8 KiB guard, a 64 KiB Rust
/// heap. The stack was D7's ESTIMATE (the M33's compile peak ×1.25); tier
/// 1 measured the peak at [`REPL_STACK_PEAK_RV32`], which with
/// [`BOARD_STACK_EXTRA`] and the 6 KiB margin needs 47,880 B: 56 KiB stays
/// (9 KB to spare until a board measures its own frames), `max_depth` 32.
const RAM_RV32: RamSplit = RamSplit {
    stack: 56 * 1024,
    guard: GUARD,
    rust_heap: 64 * 1024,
};

/// The S3's: a 64 KiB stack (D7's ESTIMATE, ×1.3 plus window spills; the
/// firmware's measured compile peak, [`REPL_STACK_PEAK_XTENSA`], and the 8
/// KiB margin leave 19,003 B of it unused: tier 2 decides whether it
/// shrinks, once a board's USB console and the margin are measured), a 72
/// KiB Rust heap (73,728 of the reclaimed 73,744 B).
const RAM_S3: RamSplit = RamSplit {
    stack: 64 * 1024,
    guard: GUARD,
    rust_heap: 72 * 1024,
};

const fn pins(last: u8, test: [u8; 2]) -> Pins {
    Pins {
        prefix: "GPIO",
        last,
        test,
    }
}

const fn run(repl: ReplLimits, led: Option<Led>, pins: Pins, clock_hz: u32) -> RunTime {
    RunTime {
        repl,
        images: IMAGES_SMALL,
        led,
        pins,
        clock_hz,
        bootsel: BOOTSEL,
    }
}

/// The S3 modules' reserved pins: the USB pins, the SPI flash (26-32) and
/// the Octal PSRAM (33-37).
const S3_OCTAL: &[Reserved] = &[
    res(19, 20, Why::Usb),
    res(26, 32, Why::Flash),
    res(33, 37, Why::Psram),
];

/// An S3 board with 8 MB of Octal PSRAM at 40 MHz.
const fn octal_8mb(test: [u8; 2], led: Option<Led>, bootsel: &'static str) -> Psram {
    Psram {
        kind: PsramKind::Octal,
        bytes: 8 * 1024 * 1024,
        mhz: 40,
        run: RunTime {
            repl: ReplLimits {
                heap_reserve: 48 * 1024,
                ..REPL_S3
            },
            images: IMAGES_LARGE,
            led,
            pins: pins(48, test),
            clock_hz: 240_000_000,
            bootsel,
        },
    }
}

/// Espressif ESP32-C6-DevKitC-1-N8 (v1.2): an 8 MB flash module, the
/// WS2812 on GPIO8, the USJ on GPIO12/13 (and a USB-UART bridge port).
pub const ESP32C6_DEVKITC: BoardDef = BoardDef {
    name: "esp32c6-devkitc",
    feature: "board-esp32c6-devkitc",
    chip: Chip::Esp32c6,
    default_profile: Profile::Full,
    link: LinkTime {
        flash: layout::ESP_4MB,
        flash_bytes: 8 * 1024 * 1024,
        flash_mode: FlashMode::Dio,
        ram: RAM_RV32,
        psram: None,
    },
    console: Console::UsbSerialJtag { senses_dtr: true },
    reserved: &[
        res(12, 13, Why::Usb),
        res(24, 26, Why::Flash),
        res(28, 30, Why::Flash),
    ],
    boot_button: Some(9),
    debug_backstop: true,
    emulated: false,
    run: run(
        REPL_RV32,
        Some(Led::Ws2812 { gpio: 8 }),
        pins(30, [2, 3]),
        160_000_000,
    ),
};
const _: () = ESP32C6_DEVKITC.validate();

/// Arduino Nesso N1 (TPX00227, made with M5Stack; the user's board, the
/// C6's tier-2 board): M5Stack's LoRa C6 module (`M5Stack_Lora_C6`, U8 in
/// Arduino's schematic), which holds the ESP32-C6, an external 16 MB
/// GD25Q128/W25Q128 on the chip's dedicated SPI-flash pins (GPIO 24-26,
/// 28-30), the SX1262 and one of the two PI4IOE5V6408 I/O expanders
/// (0x43). The chip is the QFN40 ESP32-C6: the only C6 without flash in the
/// package, and the board uses GPIO10 and GPIO11, which the QFN32 parts
/// (C6FH4/FH8) lack. No PSRAM (the C6 has none). The one USB-C goes to the
/// chip's USB pins (12, 13, through 22 Ω): the USB-Serial-JTAG console,
/// `303a:1001` (arduino-esp32's variant has that VID/PID too), DTR sensed
/// as on every C6.
///
/// The ESP32-C6 GPIOs (Arduino's names): SPI shared by the ST7789P3 LCD and
/// the SX1262, SCK 20 and MOSI 21 (MISO 22 to the SX1262 only); LCD_CS 17,
/// LCD_RS 16 (U0RXD/U0TXD); LoRa NSS 23, BUSY 19, IRQ (DIO1) 15; the
/// internal I2C bus SDA 10, SCL 8 (with pull-ups, also on the Qwiic port:
/// the BMI270, the FT6336U touch, the BQ27220 fuel gauge, the AW32001
/// charger, both expanders); SYS_IRQ 3 (the touch's, the IMU's and the
/// expanders' interrupt line); the buzzer on 11 (`BEEP_PIN`) and the IR LED
/// on 9 (`IR_TX_PIN`), each through 1 µF in series to a MOSFET's gate with
/// 22 kΩ to GND, so only a changing level sounds or lights them (a steady
/// one lights the IR LED only briefly: no `LED` candidate) and neither
/// loads the strap; GPIO9 is the BOOT strap, which the power-button
/// controller, a PMS150G, pulls low for download mode; the Grove port's
/// GROVE_IO_0/1 on 5 and 4 (no pull resistors, only TVS diodes; both
/// straps, MTDI and MTMS); the HAT port's D1, D2, D3 on 7, 2, 6 (TVS diodes
/// only); GPIO18 tied to GND on the board. Behind the I/O expanders, not
/// GPIOs: KEY1/KEY2 (E0.P0/P1), the SX1262's reset, antenna switch and LNA
/// (E0.P7/P6/P5), and power off (E1.P0), LCD reset (E1.P1), Grove power
/// (E1.P2), VIN detect (E1.P5), LCD backlight (E1.P6) and the green user
/// LED (E1.P7). So the board has **no `LED`**: its only programmable LED
/// is an expander pin.
///
/// Refused ([`Why::Board`]): the I2C bus (8, 10: garbage on it reaches the
/// charger), SYS_IRQ (3, driven by the touch, IMU and expanders), the
/// SX1262's IRQ and BUSY outputs (15, 19), the LCD's CS and RS (16, 17),
/// GPIO18 (to GND: driving it high is a short) and the shared SPI bus with
/// the LoRa NSS (20-23). Left to programs: the Grove pins (4, 5), the HAT
/// pins (2, 6, 7), the IR LED (9), the buzzer (11), and GPIO0 and GPIO1
/// (the 32 kHz crystal pins XTAL_32K_P/N, which leave no pad of the
/// module; their use inside it is UNVERIFIED). Refused besides: GPIO14,
/// which the QFN40 package does not bond out (a `Pin.new(14)` would take
/// a pad that does nothing), and GPIO27, the QFN40's VDD_SPI pad, the
/// external flash's supply (with the flash pins: driving it as a pin cuts
/// the flash's power or does nothing). `TEST0`/`TEST1` are the HAT port's D2
/// and D3 (GPIO2, GPIO6): no strap, no pull resistor, nothing else on them
/// (the Grove pins are straps, and the Qwiic pins the pulled-up I2C bus);
/// for `t/hw` leave them **unconnected** (nothing in the HAT port: the pin
/// tests use the pins' own pulls as a wire-free edge source). The BOOT
/// strap has no button the firmware can read: the power button goes to the
/// PMS150G, whose long press pulls GPIO9 low and restarts the module
/// (its `Module_PWR_EN`), so the chip starts in download mode; a single
/// press resets, a double press powers off. So no safe-boot gesture
/// ([`BoardDef::boot_button`] `None`, as on the PaperS3), and download
/// mode comes through espflash's reset over the USB-Serial-JTAG or that
/// long press.
///
/// Sources: Arduino's Nesso N1 user manual (TPX00227, modified
/// 19/11/2026: the 16 MB external flash, the LoRa pins, the Grove, Qwiic
/// and HAT tables, the power button, the buzzer and IR transistors), its
/// full pinout (21 Nov 2025: every GPIO and expander pin above), its
/// schematic (`TPX00227-schematics.pdf`, 3/27/2025: the module's pads,
/// GPIO18 to GND, the PMS150G's PA5 on G9_BOOT/IR, the buzzer's and IR
/// LED's coupling capacitors, the TVS-only Grove and HAT lines, the 22 Ω
/// USB resistors) and block diagram ("SPI_Flash (dedicated) for Flash
/// only"), M5Stack's Arduino Nesso N1 page
/// (`docs.m5stack.com/en/core/Arduino_Nesso_N1`: the pin tables, the green
/// LED on the expander's P7, download mode by holding the power button),
/// arduino-esp32's `variants/arduino_nesso_n1/pins_arduino.h` (the GPIO
/// names, `LED_BUILTIN` an expander pin) and `boards.txt`
/// (`arduino_nesso_n1`: `flash_size=16MB`, `flash_mode=qio`; dio here, as
/// on every board) and Espressif's ESP32-C6 datasheet v1.6 (Table 1-1 the
/// variants, Table 2-5 the QFN32's GPIOs, Table 2-16 the flash pins,
/// Table 3-1 the straps 4, 5, 8, 9, 15). Not on silicon yet. UNVERIFIED:
/// the chip's package and revision and the flash chip (by espflash on the
/// board), what the module does with GPIO 0 and 1, that the
/// PMS150G only ever pulls GPIO9 low (an open-drain PA5, so a program that
/// drives the IR LED cannot fight it), the user manual's "GPIO-controlled"
/// green LED (the pinout, M5Stack and the variant put it on E1.P7), that
/// the HAT pins carry no pull inside the module, and the PMS150G's
/// sequence (its program is M5Stack's).
pub const ESP32C6_NESSO: BoardDef = BoardDef {
    name: "esp32c6-nesso",
    feature: "board-esp32c6-nesso",
    link: LinkTime {
        flash_bytes: 16 * 1024 * 1024,
        ..ESP32C6_DEVKITC.link
    },
    reserved: &[
        res(3, 3, Why::Board),
        res(8, 8, Why::Board),
        res(10, 10, Why::Board),
        res(12, 13, Why::Usb),
        res(14, 14, Why::Board),
        res(15, 23, Why::Board),
        res(24, 30, Why::Flash),
    ],
    boot_button: None,
    run: RunTime {
        bootsel: NESSO_BOOTSEL,
        ..run(REPL_RV32, None, pins(30, [2, 6]), 160_000_000)
    },
    ..ESP32C6_DEVKITC
};

/// The Nesso N1's `:bootsel`: no BOOT or RESET button; download mode is a
/// long press of the power button (its power controller pulls GPIO9 low).
pub const NESSO_BOOTSEL: &str =
    "this board enters download mode through espflash's reset (or hold the power button until it restarts into download mode); nothing to do";
const _: () = ESP32C6_NESSO.validate();

/// Espressif ESP32-S3-DevKitC-1-N16R8 v1.1: 16 MB Quad flash, 8 MB Octal
/// PSRAM, the WS2812 on GPIO38. Built with the esp toolchain (ADR 0018
/// step 6) on the 8 MiB flash plan (`layout::ESP_S3_8MB`).
pub const ESP32S3_DEVKITC: BoardDef = BoardDef {
    name: "esp32s3-devkitc",
    feature: "board-esp32s3-devkitc",
    chip: Chip::Esp32s3,
    default_profile: Profile::Full,
    link: LinkTime {
        flash: layout::ESP_S3_8MB,
        flash_bytes: 16 * 1024 * 1024,
        flash_mode: FlashMode::Dio,
        ram: RAM_S3,
        psram: Some(octal_8mb([4, 5], Some(Led::Ws2812 { gpio: 38 }), BOOTSEL)),
    },
    console: Console::UsbSerialJtag { senses_dtr: false },
    reserved: S3_OCTAL,
    boot_button: Some(0),
    debug_backstop: true,
    emulated: false,
    run: run(
        REPL_S3,
        Some(Led::Ws2812 { gpio: 38 }),
        pins(48, [4, 5]),
        240_000_000,
    ),
};
const _: () = ESP32S3_DEVKITC.validate();

/// The same board's first version (v1.0): the WS2812 on GPIO48 (ADR 0018
/// open question 6: the firmware cannot tell the revisions apart).
pub const ESP32S3_DEVKITC_V10: BoardDef = BoardDef {
    name: "esp32s3-devkitc-v10",
    feature: "board-esp32s3-devkitc-v10",
    link: LinkTime {
        psram: Some(octal_8mb([4, 5], Some(Led::Ws2812 { gpio: 48 }), BOOTSEL)),
        ..ESP32S3_DEVKITC.link
    },
    run: RunTime {
        led: Some(Led::Ws2812 { gpio: 48 }),
        ..ESP32S3_DEVKITC.run
    },
    ..ESP32S3_DEVKITC
};
const _: () = ESP32S3_DEVKITC_V10.validate();

/// Seeed XIAO ESP32S3: the S3R8 package (8 MB flash, 8 MB Octal PSRAM),
/// one USB-C port on the native PHY (UNVERIFIED), a plain LED on GPIO21
/// that lights when the pin is low. Its silkscreen names (`D0`-`D10`) need
/// aliases in `port_common::board::Pins` (not yet: step 6 left them);
/// `GPIO<n>` works.
pub const ESP32S3_XIAO: BoardDef = BoardDef {
    name: "esp32s3-xiao",
    feature: "board-esp32s3-xiao",
    chip: Chip::Esp32s3,
    default_profile: Profile::Full,
    link: LinkTime {
        flash: layout::ESP_S3_8MB,
        flash_bytes: 8 * 1024 * 1024,
        flash_mode: FlashMode::Dio,
        ram: RAM_S3,
        psram: Some(octal_8mb(
            [1, 2],
            Some(Led::Gpio {
                gpio: 21,
                active_low: true,
            }),
            BOOTSEL,
        )),
    },
    console: Console::UsbSerialJtag { senses_dtr: false },
    reserved: S3_OCTAL,
    boot_button: Some(0),
    debug_backstop: true,
    emulated: false,
    run: run(
        REPL_S3,
        Some(Led::Gpio {
            gpio: 21,
            active_low: true,
        }),
        pins(48, [1, 2]),
        240_000_000,
    ),
};
const _: () = ESP32S3_XIAO.validate();

/// M5Stack PaperS3 (the user's board, ADR 0018 "First silicon"): the
/// ESP32-S3R8 package (8 MB Octal PSRAM inside, GPIO 33-37 taken), 16 MB
/// flash, a 4.7" e-ink panel on a parallel bus, its USB-C on the chip's own
/// USB-Serial-JTAG (`303a:1001`, no USB-UART chip; measured on the user's
/// board, chip revision v0.2). Most GPIOs belong to the board and are
/// refused ([`Why::Board`]): the panel's data bus and strobes (6-15, 17,
/// 18), its pixel clock CL (16), output enable OE (45) and power PWR (46;
/// M5GFX's `wiring::papers3`), microSD (38-40, 47), the I2C bus of the touch,
/// RTC and IMU (41, 42) and the touch interrupt (48), the battery ADC (3),
/// the charge state (4), USB detection (5) and the power-off line (44,
/// UART0's RX pad: a low pulse train powers the board off). The
/// expansion port's G1 and G2 are `TEST0`/`TEST1`, and for `t/hw` they
/// must be left unconnected (nothing plugged into the port: the pin tests
/// use the pins' own pulls as a wire-free edge source). `LED` is the LED
/// on GPIO0, lit when high (M5Unified's `Light_PWM`, not inverted); GPIO0
/// is the BOOT strap, so the board has no BOOT button the firmware reads
/// (download mode comes through the USB-Serial-JTAG). Left to programs
/// besides: 21 (the buzzer) and 43 (UART0's TX pad). UNVERIFIED: GPIO43's
/// wiring, the LED's polarity on the board (from M5Unified, not a
/// schematic), whether a BOOT button exists on the board, and that driving
/// GPIO0 never disturbs a reset.
pub const ESP32S3_PAPERS3: BoardDef = BoardDef {
    name: "esp32s3-papers3",
    feature: "board-esp32s3-papers3",
    chip: Chip::Esp32s3,
    default_profile: Profile::Full,
    link: LinkTime {
        flash: layout::ESP_S3_8MB,
        flash_bytes: 16 * 1024 * 1024,
        flash_mode: FlashMode::Dio,
        ram: RAM_S3,
        psram: Some(octal_8mb([1, 2], Some(PAPERS3_LED), BOOTSEL)),
    },
    console: Console::UsbSerialJtag { senses_dtr: false },
    reserved: &[
        res(3, 18, Why::Board),
        res(19, 20, Why::Usb),
        res(26, 32, Why::Flash),
        res(33, 37, Why::Psram),
        res(38, 42, Why::Board),
        res(44, 48, Why::Board),
    ],
    boot_button: None,
    debug_backstop: true,
    emulated: false,
    run: run(REPL_S3, Some(PAPERS3_LED), pins(48, [1, 2]), 240_000_000),
};
const _: () = ESP32S3_PAPERS3.validate();

/// The PaperS3's LED: GPIO0, lit when high.
const PAPERS3_LED: Led = Led::Gpio {
    gpio: 0,
    active_low: false,
};

/// Arduino Nano ESP32 (ABX00083; the user's board, the S3's tier-2 board
/// after the PaperS3): u-blox's NORA-W106-10B module, which is the
/// ESP32-S3R8 (8 MB of Octal PSRAM in the package, GPIO 33-37 taken; no
/// flash in the module) with an external 16 MB GD25B128EWIGR on the board
/// on SPI0 in Quad mode (GPIO 27-32 through 0 Ω resistors; the PSRAM's CS
/// is GPIO26). Its one USB-C goes straight to the chip's USB pins (19, 20):
/// no USB-UART chip, so the firmware's USB-Serial-JTAG console is the
/// port, as on the PaperS3. Arduino's own firmware runs USB-OTG instead
/// (TinyUSB, `2341:0070`), so the first espflash needs the ROM's download
/// mode: B1 (GPIO0) to GND while pressing RST (docs/board.md).
///
/// The header (Arduino's D/A numbers are not GPIO numbers): D0 GPIO44
/// (RX), D1 GPIO43 (TX, a 499 Ω series resistor), D2-D7 GPIO5-10, D8 17,
/// D9 18, D10 21, D11 38, D12 47, D13 48; A0-A3 GPIO1-4, A4-A7 GPIO11-14;
/// B0 GPIO46 and B1 GPIO0 (the strapping pins, on the analog header).
/// Also wired: the RGB LED (common anode, each cathode through 499 Ω, so
/// lit when low; red 46, green 0, blue 45, which are B0, B1 and the S3's
/// output-refused strap: left to programs by number), the yellow LED on
/// D13/GPIO48 (driven through a 2N7002 with a 976 kΩ gate pull-down: lit
/// when high), the 32.768 kHz crystal on GPIO15/16 (refused: on no header
/// or pad, and an RTC that took the crystal would stop if they were
/// driven), and the JTAG test pads on the back, GPIO39-42 (left to
/// programs). `LED` is D13's yellow LED, GPIO48, lit when high.
/// `TEST0`/`TEST1` are D2 and D3 (GPIO5, GPIO6): neighbours on the digital
/// header, ADC1 pins, no strap, nothing else on them; for `t/hw` leave
/// them **unconnected** (the pin tests use the pins' own pulls as a
/// wire-free edge source). There is no BOOT button (only RST), but the
/// BOOT strap is the B1 pin (GPIO0, with the green LED's cathode through
/// 499 Ω and a 976 kΩ pull-up on it), so the safe-boot gesture (D10) is
/// "connect B1 to GND within the second after releasing RST" (connected
/// before RST is released, the ROM's download mode starts instead). While
/// MicroRaku runs, the RGB LED glows faintly purple (GPIO45/46 out of
/// reset with their weak pull-downs), as in the ROM's download mode: tell
/// them apart by the USB device and the banner.
///
/// Sources: Arduino's Nano ESP32 datasheet (ABX00083, rev. 9: the module,
/// the 16 MB QSPI flash, "8 MB of embedded PSRAM. (Octal SPI)", the
/// headers), its schematic (V0.3, 2023-07-11: every net above, "GPIO0 and
/// GPIO46 are boot pinstraps of the ESP32-S3R8"), its full pinout (the
/// header map, B0/B1, the 499 Ω on D1, the swapped RGB LED of the first
/// batch), Arduino's help-center articles on B0/B1 and on resetting the
/// bootloader, arduino-esp32's `variants/arduino_nano_nora/pins_arduino.h`
/// and `boards.txt` (`nano_nora`: `flash_mode=dio`, boot `qio`,
/// `psram_type=opi`, USB VID 2341) and u-blox's NORA-W10 data sheet
/// (UBX-21036702 R05: "Open CPU version integrating ESP32-S3R8", CS0 for
/// external flash, CS1 the internal PSRAM; -40 to +65 °C without the PSRAM
/// ECC esp-hal does not enable). Measured on the user's board on
/// 2026-12-04 (ADR 0018, "Step 10, the S3's gating board"): an ESP32-S3
/// revision v0.2, this firmware's console as `303a:1001`, 152,208 B of GC
/// heap free after boot (the PaperS3's carve). UNVERIFIED: which RGB LED
/// the board has (the first batch swapped green and blue, 0 and 45) and
/// the B1 safe-boot gesture.
pub const ESP32S3_NANO: BoardDef = BoardDef {
    name: "esp32s3-nano",
    feature: "board-esp32s3-nano",
    chip: Chip::Esp32s3,
    default_profile: Profile::Full,
    link: LinkTime {
        flash: layout::ESP_S3_8MB,
        flash_bytes: 16 * 1024 * 1024,
        flash_mode: FlashMode::Dio,
        ram: RAM_S3,
        psram: Some(octal_8mb([5, 6], Some(NANO_LED), NANO_BOOTSEL)),
    },
    console: Console::UsbSerialJtag { senses_dtr: false },
    reserved: &[
        res(15, 16, Why::Board),
        res(19, 20, Why::Usb),
        res(26, 32, Why::Flash),
        res(33, 37, Why::Psram),
    ],
    boot_button: Some(0),
    debug_backstop: true,
    emulated: false,
    run: RunTime {
        bootsel: NANO_BOOTSEL,
        ..run(REPL_S3, Some(NANO_LED), pins(48, [5, 6]), 240_000_000)
    },
};
const _: () = ESP32S3_NANO.validate();

/// The Nano ESP32's `:bootsel`: it has no BOOT button, only the B1 pin.
pub const NANO_BOOTSEL: &str =
    "this board enters download mode through espflash's reset (or connect B1 to GND and press RST); nothing to do";

/// The Nano ESP32's `LED`: D13's yellow LED on GPIO48, lit when high.
const NANO_LED: Led = Led::Gpio {
    gpio: 48,
    active_low: false,
};

/// Espressif QEMU's `esp32s3` machine (ADR 0018 D12): the S3 split, a
/// UART0 console on GPIO43 (TX) and GPIO44 (RX), `LED` on GPIO21 (a plain
/// output: the machine models no pad, so `examples/blink.raku` runs
/// and installs there, step 7) and no button, the
/// DevKitC's module pins reserved, an 8 MB `-drive if=mtd` image (the S3
/// boards' 8 MiB plan); its `gc-psram` build is for `-m 8M`
/// (whether Espressif's QEMU models Octal PSRAM there is the S3 firmware
/// lane's question, step 7).
pub const ESP32S3_QEMU: BoardDef = BoardDef {
    name: "esp32s3-qemu",
    feature: "board-esp32s3-qemu",
    chip: Chip::Esp32s3,
    default_profile: Profile::Full,
    link: LinkTime {
        flash: layout::ESP_S3_8MB,
        flash_bytes: 8 * 1024 * 1024,
        flash_mode: FlashMode::Dio,
        ram: RAM_S3,
        psram: Some(octal_8mb([4, 5], Some(QEMU_S3_LED), NO_BOOTLOADER)),
    },
    console: Console::Uart0 { tx: 43, rx: 44 },
    reserved: &[
        res(19, 20, Why::Usb),
        res(26, 32, Why::Flash),
        res(33, 37, Why::Psram),
        res(43, 44, Why::Console),
    ],
    boot_button: None,
    debug_backstop: false,
    emulated: true,
    run: RunTime {
        bootsel: NO_BOOTLOADER,
        ..run(REPL_S3, Some(QEMU_S3_LED), pins(48, [4, 5]), 240_000_000)
    },
};
const _: () = ESP32S3_QEMU.validate();

/// `esp32s3-qemu`'s `LED`: GPIO21, lit when high (no LED is there; the
/// pin exists on every S3 module and straps nothing).
const QEMU_S3_LED: Led = Led::Gpio {
    gpio: 21,
    active_low: false,
};

/// Espressif ESP32-C3-DevKit-RUST-1 (or RUST-2): 4 MB flash, a plain LED
/// on GPIO7 (its WS2812 is GPIO2, not driven as `LED`), USJ on GPIO18/19.
pub const ESP32C3_RUST: BoardDef = BoardDef {
    name: "esp32c3-rust",
    feature: "board-esp32c3-rust",
    chip: Chip::Esp32c3,
    default_profile: Profile::Full,
    link: LinkTime {
        flash: layout::ESP_4MB,
        flash_bytes: 4 * 1024 * 1024,
        flash_mode: FlashMode::Dio,
        ram: RAM_RV32,
        psram: None,
    },
    console: Console::UsbSerialJtag { senses_dtr: false },
    reserved: &[res(12, 17, Why::Flash), res(18, 19, Why::Usb)],
    boot_button: Some(9),
    debug_backstop: true,
    emulated: false,
    run: run(
        REPL_RV32,
        Some(Led::Gpio {
            gpio: 7,
            active_low: false,
        }),
        pins(21, [3, 4]),
        160_000_000,
    ),
};
const _: () = ESP32C3_RUST.validate();

/// Espressif QEMU's `esp32c3` machine (ADR 0018 D12): the C3 split, a
/// UART0 console on GPIO21 (TX) and GPIO20 (RX), `LED` on GPIO7 as on the
/// RUST-1 (a plain output: the machine models no pad; step 7) and no
/// button.
/// The first ESP firmware that runs anywhere (tier 1, step 7).
pub const ESP32C3_QEMU: BoardDef = BoardDef {
    name: "esp32c3-qemu",
    feature: "board-esp32c3-qemu",
    chip: Chip::Esp32c3,
    default_profile: Profile::Full,
    link: LinkTime {
        flash: layout::ESP_4MB,
        flash_bytes: 4 * 1024 * 1024,
        flash_mode: FlashMode::Dio,
        ram: RAM_RV32,
        psram: None,
    },
    console: Console::Uart0 { tx: 21, rx: 20 },
    reserved: &[
        res(12, 17, Why::Flash),
        res(18, 19, Why::Usb),
        res(20, 21, Why::Console),
    ],
    boot_button: None,
    debug_backstop: false,
    emulated: true,
    run: RunTime {
        bootsel: NO_BOOTLOADER,
        ..run(
            REPL_RV32,
            Some(Led::Gpio {
                gpio: 7,
                active_low: false,
            }),
            pins(21, [3, 4]),
            160_000_000,
        )
    },
};
const _: () = ESP32C3_QEMU.validate();

/// Every board, in the order the tools list them (ADR 0018 D2's chip
/// order, each chip's QEMU board last).
pub static BOARDS: [BoardDef; 10] = [
    ESP32C6_DEVKITC,
    ESP32C6_NESSO,
    ESP32S3_DEVKITC,
    ESP32S3_DEVKITC_V10,
    ESP32S3_XIAO,
    ESP32S3_PAPERS3,
    ESP32S3_NANO,
    ESP32S3_QEMU,
    ESP32C3_RUST,
    ESP32C3_QEMU,
];

/// A board by name.
pub fn by_name(name: &str) -> Option<&'static BoardDef> {
    BOARDS.iter().find(|b| b.name == name)
}

/// The boot-time split of main RAM (ADR 0018 D7), from the bottom up:
///
/// ```text
/// _stack_end_cpu0 (rounded up to 16) .. guard.base   GC heap (gc-psram: Rust heap)
/// guard.base .. guard.end                            the guard (trigger 2 / region monitor)
/// guard.end .. stack_top                             the stack, esp-hal's from reset
/// ```
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct Carve {
    /// The carved heap.
    pub heap: Span,
    /// The guard.
    pub guard: Span,
    /// The stack (its bottom is ADR 0012's floor minus the margin).
    pub stack: Span,
}

/// Carves `chip`'s main RAM for `split` when the statics end at
/// `stack_end` (esp-hal's `_stack_end_cpu0`, after `.bss`, `.noinit` and
/// `.uninit`): the guard's top is `stack_top - split.stack` rounded down
/// to [`Chip::guard_align`], so the rounding goes to the stack. `None`
/// when nothing is left for the heap. The firmware passes the address
/// through `core::hint::black_box` first (ADR 0018 D1, esp-rs/rust#283).
pub const fn carve(chip: Chip, split: RamSplit, stack_end: u32) -> Option<Carve> {
    let top = chip.stack_top();
    let ram = chip.main_ram();
    if stack_end < ram.base || stack_end > top || split.stack + split.guard > ram.size {
        return None;
    }
    let align = chip.guard_align();
    let guard_top = (top - split.stack) & !(align - 1);
    let guard_base = guard_top - split.guard;
    let heap_base = (stack_end + 15) & !15;
    if heap_base >= guard_base {
        return None;
    }
    Some(Carve {
        heap: Span {
            base: heap_base,
            size: guard_base - heap_base,
        },
        guard: Span {
            base: guard_base,
            size: split.guard,
        },
        stack: Span {
            base: guard_top,
            size: top - guard_top,
        },
    })
}

impl BoardDef {
    /// The hardware that stops a Rust stack overflow (ADR 0018 D9): what
    /// `tools/run-hw`'s deliberate overflow (a `test-commands` firmware,
    /// test 10) can show. DBREAK0 on every S3 board (the CPU's, armed on
    /// Espressif's QEMU too, where it works: step 6), trigger 2 on the
    /// RISC-V boards with the backstop, nothing on Espressif's `esp32c3`
    /// (two triggers, no NAPOT match, no ASSIST_DEBUG), whose test 10 is
    /// skipped.
    pub const fn overflow_guard(&self) -> Option<&'static str> {
        match (self.chip, self.debug_backstop) {
            (Chip::Esp32s3, _) => Some("DBREAK0"),
            (_, true) => Some("trigger 2"),
            (_, false) => None,
        }
    }

    /// The board's carve with `static_bytes` of statics from the start of
    /// main RAM.
    pub const fn carve(&self, static_bytes: u32) -> Option<Carve> {
        carve(
            self.chip,
            self.link.ram,
            self.chip.main_ram().base + static_bytes,
        )
    }

    /// The run-time values of a build: the `gc-psram` build's if `psram`
    /// (and the board has PSRAM), else the internal build's.
    pub const fn run_of(&self, psram: bool) -> &RunTime {
        match (psram, &self.link.psram) {
            (true, Some(p)) => &p.run,
            _ => &self.run,
        }
    }

    /// What `name` means on this board ([`RunTime::pin`]).
    pub fn pin(&self, name: &str) -> Option<PinName> {
        self.run.pin(name)
    }

    /// Whether the board refuses GPIO `n` for programs, and why.
    pub const fn reserved(&self, n: u8) -> Option<Why> {
        let mut i = 0;
        while i < self.reserved.len() {
            let r = self.reserved[i];
            if n >= r.first && n <= r.last {
                return Some(r.why);
            }
            i += 1;
        }
        None
    }

    /// The pins `repr('MMIO')` may not change (a bit per GPIO,
    /// `crate::mmio`): the reserved pins and a WS2812 `LED`'s data pin.
    pub const fn mmio_reserved(&self) -> u64 {
        let mut mask = 0u64;
        let mut i = 0;
        while i < self.reserved.len() {
            let r = self.reserved[i];
            let mut n = r.first;
            while n <= r.last {
                mask |= 1 << n;
                n += 1;
            }
            i += 1;
        }
        if let Some(Led::Ws2812 { gpio }) = self.run.led {
            mask |= 1 << gpio;
        }
        // GPIOs the chip lacks (the S3's 22-25), and the S3's GPIO45,
        // which the chip refuses as an output.
        let mut n = 0;
        while n < self.chip.gpios() {
            if !self.chip.has_gpio(n) {
                mask |= 1 << n;
            }
            n += 1;
        }
        if let Some(n) = self.chip.refused_output() {
            mask |= 1 << n;
        }
        mask
    }

    /// The compile-time checks of a definition (call in a `const`).
    pub const fn validate(&self) {
        self.link.flash.validate();
        assert!(
            is_board_feature(self.feature.as_bytes(), self.name.as_bytes()),
            "a board's feature is board-<name>"
        );
        let chip = self.chip;
        assert!(
            self.link.flash_bytes >= self.link.flash.flash_size,
            "the flash plan is larger than the board's flash"
        );
        // The app partition and the program partition's MMU map.
        mmu::check(chip, &self.link.flash);
        // Pins.
        self.validate_run(&self.run);
        let mut i = 0;
        while i < self.reserved.len() {
            let r = self.reserved[i];
            assert!(
                r.first <= r.last && chip.has_gpio(r.first) && chip.has_gpio(r.last),
                "a reserved run is not the chip's GPIOs"
            );
            i += 1;
        }
        let [d_minus, d_plus] = chip.usb_pins();
        assert!(
            matches!(self.reserved(d_minus), Some(Why::Usb))
                && matches!(self.reserved(d_plus), Some(Why::Usb)),
            "the USB pins are reserved on every board"
        );
        match self.console {
            Console::UsbSerialJtag { senses_dtr } => assert!(
                senses_dtr == matches!(chip, Chip::Esp32c6),
                "only the C6's USB-Serial-JTAG senses DTR"
            ),
            Console::Uart0 { tx, rx } => {
                assert!(
                    matches!(self.reserved(tx), Some(Why::Console))
                        && matches!(self.reserved(rx), Some(Why::Console)),
                    "the UART0 console's pins are reserved"
                );
                let (ctx, crx) = chip.uart0_pins();
                assert!(
                    tx == ctx && rx == crx,
                    "the UART0 console is on the chip's UART0 pins"
                );
            }
        }
        if let Some(b) = self.boot_button {
            assert!(b == chip.boot_button(), "the BOOT button is the chip's");
        }
        // RAM.
        let split = self.link.ram;
        assert!(
            split.guard >= LARGEST_FRAME + 1024,
            "the guard is not larger than the largest frame"
        );
        assert!(
            split.guard.is_power_of_two() && split.guard.is_multiple_of(chip.guard_align()),
            "the guard is not one NAPOT range"
        );
        assert!(split.stack.is_multiple_of(1024), "the stack in whole KiB");
        // The stack must hold the deepest compile at max_depth, what the
        // board's own code adds, and the margin. The compile peak: the
        // M33's shape (~7.4 KB + 0.92 KB per level, ADR 0014), which on
        // RV32 tier 1 measured at max_depth 32 (REPL_STACK_PEAK_RV32, at
        // most the shape's 36,840); on Xtensa ×1.3 (ADR 0018 D7), which
        // covers the S3 firmware's measured peak (REPL_STACK_PEAK_XTENSA,
        // step 7) with board code and all.
        let r = &self.run.repl;
        let shape = 7_400 + 920 * r.max_depth;
        let peak = match chip.arch() {
            Arch::RiscV => shape,
            Arch::Xtensa => shape * 130 / 100,
        };
        assert!(
            split.stack >= peak + BOARD_STACK_EXTRA + r.stack_margin,
            "the stack is too small for max_depth"
        );
        assert!(
            split.rust_heap <= chip.reclaimed().size,
            "the Rust heap does not fit the reclaimed region"
        );
        self.run.check_rust_heap(split.rust_heap, true);
        self.run.check_rust_heap(split.rust_heap, false);
        let carved = match self.carve(static_allowance(chip.arch())) {
            Some(c) => c,
            None => panic!("nothing left to carve"),
        };
        assert!(
            carved.heap.size >= MIN_GC_HEAP,
            "the carved GC heap is too small"
        );
        // PSRAM: S3 only; the gc-psram build's Rust heap is the carve.
        if let Some(p) = &self.link.psram {
            assert!(matches!(chip, Chip::Esp32s3), "only the S3 has PSRAM");
            assert!(p.mhz == 40, "PSRAM runs at 40 MHz (ADR 0018 D7)");
            assert!(
                p.bytes.is_power_of_two() && p.bytes >= 2 * 1024 * 1024,
                "PSRAM size"
            );
            assert!(
                mmu::psram_last_entry(chip, &self.link.flash, p.bytes) < chip.mmu_entries(),
                "PSRAM does not fit the MMU after the program partition"
            );
            self.validate_run(&p.run);
            assert!(
                p.run.pins.test[0] == self.run.pins.test[0]
                    && p.run.pins.test[1] == self.run.pins.test[1],
                "both builds have the same test pins"
            );
            p.run.check_rust_heap(carved.heap.size, true);
            p.run.check_rust_heap(carved.heap.size, false);
        }
    }

    const fn validate_run(&self, r: &RunTime) {
        let chip = self.chip;
        r.validate();
        assert!(
            r.clock_hz == chip.max_clock_hz(),
            "every board runs at CpuClock::max()"
        );
        assert!(r.pins.last < chip.gpios(), "pins past the chip's last GPIO");
        let mut t = 0;
        while t < 2 {
            let p = r.pins.test[t];
            assert!(chip.has_gpio(p), "a test pin is not a GPIO");
            assert!(self.reserved(p).is_none(), "a test pin is reserved");
            assert!(
                !contains(chip.strapping(), p),
                "a test pin is a strapping pin"
            );
            assert!(
                !matches!(chip.refused_output(), Some(n) if n == p),
                "a test pin is refused as an output"
            );
            t += 1;
        }
        if let Some(led) = r.led {
            let g = led.gpio();
            assert!(chip.has_gpio(g), "the LED is not a GPIO");
            assert!(self.reserved(g).is_none(), "the LED is on a reserved pin");
        }
    }
}

const fn contains(list: &[u8], n: u8) -> bool {
    let mut i = 0;
    while i < list.len() {
        if list[i] == n {
            return true;
        }
        i += 1;
    }
    false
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

/// Why a firmware build's features and target select no board (the
/// firmware's `build.rs` says it in one sentence).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum SelectError {
    /// No `board-*` feature.
    NoBoard,
    /// Two `board-*` features.
    TwoBoards(&'static BoardDef, &'static BoardDef),
    /// The target is not the board's chip's.
    WrongTarget(&'static BoardDef),
    /// Another chip's feature is on too.
    OtherChip(&'static BoardDef, Chip),
    /// `gc-psram` on a board without PSRAM.
    NoPsram(&'static BoardDef),
}

/// The board a firmware build makes: exactly one `board-<name>` feature,
/// built for its chip's target, with no other chip's feature, and
/// `gc-psram` only on a board with PSRAM. `feature` says whether the
/// build has a feature of the firmware crate on.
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
    for c in Chip::ALL {
        if c != b.chip && feature(c.feature()) {
            return Err(SelectError::OtherChip(b, c));
        }
    }
    if feature("gc-psram") && b.link.psram.is_none() {
        return Err(SelectError::NoPsram(b));
    }
    Ok(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_boards_by_name() {
        let names: std::vec::Vec<&str> = BOARDS.iter().map(|b| b.name).collect();
        assert_eq!(
            names,
            [
                "esp32c6-devkitc",
                "esp32c6-nesso",
                "esp32s3-devkitc",
                "esp32s3-devkitc-v10",
                "esp32s3-xiao",
                "esp32s3-papers3",
                "esp32s3-nano",
                "esp32s3-qemu",
                "esp32c3-rust",
                "esp32c3-qemu"
            ]
        );
        for b in &BOARDS {
            assert_eq!(by_name(b.name), Some(b));
            assert_eq!(b.feature, ["board-", b.name].concat());
            assert_eq!(b.default_profile, Profile::Full);
            // ADR 0018 D6: the 4 MiB plan, and on the S3 (whose app image
            // outgrew its 960 KiB app partition, step 6) the 8 MiB one.
            let plan = match b.chip {
                Chip::Esp32s3 => layout::ESP_S3_8MB,
                _ => layout::ESP_4MB,
            };
            assert!(b.link.flash == plan, "{}", b.name);
            assert!(b.link.flash_bytes >= plan.flash_size, "{}", b.name);

            assert_eq!(b.link.flash_mode, FlashMode::Dio);
        }
        assert!(by_name("pico2").is_none());
    }

    /// ADR 0018 D3's table.
    #[test]
    fn the_adr_table() {
        let c6 = ESP32C6_DEVKITC;
        assert_eq!(c6.chip, Chip::Esp32c6);
        assert_eq!(c6.run.led, Some(Led::Ws2812 { gpio: 8 }));
        assert_eq!(c6.run.pins.test, [2, 3]);
        assert_eq!(c6.console, Console::UsbSerialJtag { senses_dtr: true });
        assert_eq!(c6.boot_button, Some(9));
        assert_eq!(c6.run.clock_hz, 160_000_000);
        assert_eq!(c6.link.flash_bytes, 8 << 20);
        let s3 = ESP32S3_DEVKITC;
        assert_eq!(s3.run.led, Some(Led::Ws2812 { gpio: 38 }));
        assert_eq!(ESP32S3_DEVKITC_V10.run.led, Some(Led::Ws2812 { gpio: 48 }));
        assert_eq!(s3.run.pins.test, [4, 5]);
        assert_eq!(s3.link.flash_bytes, 16 << 20);
        assert_eq!(s3.link.psram.map(|p| p.bytes), Some(8 << 20));
        let xiao = ESP32S3_XIAO;
        assert_eq!(
            xiao.run.led,
            Some(Led::Gpio {
                gpio: 21,
                active_low: true
            })
        );
        assert_eq!(xiao.run.pins.test, [1, 2]);
        let c3 = ESP32C3_RUST;
        assert_eq!(
            c3.run.led,
            Some(Led::Gpio {
                gpio: 7,
                active_low: false
            })
        );
        assert_eq!(c3.run.pins.test, [3, 4]);
        assert_eq!(c3.console, Console::UsbSerialJtag { senses_dtr: false });
        let q = ESP32C3_QEMU;
        assert_eq!(q.console, Console::Uart0 { tx: 21, rx: 20 });
        assert_eq!(
            q.run.led,
            Some(Led::Gpio {
                gpio: 7,
                active_low: false
            })
        );
        assert_eq!(q.boot_button, None);
        // Espressif QEMU's RISC-V harts have two triggers, and neither
        // machine has ASSIST_DEBUG.
        assert!(!q.debug_backstop);
        let sq = ESP32S3_QEMU;
        assert!(!sq.debug_backstop);
        assert_eq!(sq.console, Console::Uart0 { tx: 43, rx: 44 });
        assert_eq!(sq.run.led, Some(QEMU_S3_LED));
        assert_eq!(sq.boot_button, None);
        assert_eq!(sq.run.pins.test, [4, 5]);
        assert_eq!(sq.reserved(43), Some(Why::Console));
        assert_eq!(sq.reserved(35), Some(Why::Psram));
        assert_eq!(sq.link.psram.map(|p| p.run.bootsel), Some(NO_BOOTLOADER));
        assert!(BOARDS
            .iter()
            .filter(|b| !b.name.ends_with("-qemu"))
            .all(|b| b.debug_backstop && !b.emulated));
        assert!(q.emulated && sq.emulated);
        // The deliberate overflow's guard (tools/run-hw's test 10): none
        // on Espressif's `esp32c3`, DBREAK0 on its `esp32s3`.
        assert_eq!(q.overflow_guard(), None);
        assert_eq!(sq.overflow_guard(), Some("DBREAK0"));
        assert_eq!(ESP32C3_RUST.overflow_guard(), Some("trigger 2"));
        assert_eq!(ESP32S3_XIAO.overflow_guard(), Some("DBREAK0"));
        assert_eq!(q.run.bootsel, NO_BOOTLOADER);
        for b in &BOARDS {
            assert_eq!(b.run.clock_hz, b.chip.max_clock_hz());
            assert_eq!(b.run.images.max_ram_image, 16 * 1024, "{}", b.name);
            assert_eq!(b.run.repl.max_depth, 32);
            if b.name == "esp32s3-nano" {
                assert_eq!(b.run.bootsel, NANO_BOOTSEL);
            } else if b.name == "esp32c6-nesso" {
                assert_eq!(b.run.bootsel, NESSO_BOOTSEL);
            } else if !b.name.ends_with("-qemu") {
                assert_eq!(b.run.bootsel, BOOTSEL);
            } else {
                assert_eq!(b.run.bootsel, NO_BOOTLOADER);
            }
            if let Console::Uart0 { tx, rx } = b.console {
                assert_eq!((tx, rx), b.chip.uart0_pins(), "{}", b.name);
            }
        }
    }

    /// The PaperS3 (M5Stack's page and M5Unified, see the module docs).
    #[test]
    fn the_papers3() {
        let p = ESP32S3_PAPERS3;
        assert_eq!(p.chip, Chip::Esp32s3);
        assert_eq!(p.link.flash_bytes, 16 << 20);
        assert_eq!(p.link.psram.map(|x| x.bytes), Some(8 << 20));
        assert_eq!(p.console, Console::UsbSerialJtag { senses_dtr: false });
        assert_eq!(p.run.pins.test, [1, 2]);
        assert_eq!(p.pin("TEST0"), Some(PinName::Gpio(1)));
        assert_eq!(p.pin("LED"), Some(PinName::Gpio(0)));
        assert_eq!(p.boot_button, None);
        // The panel (M5GFX's `wiring::papers3`: data bus and strobes 6-15,
        // CL 16, SPV 17, CKV 18, OE 45, PWR 46), microSD (38-40, 47), I2C
        // (41, 42), the touch INT (48), battery ADC (3), charge state (4),
        // USB detect (5), power off (44).
        for n in [
            3, 4, 5, 6, 10, 15, 16, 17, 18, 38, 39, 40, 41, 42, 44, 45, 46, 47, 48,
        ] {
            assert_eq!(p.reserved(n), Some(Why::Board), "GPIO{n}");
        }
        assert_eq!(p.reserved(35), Some(Why::Psram));
        assert_eq!(p.reserved(19), Some(Why::Usb));
        for n in [0, 1, 2, 21, 43] {
            assert_eq!(p.reserved(n), None, "GPIO{n}");
        }
    }

    /// The Nano ESP32 (Arduino's datasheet, schematic and pinout, see the
    /// definition's docs).
    #[test]
    fn the_nano() {
        let n = ESP32S3_NANO;
        assert_eq!(n.chip, Chip::Esp32s3);
        assert!(n.link.flash == layout::ESP_S3_8MB);
        assert_eq!(n.link.flash_bytes, 16 << 20);
        let psram = n.link.psram.unwrap();
        assert_eq!(psram.kind, PsramKind::Octal);
        assert_eq!(psram.bytes, 8 << 20);
        assert_eq!(n.console, Console::UsbSerialJtag { senses_dtr: false });
        assert_eq!(n.boot_button, Some(0));
        assert_eq!(n.run.bootsel, NANO_BOOTSEL);
        // D2 and D3.
        assert_eq!(n.run.pins.test, [5, 6]);
        assert_eq!(n.pin("TEST0"), Some(PinName::Gpio(5)));
        assert_eq!(n.pin("TEST1"), Some(PinName::Gpio(6)));
        // D13's yellow LED, through a MOSFET: lit when high.
        assert_eq!(n.pin("LED"), Some(PinName::Gpio(48)));
        assert_eq!(
            n.run.led,
            Some(Led::Gpio {
                gpio: 48,
                active_low: false
            })
        );
        assert_eq!(psram.run.led, n.run.led);
        assert_eq!(psram.run.pins.test, [5, 6]);
        // Module and board: USB, the external flash, the Octal PSRAM, the
        // 32.768 kHz crystal.
        assert_eq!(n.reserved(19), Some(Why::Usb));
        assert_eq!(n.reserved(20), Some(Why::Usb));
        for g in 26..=32 {
            assert_eq!(n.reserved(g), Some(Why::Flash), "GPIO{g}");
        }
        for g in 33..=37 {
            assert_eq!(n.reserved(g), Some(Why::Psram), "GPIO{g}");
        }
        assert_eq!(n.reserved(15), Some(Why::Board));
        assert_eq!(n.reserved(16), Some(Why::Board));
        // Every header pin (D0-D13: 44, 43, 5-10, 17, 18, 21, 38, 47, 48;
        // A0-A7: 1-4, 11-14), B0 and B1 (46, 0), the RGB LED's blue (45)
        // and the JTAG pads (39-42) are left to programs.
        for g in [
            44, 43, 5, 6, 7, 8, 9, 10, 17, 18, 21, 38, 47, 48, 1, 2, 3, 4, 11, 12, 13, 14, 46,
            0, 45, 39, 40, 41, 42,
        ] {
            assert_eq!(n.reserved(g), None, "GPIO{g}");
        }
        // The test pins are no straps; the RGB LED's are not test pins.
        for t in n.run.pins.test {
            assert!(!n.chip.strapping().contains(&t));
            assert!(![0, 45, 46].contains(&t));
        }
        assert_eq!(n.overflow_guard(), Some("DBREAK0"));
        assert!(n.debug_backstop && !n.emulated);
    }

    /// The Nesso N1 (Arduino's manual, pinout and schematic, M5Stack's
    /// page, see the definition's docs).
    #[test]
    fn the_nesso() {
        let n = ESP32C6_NESSO;
        assert_eq!(n.chip, Chip::Esp32c6);
        assert!(n.link.flash == layout::ESP_4MB);
        assert_eq!(n.link.flash_bytes, 16 << 20);
        assert_eq!(n.link.psram, None);
        assert!(n.link.ram == ESP32C6_DEVKITC.link.ram);
        assert_eq!(n.console, Console::UsbSerialJtag { senses_dtr: true });
        assert_eq!(n.boot_button, None);
        assert_eq!(n.run.bootsel, NESSO_BOOTSEL);
        // The green LED is the expander's E1.P7: no `LED`.
        assert_eq!(n.run.led, None);
        assert_eq!(n.pin("LED"), None);
        // HAT D2 and D3.
        assert_eq!(n.run.pins.test, [2, 6]);
        assert_eq!(n.pin("TEST0"), Some(PinName::Gpio(2)));
        assert_eq!(n.pin("TEST1"), Some(PinName::Gpio(6)));
        assert_eq!(n.pin("GPIO30"), Some(PinName::Gpio(30)));
        assert_eq!(n.reserved(12), Some(Why::Usb));
        assert_eq!(n.reserved(13), Some(Why::Usb));
        // The flash pins and GPIO27, the QFN40's VDD_SPI (the flash's
        // supply).
        for g in 24..=30 {
            assert_eq!(n.reserved(g), Some(Why::Flash), "GPIO{g}");
        }
        // GPIO14, which the QFN40 package does not bond out.
        assert_eq!(n.reserved(14), Some(Why::Board));
        // I2C (8, 10), SYS_IRQ (3), LoRa IRQ (15), LCD RS/CS (16, 17),
        // GPIO18 to GND, LoRa BUSY (19), SPI SCK/MOSI/MISO (20-22), LoRa
        // NSS (23).
        for g in [3, 8, 10, 15, 16, 17, 18, 19, 20, 21, 22, 23] {
            assert_eq!(n.reserved(g), Some(Why::Board), "GPIO{g}");
        }
        // HAT (2, 6, 7), Grove (5, 4), IR (9), buzzer (11), and the 32 kHz
        // crystal pins no pad of the module has (0, 1).
        for g in [2, 6, 7, 5, 4, 9, 11, 0, 1] {
            assert_eq!(n.reserved(g), None, "GPIO{g}");
        }
        // The test pins are no straps; the Grove pins are.
        for t in n.run.pins.test {
            assert!(!n.chip.strapping().contains(&t));
        }
        assert!(n.chip.strapping().contains(&4) && n.chip.strapping().contains(&5));
        assert_eq!(n.overflow_guard(), Some("trigger 2"));
        assert!(n.debug_backstop && !n.emulated);
    }

    #[test]
    fn named_pins() {
        let c6 = ESP32C6_DEVKITC;
        assert_eq!(c6.pin("LED"), Some(PinName::Led(Led::Ws2812 { gpio: 8 })));
        assert_eq!(c6.pin("TEST0"), Some(PinName::Gpio(2)));
        assert_eq!(c6.pin("GPIO30"), Some(PinName::Gpio(30)));
        assert_eq!(c6.pin("GPIO31"), None);
        assert_eq!(c6.pin("GP2"), None);
        assert_eq!(ESP32C3_RUST.pin("LED"), Some(PinName::Gpio(7)));
        assert_eq!(ESP32C3_RUST.pin("GPIO21"), Some(PinName::Gpio(21)));
        assert_eq!(ESP32C3_RUST.pin("GPIO22"), None);
        assert_eq!(ESP32C3_QEMU.pin("LED"), Some(PinName::Gpio(7)));
        assert_eq!(ESP32S3_QEMU.pin("LED"), Some(PinName::Gpio(21)));
        assert_eq!(ESP32S3_DEVKITC.pin("GPIO48"), Some(PinName::Gpio(48)));
        assert!(matches!(ESP32S3_XIAO.pin("LED"), Some(PinName::Led(_))));
    }

    #[test]
    fn reserved_pins() {
        assert_eq!(ESP32C6_DEVKITC.reserved(12), Some(Why::Usb));
        assert_eq!(ESP32C6_DEVKITC.reserved(24), Some(Why::Flash));
        assert_eq!(ESP32C6_DEVKITC.reserved(27), None);
        assert_eq!(ESP32S3_DEVKITC.reserved(35), Some(Why::Psram));
        assert_eq!(ESP32S3_DEVKITC.reserved(38), None);
        assert_eq!(ESP32C3_RUST.reserved(18), Some(Why::Usb));
        assert_eq!(ESP32C3_RUST.reserved(20), None);
        assert_eq!(ESP32C3_QEMU.reserved(20), Some(Why::Console));
    }

    /// ADR 0018 D7's splits with its 31,240 B of statics. The ADR's figures
    /// (353,784 / 222,712 / 236,792 B) leave out the 16-byte alignment of
    /// the heap's start, 8 B each.
    #[test]
    fn the_adr_splits() {
        let statics = 31_240;
        let c6 = ESP32C6_DEVKITC.carve(statics).unwrap();
        assert_eq!(c6.stack.size, 56 * 1024 + 1_552);
        assert_eq!(c6.guard.end(), c6.stack.base);
        assert_eq!(c6.guard.base % 8192, 0);
        assert_eq!(c6.heap.size, 353_776);
        assert_eq!(c6.heap.end(), c6.guard.base);
        let c3 = ESP32C3_RUST.carve(statics).unwrap();
        assert_eq!(c3.stack.size, 56 * 1024 + 1_024);
        assert_eq!(c3.heap.size, 222_704);
        let s3 = ESP32S3_DEVKITC.carve(statics).unwrap();
        assert_eq!(s3.stack.size, 64 * 1024);
        assert_eq!(s3.heap.size, 236_784);
        for b in &BOARDS {
            let c = b.carve(statics).unwrap();
            let ram = b.chip.main_ram();
            assert_eq!(c.stack.end(), ram.end(), "{}", b.name);
            assert_eq!(c.heap.base % 16, 0);
            // Every byte of main RAM is accounted for.
            assert_eq!(
                (c.heap.base - ram.base) + c.heap.size + c.guard.size + c.stack.size,
                ram.size
            );
        }
        assert!(carve(Chip::Esp32c6, RAM_RV32, 0x4080_0000 + 400_000).is_none());
        assert!(carve(Chip::Esp32c6, RAM_RV32, 0x1000).is_none());
    }

    /// The Rust-heap contract with the stated idle figure, written out.
    #[test]
    fn rust_heap_contract_margins() {
        for b in &BOARDS {
            let heap = b.link.ram.rust_heap;
            let left = heap - RUST_HEAP_IDLE - b.run.images.max_ram_image;
            assert!(left >= RUST_HEAP_LIMIT, "{}: {left}", b.name);
            assert!(heap - RUST_HEAP_IDLE >= b.run.repl.heap_reserve);
        }
        // C6/C3: 65,536 - 12,973 - 16,384 = 36,179 >= 32,768.
        assert_eq!(64 * 1024 - RUST_HEAP_IDLE - 16 * 1024, 36_179);
        // S3: 73,728 - 12,973 - 16,384 = 44,371.
        assert_eq!(72 * 1024 - RUST_HEAP_IDLE - 16 * 1024, 44_371);
        // S3 gc-psram: the carved Rust heap, Pico 2 images.
        let s3 = ESP32S3_DEVKITC;
        let p = s3.link.psram.unwrap();
        assert_eq!(s3.run_of(true), &p.run);
        assert_eq!(s3.run_of(false), &s3.run);
        assert_eq!(ESP32C6_DEVKITC.run_of(true), &ESP32C6_DEVKITC.run);
        assert_eq!(p.run.images.max_ram_image, 32 * 1024);
        assert_eq!(p.run.repl.heap_reserve, 48 * 1024);
        let carved = s3.carve(STATIC_ALLOWANCE_XTENSA).unwrap().heap.size;

        assert!(carved - RUST_HEAP_IDLE - 32 * 1024 >= RUST_HEAP_LIMIT);
    }

    fn with<'a>(on: &'a [&'a str]) -> impl Fn(&str) -> bool + 'a {
        move |f| on.contains(&f)
    }

    #[test]
    fn selection() {
        const IMAC: &str = "riscv32imac-unknown-none-elf";
        const IMC: &str = "riscv32imc-unknown-none-elf";
        let c6 = with(&["board-esp32c6-devkitc", "esp32c6", "standalone-repl"]);
        assert_eq!(select(c6, IMAC).map(|b| b.name), Ok("esp32c6-devkitc"));
        let q = with(&["board-esp32c3-qemu", "esp32c3"]);
        assert_eq!(select(q, IMC).map(|b| b.name), Ok("esp32c3-qemu"));
        assert_eq!(select(with(&["esp32c6"]), IMAC), Err(SelectError::NoBoard));
        assert_eq!(
            select(with(&["board-esp32c6-devkitc", "board-esp32c3-rust"]), IMAC),
            Err(SelectError::TwoBoards(&BOARDS[0], &BOARDS[8]))
        );
        assert_eq!(
            select(with(&["board-esp32c3-rust"]), IMAC),
            Err(SelectError::WrongTarget(&BOARDS[8]))
        );
        assert_eq!(
            select(with(&["board-esp32c6-devkitc", "esp32c3"]), IMAC),
            Err(SelectError::OtherChip(&BOARDS[0], Chip::Esp32c3))
        );
        assert_eq!(
            select(with(&["board-esp32c6-devkitc", "gc-psram"]), IMAC),
            Err(SelectError::NoPsram(&BOARDS[0]))
        );
        let s3 = with(&["board-esp32s3-xiao", "esp32s3", "gc-psram"]);
        assert_eq!(
            select(s3, "xtensa-esp32s3-none-elf").map(|b| b.name),
            Ok("esp32s3-xiao")
        );
    }
}
