//! The MMIO allow-lists of the ESP boards (ADR 0018 D11): which 32-bit
//! registers Raku code may read or write through `hal::Mmio`
//! (`repr('MMIO')`, ADR 0005: "boards check an allow-list and return
//! `BadAddress` instead of faulting"; ADR 0011).
//!
//! One rule engine ([`MmioMap::check`], [`MmioMap::check_write`]) and one
//! table per chip ([`ESP32C6`], [`ESP32C3`], [`ESP32S3`]). Pins a board
//! reserves ([`crate::boards::Why`]: the USB-Serial-JTAG's pads, the
//! module's flash and PSRAM, a QEMU board's UART0, a board's own
//! circuits), a WS2812 `LED`'s data pin, GPIOs the chip lacks (the S3's
//! 22-25) and the S3's GPIO45 (refused as an output) are protected
//! wherever a register names a pin: [`crate::boards::BoardDef::mmio_reserved`].
//!
//! | Block | C6 base | C3 base | S3 base | Registers | Access |
//! | --- | --- | --- | --- | --- | --- |
//! | GPIO | `0x6009_1000` | `0x6000_4000` | `0x6000_4000` | `OUT` `0x04`, `ENABLE` `0x20` (S3 also `OUT1` `0x10`, `ENABLE1` `0x2C`: GPIO 32-48) | read; a write may not change a reserved pin's bit |
//! | | | | | `OUT_W1TS/W1TC` `0x08`/`0x0C`, `ENABLE_W1TS/W1TC` `0x24`/`0x28` (S3 also `OUT1_*` `0x14`/`0x18`, `ENABLE1_*` `0x30`/`0x34`) | write, no reserved pin's bit set |
//! | | | | | `IN` `0x3C` (S3 also `IN1` `0x40`) | read |
//! | | | | | `FUNCy_IN_SEL_CFG` `0x154 + 4y` (y < 128; S3 y < 256) | read; write only for the input signals the chip lists, with the pad field a non-reserved GPIO |
//! | | | | | `FUNCn_OUT_SEL_CFG` `0x554 + 4n` (n a GPIO) | read; write for non-reserved n |
//! | IO_MUX | `0x6009_0000` | `0x6000_9000` | `0x6000_9000` | `GPIOn` `0x04 + 4n` (n a GPIO) | read; write for non-reserved n |
//! | LEDC | `0x6000_7000` | `0x6001_9000` | `0x6001_9000` | `CHn_CONF0..DUTY_R` `0x00`-`0x74` (6 channels; S3 8: `0x00`-`0x9C`), `TIMERn_CONF/VALUE` `0xA0`-`0xBC` (4 timers) | read, write |
//! | SYSTIMER | `0x6000_A000` | `0x6002_3000` | `0x6002_3000` | `UNIT0_OP` `0x04` | write (the update trigger) |
//! | | | | | `UNIT0_VALUE_HI/LO` `0x40`/`0x44` | read |
//!
//! The bases and offsets are the register crates' (`esp32c6` 0.24.0,
//! `esp32c3` 0.33.0, `esp32s3` 0.36.0, the versions esp-hal 1.2.3
//! resolves), which follow the TRMs (C6 v1.2, C3 v1.4, S3 v1.8). The C3
//! and C6 share the offsets and differ in bases; the C3 and S3 share bases
//! with other layouts (the S3's second bank of pin bits, its eight LEDC
//! channels, its 256 input signals), so an image compiled for one chip is
//! refused on another by `?mmio` (ADR 0014 D7).
//!
//! **`FUNCy_IN_SEL_CFG` is indexed by the input signal, not the pin**
//! (critic 0): allowing it per pin would let a program re-route a signal
//! the firmware uses (UART0 RX on a QEMU board, the USB-Serial-JTAG). So a
//! write is allowed only for the signals of user-facing peripherals in
//! [`MmioMap::in_signals`]: none in M9 (LEDC has no inputs; PCNT and RMT
//! inputs come with their tables), and then only with the pad field
//! (bits 0-5 on the C6 and S3, 0-4 on the C3) naming a non-reserved GPIO.
//!
//! Refused (`BadAddress`): the MMU table, SPI0/SPI1 and EXTMEM (flash and
//! cache), the watchdogs (TIMG, RTC/LP), ASSIST_DEBUG, the interrupt
//! matrix, USB_SERIAL_JTAG, UART0, the clock and reset control (SYSTEM,
//! PCR), eFuse, LEDC's interrupt and global clock registers (the firmware
//! turns LEDC's clock on at boot), the GPIO pin interrupt configuration
//! (`PINn`: the firmware's edge interrupts own it) and the SYSTIMER's
//! alarms and configuration (unit 0 is esp-hal's time base, `Instant::now`;
//! a program may only latch and read it; esp-rtos ticks on TIMG0).

use hal::HalError;

/// How Raku code wants to access a register.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Access {
    /// `mmio_read32`.
    Read,
    /// `mmio_write32`.
    Write,
}

/// What a register allows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rule {
    /// Read only.
    Read,
    /// Write only (a trigger).
    Write,
    /// Read and write.
    ReadWrite,
    /// A GPIO bit register (`OUT`, `ENABLE`): read; a write may not change
    /// a reserved pin's bit from what the register holds.
    PinBits,
    /// A set or clear alias (`*_W1TS`, `*_W1TC`): write; no reserved
    /// pin's bit may be set.
    PinSetClear,
    /// [`Rule::PinBits`] of the second bank (the S3's `OUT1`, `ENABLE1`:
    /// bit n is GPIO 32 + n).
    PinBitsHi,
    /// [`Rule::PinSetClear`] of the second bank.
    PinSetClearHi,
    /// One register per GPIO (the index): read; write for non-reserved
    /// pins.
    PerPin,
    /// `FUNCy_IN_SEL_CFG` (the index is the input signal): read; write
    /// only for [`MmioMap::in_signals`] with a non-reserved pad.
    InSel,
}

/// A run of `count` registers `stride` bytes apart.
#[derive(Clone, Copy)]
struct Reg {
    off: u32,
    count: u32,
    stride: u32,
    rule: Rule,
}

const fn one(off: u32, rule: Rule) -> Reg {
    Reg {
        off,
        count: 1,
        stride: 4,
        rule,
    }
}

const fn run(off: u32, count: u32, rule: Rule) -> Reg {
    Reg {
        off,
        count,
        stride: 4,
        rule,
    }
}

/// A peripheral block.
#[derive(Clone, Copy)]
struct Block {
    base: u32,
    regs: &'static [Reg],
}

/// One chip's allow-list.
pub struct MmioMap {
    /// The chip's name as `Board::chip()` reports it.
    pub chip: &'static str,
    /// GPIOs (`IO_MUX` and `FUNCn_OUT_SEL_CFG` registers per pin).
    pub gpios: u32,
    /// The input signals whose `FUNCy_IN_SEL_CFG` programs may write: none
    /// in M9 (see the module docs).
    pub in_signals: &'static [u32],
    /// The pad field of `FUNCy_IN_SEL_CFG` (a mask from bit 0).
    pub in_sel_pad: u32,
    blocks: [Block; 4],
}

/// The S3's GPIO matrix registers: the C3's and C6's, plus the second
/// bank of pin bits (GPIO 32-48) and 256 input signals.
const S3_GPIO: [Reg; 12] = [
    one(0x04, Rule::PinBits),          // OUT
    run(0x08, 2, Rule::PinSetClear),   // OUT_W1TS, OUT_W1TC
    one(0x10, Rule::PinBitsHi),        // OUT1
    run(0x14, 2, Rule::PinSetClearHi), // OUT1_W1TS, OUT1_W1TC
    one(0x20, Rule::PinBits),          // ENABLE
    run(0x24, 2, Rule::PinSetClear),   // ENABLE_W1TS, ENABLE_W1TC
    one(0x2C, Rule::PinBitsHi),        // ENABLE1
    run(0x30, 2, Rule::PinSetClearHi), // ENABLE1_W1TS, ENABLE1_W1TC
    one(0x3C, Rule::Read),             // IN
    one(0x40, Rule::Read),             // IN1
    run(0x154, 256, Rule::InSel),      // FUNCy_IN_SEL_CFG
    run(0x554, 49, Rule::PerPin),      // FUNCn_OUT_SEL_CFG
];
const S3_IO_MUX: [Reg; 1] = [run(0x04, 49, Rule::PerPin)];
/// The S3's LEDC: eight channels of five registers, four timers of two.
const S3_LEDC: [Reg; 2] = [
    run(0x00, 40, Rule::ReadWrite),
    run(0xA0, 8, Rule::ReadWrite),
];

/// The GPIO matrix registers, at the same offsets on the C3 and C6.
const fn gpio_regs<const N: usize>() -> [Reg; 7] {
    [
        one(0x04, Rule::PinBits),           // OUT
        run(0x08, 2, Rule::PinSetClear),    // OUT_W1TS, OUT_W1TC
        one(0x20, Rule::PinBits),           // ENABLE
        run(0x24, 2, Rule::PinSetClear),    // ENABLE_W1TS, ENABLE_W1TC
        one(0x3C, Rule::Read),              // IN
        run(0x154, 128, Rule::InSel),       // FUNCy_IN_SEL_CFG
        run(0x554, N as u32, Rule::PerPin), // FUNCn_OUT_SEL_CFG
    ]
}

const C6_GPIO: [Reg; 7] = gpio_regs::<31>();
const C3_GPIO: [Reg; 7] = gpio_regs::<22>();
const C6_IO_MUX: [Reg; 1] = [run(0x04, 31, Rule::PerPin)];
const C3_IO_MUX: [Reg; 1] = [run(0x04, 22, Rule::PerPin)];
/// LEDC: six channels of five registers (`CONF0`, `HPOINT`, `DUTY`,
/// `CONF1`, `DUTY_R`), four timers of two (`CONF`, `VALUE`).
const LEDC: [Reg; 2] = [
    run(0x00, 30, Rule::ReadWrite),
    run(0xA0, 8, Rule::ReadWrite),
];
/// SYSTIMER unit 0: the update trigger and the value it latches.
const SYSTIMER: [Reg; 2] = [one(0x04, Rule::Write), run(0x40, 2, Rule::Read)];

/// The ESP32-C6.
pub const ESP32C6: MmioMap = MmioMap {
    chip: "esp32c6",
    gpios: 31,
    in_signals: &[],
    in_sel_pad: 0x3F,
    blocks: [
        Block {
            base: 0x6009_1000,
            regs: &C6_GPIO,
        },
        Block {
            base: 0x6009_0000,
            regs: &C6_IO_MUX,
        },
        Block {
            base: 0x6000_7000,
            regs: &LEDC,
        },
        Block {
            base: 0x6000_A000,
            regs: &SYSTIMER,
        },
    ],
};

/// The ESP32-C3.
pub const ESP32C3: MmioMap = MmioMap {
    chip: "esp32c3",
    gpios: 22,
    in_signals: &[],
    in_sel_pad: 0x1F,
    blocks: [
        Block {
            base: 0x6000_4000,
            regs: &C3_GPIO,
        },
        Block {
            base: 0x6000_9000,
            regs: &C3_IO_MUX,
        },
        Block {
            base: 0x6001_9000,
            regs: &LEDC,
        },
        Block {
            base: 0x6002_3000,
            regs: &SYSTIMER,
        },
    ],
};

/// The ESP32-S3.
pub const ESP32S3: MmioMap = MmioMap {
    chip: "esp32s3",
    gpios: 49,
    in_signals: &[],
    in_sel_pad: 0x3F,
    blocks: [
        Block {
            base: 0x6000_4000,
            regs: &S3_GPIO,
        },
        Block {
            base: 0x6000_9000,
            regs: &S3_IO_MUX,
        },
        Block {
            base: 0x6001_9000,
            regs: &S3_LEDC,
        },
        Block {
            base: 0x6002_3000,
            regs: &SYSTIMER,
        },
    ],
};

/// The register at `addr`: its rule and index in its run.
fn find(map: &MmioMap, addr: u32) -> Result<(Rule, u32), HalError> {
    if !addr.is_multiple_of(4) {
        return Err(HalError::Misaligned);
    }
    for b in &map.blocks {
        let Some(off) = addr.checked_sub(b.base) else {
            continue;
        };
        for r in b.regs {
            let Some(rel) = off.checked_sub(r.off) else {
                continue;
            };
            if rel % r.stride == 0 && rel / r.stride < r.count {
                return Ok((r.rule, rel / r.stride));
            }
        }
    }
    Err(HalError::BadAddress)
}

impl MmioMap {
    /// Whether `access` to `addr` is allowed (for a write, the address
    /// only: [`check_write`](Self::check_write) checks the value).
    /// `reserved` is the board's mask of protected pins.
    pub fn check(&self, addr: u32, access: Access, reserved: u64) -> Result<(), HalError> {
        let (rule, index) = find(self, addr)?;
        let ok = match (rule, access) {
            (Rule::Write | Rule::PinSetClear | Rule::PinSetClearHi, Access::Read) => false,
            (Rule::Read, Access::Write) => false,
            (Rule::PerPin, Access::Write) => reserved & (1 << index) == 0,
            (Rule::InSel, Access::Write) => self.in_signals.contains(&index),
            _ => true,
        };
        if ok {
            Ok(())
        } else {
            Err(HalError::AccessDenied)
        }
    }

    /// Whether writing `value` to `addr`, which holds `current`, is
    /// allowed (`current` matters only for `OUT` and `ENABLE`).
    pub fn check_write(
        &self,
        addr: u32,
        value: u32,
        current: u32,
        reserved: u64,
    ) -> Result<(), HalError> {
        self.check(addr, Access::Write, reserved)?;
        let (rule, _) = find(self, addr)?;
        let low = reserved as u32;
        let high = (reserved >> 32) as u32;
        let ok = match rule {
            Rule::PinBits => (value ^ current) & low == 0,
            Rule::PinSetClear => value & low == 0,
            Rule::PinBitsHi => (value ^ current) & high == 0,
            Rule::PinSetClearHi => value & high == 0,
            Rule::InSel => {
                let pad = value & self.in_sel_pad;
                pad < self.gpios && reserved & (1 << pad) == 0
            }
            _ => true,
        };
        if ok {
            Ok(())
        } else {
            Err(HalError::AccessDenied)
        }
    }

    /// Whether the register at `addr` holds pin bits whose write is
    /// checked against the register's value (`OUT`, `ENABLE`): the
    /// firmware reads `current` for those only.
    pub fn needs_current(&self, addr: u32) -> bool {
        matches!(find(self, addr), Ok((Rule::PinBits | Rule::PinBitsHi, _)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boards::{
        ESP32C3_QEMU, ESP32C3_RUST, ESP32C6_DEVKITC, ESP32C6_NESSO, ESP32S3_DEVKITC,
        ESP32S3_NANO, ESP32S3_PAPERS3,
    };

    const R: Access = Access::Read;
    const W: Access = Access::Write;

    #[test]
    fn the_c6_table() {
        let m = &ESP32C6;
        let res = ESP32C6_DEVKITC.mmio_reserved();
        // USB 12, 13; flash 24-26, 28-30; the WS2812 on 8.
        assert_eq!(res, (0b11 << 12) | (0b111 << 24) | (0b111 << 28) | (1 << 8));
        let gpio = 0x6009_1000;
        assert_eq!(m.check(gpio + 0x04, R, res), Ok(()));
        assert_eq!(m.check(gpio + 0x3C, R, res), Ok(()));
        assert_eq!(m.check(gpio + 0x3C, W, res), Err(HalError::AccessDenied));
        assert_eq!(m.check(gpio + 0x08, R, res), Err(HalError::AccessDenied));
        assert_eq!(m.check_write(gpio + 0x08, 1 << 2, 0, res), Ok(()));
        assert_eq!(
            m.check_write(gpio + 0x08, 1 << 12, 0, res),
            Err(HalError::AccessDenied),
            "OUT_W1TS of a USB pad"
        );
        assert_eq!(
            m.check_write(gpio + 0x28, 1 << 24, 0, res),
            Err(HalError::AccessDenied),
            "ENABLE_W1TC of a flash pin"
        );
        // The Nesso N1: its I2C bus, SYS_IRQ, LCD, LoRa and SPI pins and
        // GPIO18 (tied to GND) besides; no LED pin (its LED is an
        // expander's), so GPIO8 is refused as the I2C clock.
        let nesso = ESP32C6_NESSO.mmio_reserved();
        assert_eq!(
            nesso,
            (1 << 3)
                | (1 << 8)
                | (1 << 10)
                | (0b11 << 12)
                | (0b1 << 14)
                | (0x1FF << 15)
                | (0x7F << 24)
        );
        assert_eq!(
            m.check_write(gpio + 0x08, 1 << 18, 0, nesso),
            Err(HalError::AccessDenied),
            "OUT_W1TS of the Nesso's grounded GPIO18"
        );
        assert_eq!(m.check_write(gpio + 0x08, 1 << 6, 0, nesso), Ok(()));
        // A read-modify-write of OUT keeps the reserved bits: allowed.
        let current = (1 << 12) | (1 << 25);
        assert_eq!(
            m.check_write(gpio + 0x04, current | 4, current, res),
            Ok(())
        );
        assert_eq!(
            m.check_write(gpio + 0x04, 4, current, res),
            Err(HalError::AccessDenied)
        );
        assert!(m.needs_current(gpio + 0x04) && m.needs_current(gpio + 0x20));
        assert!(!m.needs_current(gpio + 0x08));
        // FUNCn_OUT_SEL_CFG and IO_MUX per pin.
        assert_eq!(m.check(gpio + 0x554 + 4 * 2, W, res), Ok(()));
        assert_eq!(
            m.check(gpio + 0x554 + 4 * 13, W, res),
            Err(HalError::AccessDenied)
        );
        assert_eq!(m.check(gpio + 0x554 + 4 * 13, R, res), Ok(()));
        assert_eq!(
            m.check(gpio + 0x554 + 4 * 31, R, res),
            Err(HalError::BadAddress)
        );
        let io_mux = 0x6009_0000;
        assert_eq!(m.check(io_mux + 0x04 + 4 * 3, W, res), Ok(()));
        assert_eq!(
            m.check(io_mux + 0x04 + 4 * 29, W, res),
            Err(HalError::AccessDenied)
        );
        assert_eq!(m.check(io_mux, R, res), Err(HalError::BadAddress));
        // The pin interrupt registers are the firmware's.
        assert_eq!(m.check(gpio + 0x74, R, res), Err(HalError::BadAddress));
        // LEDC channels and timers, not its interrupts or clock.
        let ledc = 0x6000_7000;
        for off in [0x00, 0x10, 0x74, 0xA0, 0xBC] {
            assert_eq!(m.check(ledc + off, W, res), Ok(()), "{off:#x}");
        }
        for off in [0x78, 0xC0, 0xC8, 0xD0, 0x1F0] {
            assert_eq!(
                m.check(ledc + off, R, res),
                Err(HalError::BadAddress),
                "{off:#x}"
            );
        }
        // SYSTIMER unit 0.
        let st = 0x6000_A000;
        assert_eq!(m.check(st + 0x04, W, res), Ok(()));
        assert_eq!(m.check(st + 0x04, R, res), Err(HalError::AccessDenied));
        assert_eq!(m.check(st + 0x40, R, res), Ok(()));
        assert_eq!(m.check(st + 0x44, R, res), Ok(()));
        assert_eq!(m.check(st + 0x48, R, res), Err(HalError::BadAddress));
        assert_eq!(
            m.check(st + 0x1C, W, res),
            Err(HalError::BadAddress),
            "an alarm"
        );
        // Misaligned and unknown.
        assert_eq!(m.check(gpio + 0x05, R, res), Err(HalError::Misaligned));
        // The MMU (SPI0), USB_SERIAL_JTAG, UART0, ASSIST_DEBUG, LP_WDT.
        for addr in [
            0x6000_2000,
            0x6000_F000,
            0x6000_0000,
            0x600C_2000,
            0x600B_1C00,
        ] {
            assert_eq!(
                m.check(addr, R, res),
                Err(HalError::BadAddress),
                "{addr:#x}"
            );
        }
    }

    /// `FUNCy_IN_SEL_CFG` is per signal: no signal is writable in M9, and
    /// with one listed, the pad field must name a free pin.
    #[test]
    fn in_sel_is_by_signal() {
        let res = ESP32C3_QEMU.mmio_reserved();
        let gpio = 0x6000_4000;
        // UART0 RX is signal 6 on the C3: a program must not re-route it.
        let uart0_rx = gpio + 0x154 + 4 * 6;
        assert_eq!(ESP32C3.check(uart0_rx, R, res), Ok(()));
        assert_eq!(ESP32C3.check(uart0_rx, W, res), Err(HalError::AccessDenied));
        let m = MmioMap {
            in_signals: &[45],
            ..ESP32C3
        };
        let sig = gpio + 0x154 + 4 * 45;
        assert_eq!(m.check_write(sig, 0x40 | 3, 0, res), Ok(()));
        assert_eq!(
            m.check_write(sig, 0x40 | 20, 0, res),
            Err(HalError::AccessDenied),
            "the console's RX pad"
        );
        assert_eq!(
            m.check_write(sig, 0x1F, 0, res),
            Err(HalError::AccessDenied)
        );
        assert_eq!(
            m.check_write(uart0_rx, 3, 0, res),
            Err(HalError::AccessDenied)
        );
    }

    #[test]
    fn the_c3_table() {
        let m = &ESP32C3;
        let res = ESP32C3_RUST.mmio_reserved();
        assert_eq!(res, (0b11_1111 << 12) | (0b11 << 18));
        assert_eq!(m.check(0x6000_4000 + 0x3C, R, res), Ok(()));
        assert_eq!(m.check(0x6000_4000 + 0x554 + 4 * 21, W, res), Ok(()));
        assert_eq!(
            m.check(0x6000_4000 + 0x554 + 4 * 22, R, res),
            Err(HalError::BadAddress)
        );
        assert_eq!(m.check(0x6000_9000 + 0x04 + 4 * 7, W, res), Ok(()));
        assert_eq!(
            m.check(0x6000_9000 + 0x04 + 4 * 18, W, res),
            Err(HalError::AccessDenied)
        );
        assert_eq!(m.check(0x6001_9000 + 0xA0, W, res), Ok(()));
        assert_eq!(m.check(0x6002_3000 + 0x40, R, res), Ok(()));
        // The C6's GPIO base is nothing on the C3, and the MMU table and
        // SYSTEM are refused.
        for addr in [0x6009_1000, 0x600C_5000, 0x600C_0000, 0x6004_3000] {
            assert_eq!(
                m.check(addr, R, res),
                Err(HalError::BadAddress),
                "{addr:#x}"
            );
        }
        assert_eq!(m.chip, "esp32c3");
        assert_eq!(ESP32C6.chip, "esp32c6");
    }

    #[test]
    fn the_s3_table() {
        let m = &ESP32S3;
        assert_eq!(m.chip, "esp32s3");
        let res = ESP32S3_DEVKITC.mmio_reserved();
        // USB 19, 20; flash 26-32; PSRAM 33-37; the WS2812 on 38; GPIO
        // 22-25 do not exist; GPIO45 is refused as an output.
        let want = (0b11u64 << 19)
            | (0b111_1111 << 26)
            | (0b1_1111 << 33)
            | (1 << 38)
            | (0b1111 << 22)
            | (1 << 45);
        assert_eq!(res, want);
        let gpio = 0x6000_4000;
        assert_eq!(m.check(gpio + 0x3C, R, res), Ok(()));
        assert_eq!(m.check(gpio + 0x40, R, res), Ok(()), "IN1");
        assert_eq!(m.check(gpio + 0x40, W, res), Err(HalError::AccessDenied));
        // The second bank: bit n is GPIO 32 + n.
        assert_eq!(m.check_write(gpio + 0x14, 1 << (39 - 32), 0, res), Ok(()));
        assert_eq!(
            m.check_write(gpio + 0x14, 1 << (35 - 32), 0, res),
            Err(HalError::AccessDenied),
            "OUT1_W1TS of a PSRAM pin"
        );
        assert_eq!(
            m.check_write(gpio + 0x30, 1 << (45 - 32), 0, res),
            Err(HalError::AccessDenied),
            "ENABLE1_W1TS of GPIO45"
        );
        assert_eq!(m.check(gpio + 0x18, R, res), Err(HalError::AccessDenied));
        let current = 1 << (33 - 32);
        assert_eq!(
            m.check_write(gpio + 0x10, current | 0x80, current, res),
            Ok(())
        );
        assert_eq!(
            m.check_write(gpio + 0x10, 0x80, current, res),
            Err(HalError::AccessDenied)
        );
        assert!(m.needs_current(gpio + 0x10) && m.needs_current(gpio + 0x2C));
        // The first bank as on the C3, with the S3's pins.
        assert_eq!(m.check_write(gpio + 0x08, 1 << 4, 0, res), Ok(()));
        assert_eq!(
            m.check_write(gpio + 0x08, 1 << 19, 0, res),
            Err(HalError::AccessDenied)
        );
        // 256 input signals, 49 output selectors and pads.
        assert_eq!(m.check(gpio + 0x154 + 4 * 255, R, res), Ok(()));
        assert_eq!(m.check(gpio + 0x554 + 4 * 48, W, res), Ok(()));
        assert_eq!(
            m.check(gpio + 0x554 + 4 * 49, R, res),
            Err(HalError::BadAddress)
        );
        assert_eq!(
            m.check(gpio + 0x554 + 4 * 23, W, res),
            Err(HalError::AccessDenied),
            "GPIO23 does not exist"
        );
        let io_mux = 0x6000_9000;
        assert_eq!(m.check(io_mux + 0x04 + 4 * 4, W, res), Ok(()));
        assert_eq!(
            m.check(io_mux + 0x04 + 4 * 35, W, res),
            Err(HalError::AccessDenied)
        );
        // Eight LEDC channels.
        let ledc = 0x6001_9000;
        for off in [0x00, 0x74, 0x9C, 0xA0, 0xBC] {
            assert_eq!(m.check(ledc + off, W, res), Ok(()), "{off:#x}");
        }
        assert_eq!(m.check(ledc + 0xC0, R, res), Err(HalError::BadAddress));
        assert_eq!(m.check(0x6002_3000 + 0x44, R, res), Ok(()));
        // USB_SERIAL_JTAG, ASSIST_DEBUG, EXTMEM, SYSTEM, UART0, MMU table.
        for addr in [
            0x6003_8000,
            0x600C_E000,
            0x600C_4000,
            0x600C_0000,
            0x6000_0000,
            0x600C_5000,
        ] {
            assert_eq!(
                m.check(addr, R, res),
                Err(HalError::BadAddress),
                "{addr:#x}"
            );
        }
        // The PaperS3's board pins (the panel's bus) are refused too.
        let p = ESP32S3_PAPERS3.mmio_reserved();
        assert_eq!(
            m.check_write(gpio + 0x08, 1 << 6, 0, p),
            Err(HalError::AccessDenied)
        );
        assert_eq!(m.check_write(gpio + 0x08, 1 << 1, 0, p), Ok(()));
        // The Nano's 32.768 kHz crystal (GPIO15, 16) too; its D2 (GPIO5)
        // and D13 (GPIO48, `OUT1` bit 16) are not.
        let n = ESP32S3_NANO.mmio_reserved();
        assert_eq!(
            m.check_write(gpio + 0x08, 1 << 15, 0, n),
            Err(HalError::AccessDenied)
        );
        assert_eq!(m.check_write(gpio + 0x08, 1 << 5, 0, n), Ok(()));
        assert_eq!(n & (1 << 48), 0);
    }
}
