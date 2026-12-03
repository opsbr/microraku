//! The MMIO allow-list of the Pico 2: which 32-bit registers Raku code may
//! read or write through `hal::Mmio` (for `repr('MMIO')`, ADR 0005: "boards
//! check an allow-list and return `BadAddress` instead of faulting").
//!
//! Only registers that cannot hang the bus, break the firmware or harm the
//! chip are listed, all on bank 0's 30 GPIOs of the RP2350A:
//!
//! | Block | Base | Registers | Access |
//! | --- | --- | --- | --- |
//! | SIO | `0xD000_0000` | `CPUID`, `GPIO_IN`, `GPIO_HI_IN` | read |
//! | | | `GPIO_OUT`, `GPIO_OE` | read, write |
//! | | | `GPIO_OUT_SET/CLR/XOR`, `GPIO_OE_SET/CLR/XOR` | write |
//! | `IO_BANK0` | `0x4002_8000` | `GPIOn_STATUS` (n < 30), `INTR0..3` | read |
//! | | | `GPIOn_CTRL` (n < 30) | read, write; atomic XOR/SET/CLR aliases write |
//! | `PADS_BANK0` | `0x4003_8000` | `VOLTAGE_SELECT` | read |
//! | | | `GPIOn` (n < 30) | read, write; atomic aliases write |
//! | `TIMER0` | `0x400B_0000` | `TIMERAWH`, `TIMERAWL` | read |
//!
//! Left out on purpose: the `GPIO_HI_*` output registers (bank 1 holds the
//! QSPI flash pins: driving them stops XIP and so the firmware), SIO
//! spinlocks (reading one claims it; the critical-section implementation
//! uses spinlock 31), the inter-core FIFOs, the interrupt enables of
//! `IO_BANK0` (the firmware's edge interrupts own them), `VOLTAGE_SELECT`
//! writes (1.8 V pads on a 3.3 V supply can be damaged), the timer's alarms
//! (Embassy's time driver owns them) and its latching `TIMELR`/`TIMEHR`.

use hal::HalError;

/// SIO (single-cycle I/O), core-local GPIO access.
pub const SIO_BASE: u32 = 0xD000_0000;
/// `IO_BANK0`: GPIO function select, status and interrupts.
pub const IO_BANK0_BASE: u32 = 0x4002_8000;
/// `PADS_BANK0`: pad electrical control.
pub const PADS_BANK0_BASE: u32 = 0x4003_8000;
/// `TIMER0`: the 64-bit microsecond timer (Embassy's time base).
pub const TIMER0_BASE: u32 = 0x400B_0000;

/// Offset of the atomic XOR alias of an APB register; SET is `+0x2000`,
/// CLR `+0x3000` (RP2350 datasheet, "Atomic register access").
const ALIAS_XOR: u32 = 0x1000;
/// One past the CLR alias.
const ALIAS_END: u32 = 0x4000;

/// GPIOs whose registers are listed.
const PINS: u32 = 30;

/// How Raku code wants to access a register.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Access {
    /// `mmio_read32`.
    Read,
    /// `mmio_write32`.
    Write,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Allowed {
    None,
    Read,
    Write,
    ReadWrite,
}

impl Allowed {
    fn permits(self, a: Access) -> bool {
        matches!(
            (self, a),
            (Allowed::ReadWrite, _)
                | (Allowed::Read, Access::Read)
                | (Allowed::Write, Access::Write)
        )
    }
}

fn sio(off: u32) -> Allowed {
    match off {
        0x000 | 0x004 | 0x008 => Allowed::Read,
        0x010 | 0x030 => Allowed::ReadWrite,
        0x018 | 0x020 | 0x028 | 0x038 | 0x040 | 0x048 => Allowed::Write,
        _ => Allowed::None,
    }
}

/// `IO_BANK0` register at `off` (below the atomic aliases).
fn io_bank0(off: u32) -> Allowed {
    match off {
        // GPIOn_STATUS at 8n, GPIOn_CTRL at 8n + 4.
        o if o < 8 * PINS => {
            if o % 8 == 0 {
                Allowed::Read
            } else {
                Allowed::ReadWrite
            }
        }
        // INTR0..INTR3: raw interrupt (edge latch) status of GPIO 0..31.
        0x230..=0x23C => Allowed::Read,
        _ => Allowed::None,
    }
}

/// `PADS_BANK0` register at `off` (below the atomic aliases).
fn pads_bank0(off: u32) -> Allowed {
    match off {
        0 => Allowed::Read,
        o if (4..4 + 4 * PINS).contains(&o) => Allowed::ReadWrite,
        _ => Allowed::None,
    }
}

fn timer0(off: u32) -> Allowed {
    match off {
        0x24 | 0x28 => Allowed::Read,
        _ => Allowed::None,
    }
}

/// An APB block with atomic aliases: the plain register map for reads and
/// writes; the aliases only write, and only registers writable directly.
fn with_aliases(off: u32, regs: fn(u32) -> Allowed) -> Allowed {
    if off < ALIAS_XOR {
        regs(off)
    } else if off < ALIAS_END {
        match regs(off % ALIAS_XOR) {
            Allowed::ReadWrite | Allowed::Write => Allowed::Write,
            _ => Allowed::None,
        }
    } else {
        Allowed::None
    }
}

/// Checks a 32-bit access: `Misaligned` for an address not on a 4-byte
/// boundary, `BadAddress` outside the listed blocks, `AccessDenied` for a
/// register of a listed block that is not listed (or not for this
/// access).
pub fn check(addr: u32, access: Access) -> Result<(), HalError> {
    if !addr.is_multiple_of(4) {
        return Err(HalError::Misaligned);
    }
    let in_block = |base: u32, len: u32| addr.wrapping_sub(base) < len;
    let allowed = if in_block(SIO_BASE, 0x1000) {
        sio(addr - SIO_BASE)
    } else if in_block(IO_BANK0_BASE, ALIAS_END) {
        with_aliases(addr - IO_BANK0_BASE, io_bank0)
    } else if in_block(PADS_BANK0_BASE, ALIAS_END) {
        with_aliases(addr - PADS_BANK0_BASE, pads_bank0)
    } else if in_block(TIMER0_BASE, ALIAS_END) {
        timer0(addr - TIMER0_BASE)
    } else {
        return Err(HalError::BadAddress);
    };
    if allowed.permits(access) {
        Ok(())
    } else {
        Err(HalError::AccessDenied)
    }
}

#[cfg(test)]
mod tests {
    use super::Access::{Read as R, Write as W};
    use super::*;

    #[test]
    fn sio_gpio_registers() {
        assert_eq!(check(0xD000_0004, R), Ok(())); // GPIO_IN
        assert_eq!(check(0xD000_0004, W), Err(HalError::AccessDenied));
        assert_eq!(check(0xD000_0010, W), Ok(())); // GPIO_OUT
        assert_eq!(check(0xD000_0018, W), Ok(())); // GPIO_OUT_SET
        assert_eq!(check(0xD000_0018, R), Err(HalError::AccessDenied));
        assert_eq!(check(0xD000_0048, W), Ok(())); // GPIO_OE_XOR
                                                   // GPIO_HI_OUT (QSPI pins), spinlocks, FIFO.
        assert_eq!(check(0xD000_0014, W), Err(HalError::AccessDenied));
        assert_eq!(check(0xD000_0100, R), Err(HalError::AccessDenied));
        assert_eq!(check(0xD000_0050, R), Err(HalError::AccessDenied));
    }

    #[test]
    fn io_bank0_ctrl_status_and_aliases() {
        assert_eq!(check(IO_BANK0_BASE, R), Ok(())); // GPIO0_STATUS
        assert_eq!(check(IO_BANK0_BASE, W), Err(HalError::AccessDenied));
        assert_eq!(check(IO_BANK0_BASE + 4, W), Ok(())); // GPIO0_CTRL
        assert_eq!(check(IO_BANK0_BASE + 8 * 29 + 4, W), Ok(())); // GPIO29_CTRL
        assert_eq!(
            check(IO_BANK0_BASE + 8 * 30 + 4, W),
            Err(HalError::AccessDenied)
        );
        assert_eq!(check(IO_BANK0_BASE + 0x2000 + 4, W), Ok(())); // SET alias
        assert_eq!(
            check(IO_BANK0_BASE + 0x3000 + 4, R),
            Err(HalError::AccessDenied)
        );
        assert_eq!(
            check(IO_BANK0_BASE + 0x1000, W),
            Err(HalError::AccessDenied)
        );
        assert_eq!(check(IO_BANK0_BASE + 0x230, R), Ok(())); // INTR0
        assert_eq!(check(IO_BANK0_BASE + 0x230, W), Err(HalError::AccessDenied));
        assert_eq!(check(IO_BANK0_BASE + 0x248, W), Err(HalError::AccessDenied));
        // PROC0_INTE0
    }

    #[test]
    fn pads_and_timer() {
        assert_eq!(check(PADS_BANK0_BASE, R), Ok(()));
        assert_eq!(check(PADS_BANK0_BASE, W), Err(HalError::AccessDenied));
        assert_eq!(check(PADS_BANK0_BASE + 4 * 26, W), Ok(())); // GPIO25
        assert_eq!(
            check(PADS_BANK0_BASE + 4 * 31, W),
            Err(HalError::AccessDenied)
        ); // GPIO30
        assert_eq!(check(PADS_BANK0_BASE + 0x3000 + 4, W), Ok(()));
        assert_eq!(check(TIMER0_BASE + 0x28, R), Ok(()));
        assert_eq!(check(TIMER0_BASE + 0x10, W), Err(HalError::AccessDenied)); // ALARM0
        assert_eq!(check(TIMER0_BASE + 0x0C, R), Err(HalError::AccessDenied)); // TIMELR
    }

    #[test]
    fn alignment_and_unmapped() {
        assert_eq!(check(0xD000_0005, R), Err(HalError::Misaligned));
        assert_eq!(check(0x2000_0000, R), Err(HalError::BadAddress));
        assert_eq!(check(0x1000_0000, R), Err(HalError::BadAddress));
        assert_eq!(check(IO_BANK0_BASE + 0x4000, R), Err(HalError::BadAddress));
        assert_eq!(check(0xFFFF_FFFC, W), Err(HalError::BadAddress));
    }
}
