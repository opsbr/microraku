//! The MMIO allow-list of the Pico 2: which 32-bit registers Raku code may
//! read or write through `hal::Mmio` (for `repr('MMIO')`, ADR 0005: "boards
//! check an allow-list and return `BadAddress` instead of faulting"; ADR
//! 0011 for the language side).
//!
//! Only registers that cannot hang the bus, break the firmware or harm the
//! chip are listed, all on bank 0's 30 GPIOs of the RP2350A. Sections are
//! those of the RP2350 datasheet (register lists at the end of each):
//!
//! | Block (datasheet) | Base | Registers | Access |
//! | --- | --- | --- | --- |
//! | SIO (§3.1 "SIO") | `0xD000_0000` | `CPUID`, `GPIO_IN`, `GPIO_HI_IN` | read |
//! | | | `GPIO_OUT`, `GPIO_OE` | read, write |
//! | | | `GPIO_OUT_SET/CLR/XOR`, `GPIO_OE_SET/CLR/XOR` | write |
//! | `IO_BANK0` (§9 "GPIO", "List of registers") | `0x4002_8000` | `GPIOn_STATUS` (n < 30), `INTR0..3` | read |
//! | | | `GPIOn_CTRL` (n < 30) | read, write, atomic XOR/SET/CLR aliases (§2.1.3 "Atomic register access") write; never `IRQOVER` (below) |
//! | `PADS_BANK0` (§9 "GPIO", "List of registers") | `0x4003_8000` | `VOLTAGE_SELECT` | read |
//! | | | `GPIOn` (n < 30) | read, write; atomic aliases write |
//! | `TIMER0` (§12.8 "System timers") | `0x400B_0000` | `TIMERAWH`, `TIMERAWL` | read |
//! | `PWM` (§12.5 "PWM") | `0x400A_8000` | `CHn_CSR/DIV/CTR/CC/TOP` (n < 12), `EN` | read, write; atomic aliases write |
//!
//! Why each is safe: SIO and pad writes only change GPIO levels,
//! directions, pulls and drive of bank 0, which the program owns (the
//! firmware's own pins, USB and the QSPI flash, are not in bank 0); a
//! `GPIOn_CTRL` write routes a bank-0 pin to another function, and the
//! next `Pin.new` of that pin routes it back to SIO (`PinIo::claim`). The
//! raw timer reads have no side effect (unlike `TIMELR`, which latches
//! `TIMEHR`). The firmware never uses PWM, so its slices are free: a slice
//! with `GPIOn_CTRL` `FUNCSEL` = 4 (PWM) on its pin is a stimulus that runs
//! with the CPU asleep (ADR 0011 section 7).
//!
//! Left out on purpose: the `GPIO_HI_*` output registers (bank 1 holds the
//! QSPI flash pins: driving them stops XIP and so the firmware), SIO
//! spinlocks (reading one claims it; the critical-section implementation
//! uses spinlock 31), the inter-core FIFOs, the interrupt enables, forces
//! and status of `IO_BANK0` and `PWM` (the firmware's edge interrupts own
//! the GPIO ones; an enabled PWM interrupt nobody handles would fire
//! forever), `VOLTAGE_SELECT` writes (1.8 V pads on a 3.3 V supply can be
//! damaged), the timer's alarms (Embassy's time driver owns them) and its
//! latching `TIMELR`/`TIMEHR`, and every other block (`PADS_QSPI`,
//! `IO_QSPI`, clocks, resets, ...): `BadAddress`.
//!
//! One rule looks at the value: a write of `GPIOn_CTRL` (or its XOR/SET
//! alias) that sets `IRQOVER` (bits 28-29) is `AccessDenied`. Forcing a
//! pin's interrupt high bypasses `INTE`, so the GPIO interrupt would fire
//! again as soon as it returned and the firmware would never run its main
//! loop again (the watchdog would reset the board after 8 s).

use hal::HalError;

/// SIO (single-cycle I/O), core-local GPIO access.
pub const SIO_BASE: u32 = 0xD000_0000;
/// `IO_BANK0`: GPIO function select, status and interrupts.
pub const IO_BANK0_BASE: u32 = 0x4002_8000;
/// `PADS_BANK0`: pad electrical control.
pub const PADS_BANK0_BASE: u32 = 0x4003_8000;
/// `TIMER0`: the 64-bit microsecond timer (Embassy's time base).
pub const TIMER0_BASE: u32 = 0x400B_0000;
/// `PWM`: 12 slices of two channels; the firmware uses none.
pub const PWM_BASE: u32 = 0x400A_8000;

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

/// PWM slices: 12 of `CSR`, `DIV`, `CTR`, `CC`, `TOP` (5 words each, from
/// 0), then `EN` at `0xF0`; `INTR` and the `IRQ0/1_INTE/INTF/INTS` after
/// it are not listed.
const PWM_SLICES: u32 = 12;

fn pwm(off: u32) -> Allowed {
    match off {
        o if o < 0x14 * PWM_SLICES => Allowed::ReadWrite,
        0xF0 => Allowed::ReadWrite,
        _ => Allowed::None,
    }
}

/// `IO_BANK0` `GPIOn_CTRL.IRQOVER`.
const IRQOVER: u32 = 0b11 << 28;

/// Whether the write of `value` to `addr` (which [`check`] admitted) is
/// refused for its value: a `GPIOn_CTRL` write or XOR/SET alias that sets
/// `IRQOVER` (see the module docs). The CLR alias only clears bits.
fn value_denied(addr: u32, value: u32) -> bool {
    let off = addr.wrapping_sub(IO_BANK0_BASE);
    off < ALIAS_END - ALIAS_XOR
        && off % ALIAS_XOR < 8 * PINS
        && off % 8 == 4
        && value & IRQOVER != 0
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
    } else if in_block(PWM_BASE, ALIAS_END) {
        with_aliases(addr - PWM_BASE, pwm)
    } else {
        return Err(HalError::BadAddress);
    };
    if allowed.permits(access) {
        Ok(())
    } else {
        Err(HalError::AccessDenied)
    }
}

/// [`check`] for writing `value` to `addr`, plus the one rule on values
/// (`IRQOVER`, see the module docs): `AccessDenied` for such a write.
pub fn check_write(addr: u32, value: u32) -> Result<(), HalError> {
    check(addr, Access::Write)?;
    if value_denied(addr, value) {
        Err(HalError::AccessDenied)
    } else {
        Ok(())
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
        // PADS_QSPI and IO_QSPI (the flash pins) are other blocks.
        assert_eq!(check(0x4004_0004, R), Err(HalError::BadAddress));
        assert_eq!(check(0x4003_0004, W), Err(HalError::BadAddress));
    }

    #[test]
    fn pwm_slices_but_not_their_interrupts() {
        let ch = |n: u32, reg: u32| PWM_BASE + 0x14 * n + reg;
        for reg in [0x0, 0x4, 0x8, 0xC, 0x10] {
            assert_eq!(check(ch(1, reg), R), Ok(()));
            assert_eq!(check(ch(1, reg), W), Ok(()));
            assert_eq!(check(ch(11, reg) + 0x2000, W), Ok(())); // SET alias
        }
        assert_eq!(check(PWM_BASE + 0xF0, W), Ok(())); // EN
        assert_eq!(check(PWM_BASE + 0x1000 + 0xF0, W), Ok(()));
        // INTR, IRQ0_INTE/INTF/INTS, IRQ1_*: not listed.
        for off in (0xF4..=0x10C).step_by(4) {
            assert_eq!(check(PWM_BASE + off, W), Err(HalError::AccessDenied));
            assert_eq!(
                check(PWM_BASE + 0x2000 + off, W),
                Err(HalError::AccessDenied)
            );
        }
        assert_eq!(check(PWM_BASE + 0xF4, R), Err(HalError::AccessDenied));
        assert_eq!(check(ch(1, 0) + 0x3000, R), Err(HalError::AccessDenied));
        assert_eq!(check(PWM_BASE + 0x4000, R), Err(HalError::BadAddress));
    }

    #[test]
    fn irqover_is_never_set() {
        let ctrl2 = IO_BANK0_BASE + 8 * 2 + 4;
        assert_eq!(check_write(ctrl2, 4), Ok(())); // FUNCSEL = PWM
        assert_eq!(check_write(ctrl2, 0x3 << 12), Ok(())); // OUTOVER
        for v in [1 << 28, 2 << 28, 3 << 28, 0xFFFF_FFFF] {
            assert_eq!(check_write(ctrl2, v), Err(HalError::AccessDenied));
            assert_eq!(check_write(ctrl2 + 0x1000, v), Err(HalError::AccessDenied)); // XOR
            assert_eq!(check_write(ctrl2 + 0x2000, v), Err(HalError::AccessDenied)); // SET
            assert_eq!(check_write(ctrl2 + 0x3000, v), Ok(())); // CLR only clears
        }
        // Other registers' bits 28-29 are theirs.
        assert_eq!(
            check_write(IO_BANK0_BASE + 8 * 2, 1 << 28),
            Err(HalError::AccessDenied)
        ); // STATUS: read-only anyway
        assert_eq!(check_write(0xD000_0010, 3 << 28), Ok(())); // GPIO_OUT
        assert_eq!(check_write(PADS_BANK0_BASE + 4, 3 << 28), Ok(()));
        assert_eq!(check_write(PWM_BASE + 4, 3 << 28), Ok(()));
        assert_eq!(check_write(0xD000_0005, 0), Err(HalError::Misaligned));
        assert_eq!(check_write(0x5000_0000, 0), Err(HalError::BadAddress));
    }
}
