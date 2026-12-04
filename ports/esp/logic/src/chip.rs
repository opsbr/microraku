//! The three chips of the ESP port as values (ADR 0018 D2): what differs
//! between the ESP32-C6, the ESP32-C3 and the ESP32-S3 that the firmware,
//! its build script and the tools decide from a table rather than from
//! code.
//!
//! Every table here is a `const` value, so one host test run checks all
//! three chips; only the firmware crate picks one, through its board's
//! [`crate::boards::BoardDef::chip`].
//!
//! Sources (read; ADR 0018 "Measurements"): RAM and the reclaimed region
//! from esp-hal 1.2.3's `ld/<chip>/memory.x` with radios off; the MMU from
//! esp-metadata-generated 0.5.3 (`mmu.entry_num`, `mmu.page_size`); pins
//! from the datasheets (C6 DS v1.6, C3 DS v2.5, S3 DS v2.2: strapping
//! pins, the USB pins); the mask-ROM windows from the memory maps in the
//! same `memory.x` files.

use port_common::safeboot::ResetKind;

/// A CPU architecture of the port.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Arch {
    /// RV32 (the C6: `imac`; the C3: `imc`), built with the repo's stable
    /// Rust.
    RiscV,
    /// Xtensa LX7 (the S3), built with Espressif's esp toolchain (ADR 0018
    /// D1).
    Xtensa,
}

impl Arch {
    /// The architecture's name in budget keys and file names (`rv32`,
    /// `xtensa`; ADR 0018 D13).
    pub const fn name(self) -> &'static str {
        match self {
            Arch::RiscV => "rv32",
            Arch::Xtensa => "xtensa",
        }
    }
}

/// A chip of the ESP port.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Chip {
    /// ESP32-C6: one RV32IMAC core at 160 MHz, 512 KiB HP SRAM, USB-Serial-
    /// JTAG that senses DTR.
    Esp32c6,
    /// ESP32-C3: one RV32IMC core (no atomics) at 160 MHz, 400 KiB SRAM,
    /// USB-Serial-JTAG without DTR.
    Esp32c3,
    /// ESP32-S3: two Xtensa LX7 cores (core 1 stays off) at 240 MHz, 512
    /// KiB SRAM, optional PSRAM, USB-Serial-JTAG or USB-OTG on one PHY.
    Esp32s3,
}

/// A memory region: base address and size in bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct Span {
    /// First address.
    pub base: u32,
    /// Size, bytes.
    pub size: u32,
}

impl Span {
    /// One past the last address.
    pub const fn end(self) -> u32 {
        self.base + self.size
    }

    /// Whether `addr` lies inside.
    pub const fn contains(self, addr: u32) -> bool {
        addr >= self.base && addr - self.base < self.size
    }
}

/// UART0's TX FIFO, bytes.
pub const UART_FIFO_LEN: u32 = 128;

/// The flash MMU's page: 64 KiB on all three chips.
pub const MMU_PAGE: u32 = 64 * 1024;

impl Chip {
    /// All three chips, in the order of ADR 0018 D2.
    pub const ALL: [Chip; 3] = [Chip::Esp32c6, Chip::Esp32s3, Chip::Esp32c3];

    /// The chip [`name`](Self::name) names.
    pub fn named(name: &str) -> Option<Chip> {
        Chip::ALL.into_iter().find(|c| c.name() == name)
    }

    /// The chip's name as `Board::chip()`, `HELLO`, the requirement tags
    /// (`# requires: chip esp32c6`) and espflash's `--chip` write it.
    pub const fn name(self) -> &'static str {
        match self {
            Chip::Esp32c6 => "esp32c6",
            Chip::Esp32c3 => "esp32c3",
            Chip::Esp32s3 => "esp32s3",
        }
    }

    /// The Rust target the firmware is built for.
    pub const fn target(self) -> &'static str {
        match self {
            Chip::Esp32c6 => "riscv32imac-unknown-none-elf",
            Chip::Esp32c3 => "riscv32imc-unknown-none-elf",
            Chip::Esp32s3 => "xtensa-esp32s3-none-elf",
        }
    }

    /// The firmware's Cargo feature for the chip (each forwards to the
    /// feature of the same name of esp-hal, esp-rtos, esp-storage and
    /// esp-bootloader-esp-idf).
    pub const fn feature(self) -> &'static str {
        self.name()
    }

    /// The CPU architecture.
    pub const fn arch(self) -> Arch {
        match self {
            Chip::Esp32c6 | Chip::Esp32c3 => Arch::RiscV,
            Chip::Esp32s3 => Arch::Xtensa,
        }
    }

    /// Whether the chip's firmware needs Espressif's esp toolchain (and
    /// `-Zbuild-std`) rather than the repo's stable Rust (ADR 0018 D1).
    pub const fn needs_esp_toolchain(self) -> bool {
        matches!(self.arch(), Arch::Xtensa)
    }

    /// Main internal RAM as esp-hal's linker scripts give it to the app,
    /// radios off: `.data`, `.bss`, `.noinit`/`.uninit`, then esp-hal's
    /// `.stack` up to the end (ADR 0018 D7). On the C3 and S3 this is the
    /// data-bus view, which also holds `.rwdata_dummy`, the shadow of the
    /// RAM code in `.rwtext`.
    pub const fn main_ram(self) -> Span {
        match self {
            // RAM : ORIGIN = 0x40800000, LENGTH = 0x6E610
            Chip::Esp32c6 => Span {
                base: 0x4080_0000,
                size: 0x6_E610,
            },
            // DRAM : ORIGIN = 0x3FC80000, LENGTH = 313K
            Chip::Esp32c3 => Span {
                base: 0x3FC8_0000,
                size: 313 * 1024,
            },
            // dram_seg: 0x3FC88000 up to dram2_seg's 0x3FCDB700
            Chip::Esp32s3 => Span {
                base: 0x3FC8_8000,
                size: 0x3FCD_B700 - 0x3FC8_8000,
            },
        }
    }

    /// The top of the stack esp-hal starts `main` on (`_stack_start_cpu0`):
    /// the end of main RAM.
    pub const fn stack_top(self) -> u32 {
        self.main_ram().end()
    }

    /// The region the 2nd-stage bootloader used, free once the app runs
    /// (`dram2_seg`, esp-hal's `#[ram(reclaimed)]`): where the Rust heap
    /// lives (ADR 0018 D7).
    pub const fn reclaimed(self) -> Span {
        match self {
            Chip::Esp32c6 => Span {
                base: 0x4086_E610,
                size: 0x4087_E610 - 0x4086_E610,
            },
            Chip::Esp32c3 => Span {
                base: 0x3FCC_E400,
                size: 0x3FCD_E710 - 0x3FCC_E400,
            },
            Chip::Esp32s3 => Span {
                base: 0x3FCD_B700,
                size: 0x3FCE_D710 - 0x3FCD_B700,
            },
        }
    }

    /// The alignment of the stack guard's top (ADR 0018 D7, D9): 8 KiB on
    /// RISC-V, where the guard is one NAPOT debug-trigger range (naturally
    /// aligned); 16 bytes on the S3, whose region monitor and DBREAK need
    /// none.
    pub const fn guard_align(self) -> u32 {
        match self.arch() {
            Arch::RiscV => 8 * 1024,
            Arch::Xtensa => 16,
        }
    }

    /// The mask ROM's instruction window: the post-link check fails a
    /// float or 64-bit helper (`__*df*`, `__*sf*`, `__*di3`) that resolves
    /// here (ADR 0018 D8; measured ROM addresses: C6 `__adddf3`
    /// `0x400009f4`, C3 `0x4000076c`, S3 `0x40002184`).
    pub const fn rom_window(self) -> Span {
        match self {
            // ROM_MASK [0x40000000, 0x4004AC00]
            Chip::Esp32c6 => Span {
                base: 0x4000_0000,
                size: 0x4_AC00,
            },
            // IROM_MASK [0x40000000, 0x40060000]; the S3's internal ROM is
            // the same 384 KiB window
            Chip::Esp32c3 | Chip::Esp32s3 => Span {
                base: 0x4000_0000,
                size: 0x6_0000,
            },
        }
    }

    /// The cache window the program partition is mapped into, data bus
    /// (ADR 0018 D6): `vaddr = base + flash offset`, one MMU entry per 64
    /// KiB page from entry 0. The S3's I and D views share one entry space;
    /// images are read through the D view only (its I bus allows only
    /// 32-bit loads).
    pub const fn flash_window(self) -> u32 {
        match self {
            Chip::Esp32c6 => 0x4200_0000,
            Chip::Esp32c3 | Chip::Esp32s3 => 0x3C00_0000,
        }
    }

    /// MMU entries of that window (esp-metadata's `mmu.entry_num`; the
    /// S3's register crate has 512, its metadata 384: the smaller one).
    pub const fn mmu_entries(self) -> u32 {
        match self {
            Chip::Esp32c6 => 256,
            Chip::Esp32c3 => 128,
            Chip::Esp32s3 => 384,
        }
    }

    /// Number of GPIOs (`GPIO0` up to `GPIO<n - 1>`; the S3 has no GPIO
    /// 22-25, [`has_gpio`](Self::has_gpio)).
    pub const fn gpios(self) -> u8 {
        match self {
            Chip::Esp32c6 => 31,
            Chip::Esp32c3 => 22,
            Chip::Esp32s3 => 49,
        }
    }

    /// Whether GPIO `n` exists on the chip.
    pub const fn has_gpio(self, n: u8) -> bool {
        n < self.gpios() && !(matches!(self, Chip::Esp32s3) && n >= 22 && n <= 25)
    }

    /// The USB-Serial-JTAG's D- and D+ pins: reconfiguring either makes
    /// the console vanish until BOOT+RESET (IDF
    /// `usb-serial-jtag-console.rst`).
    pub const fn usb_pins(self) -> [u8; 2] {
        match self {
            Chip::Esp32c6 => [12, 13],
            Chip::Esp32c3 => [18, 19],
            Chip::Esp32s3 => [19, 20],
        }
    }

    /// The chip's strapping pins that are warned about once on `Pin.new`
    /// as an output (ADR 0018 D11): an external load can change the boot
    /// mode. The S3's GPIO45 (VDD_SPI voltage) is refused as an output
    /// instead ([`refused_output`](Self::refused_output)).
    pub const fn strapping(self) -> &'static [u8] {
        match self {
            // C6 DS v1.6 Table 3-1: MTMS, MTDI, GPIO8, GPIO9, GPIO15.
            Chip::Esp32c6 => &[4, 5, 8, 9, 15],
            Chip::Esp32c3 => &[2, 8, 9],
            Chip::Esp32s3 => &[0, 3, 46],
        }
    }

    /// A pin the chip refuses as an output whatever the board: the S3's
    /// GPIO45, whose level at reset selects VDD_SPI (high: 1.8 V, and a 3.3
    /// V flash then fails to boot; S3 DS Table 3-1).
    pub const fn refused_output(self) -> Option<u8> {
        match self {
            Chip::Esp32s3 => Some(45),
            Chip::Esp32c6 | Chip::Esp32c3 => None,
        }
    }

    /// The BOOT button's GPIO (a strapping pin: held at reset it enters
    /// download mode, so the safe-boot gesture is a press after the
    /// banner, ADR 0018 D10).
    pub const fn boot_button(self) -> u8 {
        match self {
            Chip::Esp32c6 | Chip::Esp32c3 => 9,
            Chip::Esp32s3 => 0,
        }
    }

    /// The highest clock esp-hal's `CpuClock::max()` gives, Hz (esp-hal
    /// defaults to 80 MHz on all three; every board sets the maximum).
    pub const fn max_clock_hz(self) -> u32 {
        match self {
            Chip::Esp32c6 | Chip::Esp32c3 => 160_000_000,
            Chip::Esp32s3 => 240_000_000,
        }
    }

    /// The MMIO allow-list of the chip (ADR 0018 D11).
    pub const fn mmio(self) -> &'static crate::mmio::MmioMap {
        match self {
            Chip::Esp32c6 => &crate::mmio::ESP32C6,
            Chip::Esp32c3 => &crate::mmio::ESP32C3,
            Chip::Esp32s3 => &crate::mmio::ESP32S3,
        }
    }

    /// UART0's default TX and RX pins (the IO_MUX function the ROM and
    /// Espressif's QEMU machines use): a QEMU board's console (C6 DS v1.6,
    /// C3 DS v2.5, S3 DS v2.2, the "IO MUX" tables).
    pub const fn uart0_pins(self) -> (u8, u8) {
        match self {
            Chip::Esp32c6 => (16, 17),
            Chip::Esp32c3 => (21, 20),
            Chip::Esp32s3 => (43, 44),
        }
    }

    /// UART0's registers: the panic path writes its message into the TX
    /// FIFO (`UART_FIFO_REG`, offset 0) while `UART_STATUS_REG` (offset
    /// `0x1C`) counts fewer than [`UART_FIFO_LEN`] bytes in it
    /// (`TXFIFO_CNT` from bit 16: 10 bits on the C3, 8 on the C6, whose bits
    /// 24-25 are reserved and read 0; `esp_logic::usj::uart_tx_count`).
    /// The ROM and the bootloader leave UART0
    /// set up at 115200 baud (register crates `esp32c6` 0.24.0, `esp32c3`
    /// 0.33.0, `esp32s3` 0.36.0).
    pub const fn uart0(self) -> u32 {
        0x6000_0000
    }

    /// The USB-Serial-JTAG's registers: `EP1` (offset 0: a byte into the
    /// TX FIFO) and `EP1_CONF` (offset 4: bit 0 `WR_DONE`, bit 1
    /// `SERIAL_IN_EP_DATA_FREE`), where the panic path writes at most one
    /// FIFO's worth without waiting (ADR 0018 D4).
    pub const fn usb_serial_jtag(self) -> u32 {
        match self {
            Chip::Esp32c6 => 0x6000_F000,
            Chip::Esp32c3 => 0x6004_3000,
            Chip::Esp32s3 => 0x6003_8000,
        }
    }

    /// The safe-boot policy's reset kind for a `SocResetReason` code
    /// (`esp_hal::rtc_cntl::reset_reason`, the ROM's `rtc_get_reset_reason`;
    /// ADR 0018 D10). The codes the three chips share mean the same thing
    /// on each (esp-hal 1.2.3 `src/rtc_cntl/rtc/<chip>.rs`).
    pub const fn reset_kind(self, code: u8) -> ResetKind {
        match code {
            // ChipPowerOn
            0x01 => ResetKind::PowerOn,
            // CoreSw, Cpu0Sw: our reset, or the panic or fault path, which
            // writes the crash record first.
            0x03 | 0x0C => ResetKind::Software,
            // CoreUsbUart, CoreUsbJtag: espflash's line reset or
            // `--hard-reset` (which code a host reset gives is
            // UNVERIFIED; tier 2 records it).
            0x15 | 0x16 => ResetKind::Host,
            // CoreMwdt0/1, CoreRtcWdt, Cpu0Mwdt0, Cpu0RtcWdt, SysRtcWdt,
            // Cpu0Mwdt1, SysSuperWdt.
            0x07 | 0x08 | 0x09 | 0x0B | 0x0D | 0x10 | 0x11 | 0x12 => ResetKind::Watchdog,
            // SysBrownOut
            0x0F => ResetKind::BrownOut,
            _ => ResetKind::Other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_targets() {
        for c in Chip::ALL {
            assert_eq!(Chip::named(c.name()), Some(c));
            assert_eq!(c.feature(), c.name());
        }
        assert_eq!(Chip::named("rp2350"), None);
        assert_eq!(Chip::Esp32c6.target(), "riscv32imac-unknown-none-elf");
        assert_eq!(Chip::Esp32c3.target(), "riscv32imc-unknown-none-elf");
        assert_eq!(Chip::Esp32s3.target(), "xtensa-esp32s3-none-elf");
        assert!(Chip::Esp32s3.needs_esp_toolchain());
        assert!(!Chip::Esp32c6.needs_esp_toolchain() && !Chip::Esp32c3.needs_esp_toolchain());
        assert_eq!(Chip::Esp32s3.arch().name(), "xtensa");
        assert_eq!(Chip::Esp32c3.arch().name(), "rv32");
    }

    /// ADR 0018 "Measurements": RAM with radios off, and the stack tops.
    #[test]
    fn ram_matches_the_adr() {
        assert_eq!(Chip::Esp32c6.main_ram().size, 452_112);
        assert_eq!(Chip::Esp32c6.reclaimed().size, 65_536);
        assert_eq!(Chip::Esp32c3.main_ram().size, 320_512);
        assert_eq!(Chip::Esp32c3.reclaimed().size, 66_320);
        assert_eq!(Chip::Esp32s3.main_ram().size, 341_760);
        assert_eq!(Chip::Esp32s3.reclaimed().size, 73_744);
        assert_eq!(Chip::Esp32c6.stack_top(), 0x4086_E610);
        assert_eq!(Chip::Esp32c3.stack_top(), 0x3FCC_E400);
        assert_eq!(Chip::Esp32s3.stack_top(), 0x3FCD_B700);
        for c in Chip::ALL {
            // The reclaimed region follows main RAM directly.
            assert_eq!(c.reclaimed().base, c.main_ram().end(), "{c:?}");
        }
    }

    #[test]
    fn rom_windows_hold_the_measured_float_routines() {
        assert!(Chip::Esp32c6.rom_window().contains(0x4000_09F4));
        assert!(Chip::Esp32c6.rom_window().contains(0x4000_0A64));
        assert!(Chip::Esp32c3.rom_window().contains(0x4000_076C));
        assert!(Chip::Esp32c3.rom_window().contains(0x4000_0848));
        assert!(Chip::Esp32s3.rom_window().contains(0x4000_2184));
        for c in Chip::ALL {
            // Flash code and RAM are never in it.
            assert!(!c.rom_window().contains(0x4200_0020), "{c:?}");
            assert!(!c.rom_window().contains(c.main_ram().base), "{c:?}");
        }
    }

    #[test]
    fn pins() {
        assert!(Chip::Esp32c6.has_gpio(30) && !Chip::Esp32c6.has_gpio(31));
        assert!(Chip::Esp32c3.has_gpio(21) && !Chip::Esp32c3.has_gpio(22));
        assert!(Chip::Esp32s3.has_gpio(21) && !Chip::Esp32s3.has_gpio(22));
        assert!(!Chip::Esp32s3.has_gpio(25) && Chip::Esp32s3.has_gpio(26));
        assert!(Chip::Esp32s3.has_gpio(48) && !Chip::Esp32s3.has_gpio(49));
        for c in Chip::ALL {
            for p in c
                .usb_pins()
                .into_iter()
                .chain(c.strapping().iter().copied())
            {
                assert!(c.has_gpio(p), "{c:?} {p}");
            }
            assert!(c.strapping().contains(&c.boot_button()), "{c:?}");
        }
        assert_eq!(Chip::Esp32s3.refused_output(), Some(45));
        assert!(!Chip::Esp32s3.strapping().contains(&45));
    }

    /// ADR 0018 D10's table.
    #[test]
    fn reset_reasons() {
        for c in Chip::ALL {
            assert_eq!(c.reset_kind(0x01), ResetKind::PowerOn);
            for code in [0x03, 0x0C] {
                assert_eq!(c.reset_kind(code), ResetKind::Software);
            }
            for code in [0x15, 0x16] {
                assert_eq!(c.reset_kind(code), ResetKind::Host);
            }
            for code in [0x07, 0x08, 0x09, 0x0B, 0x0D, 0x10, 0x11, 0x12] {
                assert_eq!(c.reset_kind(code), ResetKind::Watchdog, "{code:#x}");
            }
            assert_eq!(c.reset_kind(0x0F), ResetKind::BrownOut);
            // Deep sleep, eFuse CRC, glitches, JTAG, SDIO, unknown codes.
            for code in [0x00, 0x05, 0x06, 0x13, 0x14, 0x17, 0x18, 0xFF] {
                assert_eq!(c.reset_kind(code), ResetKind::Other, "{code:#x}");
            }
        }
    }

    #[test]
    fn mmu_windows() {
        for c in Chip::ALL {
            assert_eq!(c.flash_window() % MMU_PAGE, 0);
            // The program partition's highest entry (34, ADR 0018 D6) and
            // the S3's 8 MB PSRAM after it (128 more) fit.
            assert!(c.mmu_entries() > 34, "{c:?}");
        }
        assert!(Chip::Esp32s3.mmu_entries() >= 35 + 128);
    }
}
