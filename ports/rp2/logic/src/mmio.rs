//! The MMIO allow-lists of the rp2 boards: which 32-bit registers Raku code
//! may read or write through `hal::Mmio` (for `repr('MMIO')`, ADR 0005:
//! "boards check an allow-list and return `BadAddress` instead of
//! faulting"; ADR 0011 for the language side).
//!
//! One rule engine ([`MmioMap::check`], [`MmioMap::check_write`]) and one
//! table per chip ([`RP2350`], [`RP2040`], ADR 0014 D1): both are values,
//! so the host tests check both tables in one run; the firmware uses its
//! board's chip's.
//!
//! Only registers that cannot hang the bus, break the firmware or harm the
//! chip are listed, all on bank 0's 30 GPIOs. Sections are those of the
//! RP2350 datasheet (register lists at the end of each):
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
//! The RP2040 (RP2040 datasheet, §2.3.1 "SIO", §2.19 "GPIO", §4.5 "PWM",
//! §4.6 "Timer"; offsets checked against rp-pac 7.0.0) has the same blocks
//! at other addresses, and its SIO has no `GPIO_HI_OUT*` registers between
//! the bank-0 ones, so the same register is at another offset there:
//!
//! | Block | Base | Registers | Access |
//! | --- | --- | --- | --- |
//! | SIO | `0xD000_0000` | `CPUID` `0x000`, `GPIO_IN` `0x004`, `GPIO_HI_IN` `0x008` | read |
//! | | | `GPIO_OUT` `0x010`, `GPIO_OE` `0x020` | read, write |
//! | | | `GPIO_OUT_SET/CLR/XOR` `0x014`-`0x01C`, `GPIO_OE_SET/CLR/XOR` `0x024`-`0x02C` | write |
//! | `IO_BANK0` | `0x4001_4000` | `GPIOn_STATUS`, `GPIOn_CTRL` (n < 30) as above; `INTR0..3` at `0x0F0` | as above |
//! | `PADS_BANK0` | `0x4001_C000` | as above | as above |
//! | `TIMER` | `0x4005_4000` | `TIMERAWH`, `TIMERAWL` | read |
//! | `PWM` | `0x4005_0000` | `CHn_*` (n < 8), `EN` at `0x0A0` | as above |
//!
//! An RP2350 program run on an RP2040 writes other registers than it
//! means (`0x018` is `GPIO_OUT_SET` on one and `GPIO_OUT_CLR` on the
//! other) without a refusal: both maps allow those offsets. ADR 0014 D7
//! guards that with `?mmio` and `Board::chip()`.
//!
//! Why each is safe: SIO and pad writes only change GPIO levels,
//! directions, pulls and drive of bank 0, which the program owns (the
//! firmware's own pins, USB and the QSPI flash, are not in bank 0; on a
//! board with peripherals on bank-0 pins, the Nano RP2040 Connect's Wi-Fi
//! module, IMU and microphone, MMIO reaches those too: boards/nano-rp2040/README.md lists
//! the pins to leave alone); a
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

/// Offset of the atomic XOR alias of an APB register; SET is `+0x2000`,
/// CLR `+0x3000` (both datasheets, "Atomic register access").
const ALIAS_XOR: u32 = 0x1000;
/// One past the CLR alias.
const ALIAS_END: u32 = 0x4000;

/// GPIOs whose registers are listed (bank 0 on both chips).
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

/// One chip's allow-list: where its blocks are, and the SIO offsets.
pub struct MmioMap {
    /// The chip's name as `Board::chip()` reports it.
    pub chip: &'static str,
    /// SIO (single-cycle I/O), core-local GPIO access.
    pub sio: u32,
    /// `IO_BANK0`: GPIO function select, status and interrupts.
    pub io_bank0: u32,
    /// `PADS_BANK0`: pad electrical control.
    pub pads_bank0: u32,
    /// The 64-bit microsecond timer (Embassy's time base): `TIMER0` on the
    /// RP2350, `TIMER` on the RP2040.
    pub timer: u32,
    /// `PWM`; the firmware uses none of its slices.
    pub pwm: u32,
    /// PWM slices (`CSR`, `DIV`, `CTR`, `CC`, `TOP`: 5 words each, from
    /// 0), then `EN`; `INTR` and the interrupt enables after it are not
    /// listed.
    pub pwm_slices: u32,
    /// Offset of `INTR0` in `IO_BANK0` (`INTR0..3`: raw edge latches of
    /// GPIO 0..31).
    intr: u32,
    /// The SIO registers by offset.
    sio_regs: fn(u32) -> Allowed,
}

/// The RP2350 (Pico 2): the RP2350 datasheet's addresses.
pub const RP2350: MmioMap = MmioMap {
    chip: "rp2350",
    sio: 0xD000_0000,
    io_bank0: 0x4002_8000,
    pads_bank0: 0x4003_8000,
    timer: 0x400B_0000,
    pwm: 0x400A_8000,
    pwm_slices: 12,
    intr: 0x230,
    sio_regs: sio_rp2350,
};

/// The RP2040 (Pico): the RP2040 datasheet's addresses.
pub const RP2040: MmioMap = MmioMap {
    chip: "rp2040",
    sio: 0xD000_0000,
    io_bank0: 0x4001_4000,
    pads_bank0: 0x4001_C000,
    timer: 0x4005_4000,
    pwm: 0x4005_0000,
    pwm_slices: 8,
    intr: 0x0F0,
    sio_regs: sio_rp2040,
};

/// RP2350 SIO: the `GPIO_HI_*` registers sit between the bank-0 ones
/// (`GPIO_OUT` `0x010`, `GPIO_HI_OUT` `0x014`, `GPIO_OUT_SET` `0x018`, ...).
fn sio_rp2350(off: u32) -> Allowed {
    match off {
        0x000 | 0x004 | 0x008 => Allowed::Read,
        0x010 | 0x030 => Allowed::ReadWrite,
        0x018 | 0x020 | 0x028 | 0x038 | 0x040 | 0x048 => Allowed::Write,
        _ => Allowed::None,
    }
}

/// RP2040 SIO: `GPIO_OUT` `0x010` and its SET/CLR/XOR at `0x014`-`0x01C`,
/// `GPIO_OE` `0x020` and its aliases at `0x024`-`0x02C`; `GPIO_HI_OUT`
/// (`0x030`, the QSPI pins) and everything after it are not listed.
fn sio_rp2040(off: u32) -> Allowed {
    match off {
        0x000 | 0x004 | 0x008 => Allowed::Read,
        0x010 | 0x020 => Allowed::ReadWrite,
        0x014 | 0x018 | 0x01C | 0x024 | 0x028 | 0x02C => Allowed::Write,
        _ => Allowed::None,
    }
}

/// `IO_BANK0` `GPIOn_CTRL.IRQOVER` (the same bits on both chips).
const IRQOVER: u32 = 0b11 << 28;

impl MmioMap {
    /// `IO_BANK0` register at `off` (below the atomic aliases).
    fn io_bank0_regs(&self, off: u32) -> Allowed {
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
            o if o >= self.intr && o <= self.intr + 0xC && o % 4 == 0 => Allowed::Read,
            _ => Allowed::None,
        }
    }

    /// `PWM` register at `off` (below the atomic aliases).
    fn pwm_regs(&self, off: u32) -> Allowed {
        let en = 0x14 * self.pwm_slices;
        if off <= en {
            Allowed::ReadWrite
        } else {
            Allowed::None
        }
    }

    /// Checks a 32-bit access: `Misaligned` for an address not on a 4-byte
    /// boundary, `BadAddress` outside the listed blocks, `AccessDenied`
    /// for a register of a listed block that is not listed (or not for
    /// this access).
    pub fn check(&self, addr: u32, access: Access) -> Result<(), HalError> {
        if !addr.is_multiple_of(4) {
            return Err(HalError::Misaligned);
        }
        let in_block = |base: u32, len: u32| addr.wrapping_sub(base) < len;
        let allowed = if in_block(self.sio, 0x1000) {
            (self.sio_regs)(addr - self.sio)
        } else if in_block(self.io_bank0, ALIAS_END) {
            with_aliases(addr - self.io_bank0, |o| self.io_bank0_regs(o))
        } else if in_block(self.pads_bank0, ALIAS_END) {
            with_aliases(addr - self.pads_bank0, pads_bank0)
        } else if in_block(self.timer, ALIAS_END) {
            timer(addr - self.timer)
        } else if in_block(self.pwm, ALIAS_END) {
            with_aliases(addr - self.pwm, |o| self.pwm_regs(o))
        } else {
            return Err(HalError::BadAddress);
        };
        if allowed.permits(access) {
            Ok(())
        } else {
            Err(HalError::AccessDenied)
        }
    }

    /// [`check`](Self::check) for writing `value` to `addr`, plus the one
    /// rule on values (`IRQOVER`, see the module docs): `AccessDenied` for
    /// such a write.
    pub fn check_write(&self, addr: u32, value: u32) -> Result<(), HalError> {
        self.check(addr, Access::Write)?;
        if self.value_denied(addr, value) {
            Err(HalError::AccessDenied)
        } else {
            Ok(())
        }
    }

    /// Whether the write of `value` to `addr` (which [`check`](Self::check)
    /// admitted) is refused for its value: a `GPIOn_CTRL` write or XOR/SET
    /// alias that sets `IRQOVER` (see the module docs). The CLR alias only
    /// clears bits.
    fn value_denied(&self, addr: u32, value: u32) -> bool {
        let off = addr.wrapping_sub(self.io_bank0);
        off < ALIAS_END - ALIAS_XOR
            && off % ALIAS_XOR < 8 * PINS
            && off % 8 == 4
            && value & IRQOVER != 0
    }
}

/// `PADS_BANK0` register at `off` (below the atomic aliases): the same
/// layout on both chips for GPIO 0..29.
fn pads_bank0(off: u32) -> Allowed {
    match off {
        0 => Allowed::Read,
        o if (4..4 + 4 * PINS).contains(&o) => Allowed::ReadWrite,
        _ => Allowed::None,
    }
}

/// The timer's raw count (`TIMERAWH`, `TIMERAWL`): the same offsets on
/// both chips.
fn timer(off: u32) -> Allowed {
    match off {
        0x24 | 0x28 => Allowed::Read,
        _ => Allowed::None,
    }
}

/// An APB block with atomic aliases: the plain register map for reads and
/// writes; the aliases only write, and only registers writable directly.
fn with_aliases(off: u32, regs: impl Fn(u32) -> Allowed) -> Allowed {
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

#[cfg(test)]
mod tests {
    use super::Access::{Read as R, Write as W};
    use super::*;

    #[test]
    fn sio_gpio_registers() {
        assert_eq!(RP2350.check(0xD000_0004, R), Ok(())); // GPIO_IN
        assert_eq!(RP2350.check(0xD000_0004, W), Err(HalError::AccessDenied));
        assert_eq!(RP2350.check(0xD000_0010, W), Ok(())); // GPIO_OUT
        assert_eq!(RP2350.check(0xD000_0018, W), Ok(())); // GPIO_OUT_SET
        assert_eq!(RP2350.check(0xD000_0018, R), Err(HalError::AccessDenied));
        assert_eq!(RP2350.check(0xD000_0048, W), Ok(())); // GPIO_OE_XOR
                                                          // GPIO_HI_OUT (QSPI pins), spinlocks, FIFO.
        assert_eq!(RP2350.check(0xD000_0014, W), Err(HalError::AccessDenied));
        assert_eq!(RP2350.check(0xD000_0100, R), Err(HalError::AccessDenied));
        assert_eq!(RP2350.check(0xD000_0050, R), Err(HalError::AccessDenied));
    }

    #[test]
    fn io_bank0_ctrl_status_and_aliases() {
        assert_eq!(RP2350.check(RP2350.io_bank0, R), Ok(())); // GPIO0_STATUS
        assert_eq!(
            RP2350.check(RP2350.io_bank0, W),
            Err(HalError::AccessDenied)
        );
        assert_eq!(RP2350.check(RP2350.io_bank0 + 4, W), Ok(())); // GPIO0_CTRL
        assert_eq!(RP2350.check(RP2350.io_bank0 + 8 * 29 + 4, W), Ok(())); // GPIO29_CTRL
        assert_eq!(
            RP2350.check(RP2350.io_bank0 + 8 * 30 + 4, W),
            Err(HalError::AccessDenied)
        );
        assert_eq!(RP2350.check(RP2350.io_bank0 + 0x2000 + 4, W), Ok(())); // SET alias
        assert_eq!(
            RP2350.check(RP2350.io_bank0 + 0x3000 + 4, R),
            Err(HalError::AccessDenied)
        );
        assert_eq!(
            RP2350.check(RP2350.io_bank0 + 0x1000, W),
            Err(HalError::AccessDenied)
        );
        assert_eq!(RP2350.check(RP2350.io_bank0 + 0x230, R), Ok(())); // INTR0
        assert_eq!(
            RP2350.check(RP2350.io_bank0 + 0x230, W),
            Err(HalError::AccessDenied)
        );
        assert_eq!(
            RP2350.check(RP2350.io_bank0 + 0x248, W),
            Err(HalError::AccessDenied)
        );
        // PROC0_INTE0
    }

    #[test]
    fn pads_and_timer() {
        assert_eq!(RP2350.check(RP2350.pads_bank0, R), Ok(()));
        assert_eq!(
            RP2350.check(RP2350.pads_bank0, W),
            Err(HalError::AccessDenied)
        );
        assert_eq!(RP2350.check(RP2350.pads_bank0 + 4 * 26, W), Ok(())); // GPIO25
        assert_eq!(
            RP2350.check(RP2350.pads_bank0 + 4 * 31, W),
            Err(HalError::AccessDenied)
        ); // GPIO30
        assert_eq!(RP2350.check(RP2350.pads_bank0 + 0x3000 + 4, W), Ok(()));
        assert_eq!(RP2350.check(RP2350.timer + 0x28, R), Ok(()));
        assert_eq!(
            RP2350.check(RP2350.timer + 0x10, W),
            Err(HalError::AccessDenied)
        ); // ALARM0
        assert_eq!(
            RP2350.check(RP2350.timer + 0x0C, R),
            Err(HalError::AccessDenied)
        ); // TIMELR
    }

    #[test]
    fn alignment_and_unmapped() {
        assert_eq!(RP2350.check(0xD000_0005, R), Err(HalError::Misaligned));
        assert_eq!(RP2350.check(0x2000_0000, R), Err(HalError::BadAddress));
        assert_eq!(RP2350.check(0x1000_0000, R), Err(HalError::BadAddress));
        assert_eq!(
            RP2350.check(RP2350.io_bank0 + 0x4000, R),
            Err(HalError::BadAddress)
        );
        assert_eq!(RP2350.check(0xFFFF_FFFC, W), Err(HalError::BadAddress));
        // PADS_QSPI and IO_QSPI (the flash pins) are other blocks.
        assert_eq!(RP2350.check(0x4004_0004, R), Err(HalError::BadAddress));
        assert_eq!(RP2350.check(0x4003_0004, W), Err(HalError::BadAddress));
    }

    #[test]
    fn pwm_slices_but_not_their_interrupts() {
        let ch = |n: u32, reg: u32| RP2350.pwm + 0x14 * n + reg;
        for reg in [0x0, 0x4, 0x8, 0xC, 0x10] {
            assert_eq!(RP2350.check(ch(1, reg), R), Ok(()));
            assert_eq!(RP2350.check(ch(1, reg), W), Ok(()));
            assert_eq!(RP2350.check(ch(11, reg) + 0x2000, W), Ok(())); // SET alias
        }
        assert_eq!(RP2350.check(RP2350.pwm + 0xF0, W), Ok(())); // EN
        assert_eq!(RP2350.check(RP2350.pwm + 0x1000 + 0xF0, W), Ok(()));
        // INTR, IRQ0_INTE/INTF/INTS, IRQ1_*: not listed.
        for off in (0xF4..=0x10C).step_by(4) {
            assert_eq!(
                RP2350.check(RP2350.pwm + off, W),
                Err(HalError::AccessDenied)
            );
            assert_eq!(
                RP2350.check(RP2350.pwm + 0x2000 + off, W),
                Err(HalError::AccessDenied)
            );
        }
        assert_eq!(
            RP2350.check(RP2350.pwm + 0xF4, R),
            Err(HalError::AccessDenied)
        );
        assert_eq!(
            RP2350.check(ch(1, 0) + 0x3000, R),
            Err(HalError::AccessDenied)
        );
        assert_eq!(
            RP2350.check(RP2350.pwm + 0x4000, R),
            Err(HalError::BadAddress)
        );
    }

    #[test]
    fn irqover_is_never_set() {
        let ctrl2 = RP2350.io_bank0 + 8 * 2 + 4;
        assert_eq!(RP2350.check_write(ctrl2, 4), Ok(())); // FUNCSEL = PWM
        assert_eq!(RP2350.check_write(ctrl2, 0x3 << 12), Ok(())); // OUTOVER
        for v in [1 << 28, 2 << 28, 3 << 28, 0xFFFF_FFFF] {
            assert_eq!(RP2350.check_write(ctrl2, v), Err(HalError::AccessDenied));
            assert_eq!(
                RP2350.check_write(ctrl2 + 0x1000, v),
                Err(HalError::AccessDenied)
            ); // XOR
            assert_eq!(
                RP2350.check_write(ctrl2 + 0x2000, v),
                Err(HalError::AccessDenied)
            ); // SET
            assert_eq!(RP2350.check_write(ctrl2 + 0x3000, v), Ok(())); // CLR only clears
        }
        // Other registers' bits 28-29 are theirs.
        assert_eq!(
            RP2350.check_write(RP2350.io_bank0 + 8 * 2, 1 << 28),
            Err(HalError::AccessDenied)
        ); // STATUS: read-only anyway
        assert_eq!(RP2350.check_write(0xD000_0010, 3 << 28), Ok(())); // GPIO_OUT
        assert_eq!(RP2350.check_write(RP2350.pads_bank0 + 4, 3 << 28), Ok(()));
        assert_eq!(RP2350.check_write(RP2350.pwm + 4, 3 << 28), Ok(()));
        assert_eq!(
            RP2350.check_write(0xD000_0005, 0),
            Err(HalError::Misaligned)
        );
        assert_eq!(
            RP2350.check_write(0x5000_0000, 0),
            Err(HalError::BadAddress)
        );
    }

    #[test]
    fn rp2040_sio_offsets_differ_from_the_rp2350s() {
        let m = RP2040;
        assert_eq!(m.check(0xD000_0004, R), Ok(())); // GPIO_IN
        assert_eq!(m.check(0xD000_0010, W), Ok(())); // GPIO_OUT
        assert_eq!(m.check(0xD000_0010, R), Ok(()));
        for off in [0x014, 0x018, 0x01C, 0x024, 0x028, 0x02C] {
            // GPIO_OUT_SET/CLR/XOR, GPIO_OE_SET/CLR/XOR: write only.
            assert_eq!(m.check(0xD000_0000 + off, W), Ok(()), "{off:#x}");
            assert_eq!(m.check(0xD000_0000 + off, R), Err(HalError::AccessDenied));
        }
        assert_eq!(m.check(0xD000_0020, W), Ok(())); // GPIO_OE
                                                     // GPIO_HI_OUT (the QSPI pins), the FIFO, the divider, spinlocks.
        for off in [0x030, 0x034, 0x050, 0x060, 0x100] {
            assert_eq!(m.check(0xD000_0000 + off, W), Err(HalError::AccessDenied));
        }
        // The RP2350's GPIO_OE (0x030) is the RP2040's GPIO_HI_OUT; its
        // GPIO_OUT_SET (0x018) is the RP2040's GPIO_OUT_CLR: allowed on
        // both, with different meanings (ADR 0014 D1).
        assert_eq!(RP2350.check(0xD000_0030, W), Ok(()));
        assert_eq!(RP2350.check(0xD000_0014, W), Err(HalError::AccessDenied));
    }

    #[test]
    fn rp2040_blocks() {
        let m = RP2040;
        let io = 0x4001_4000;
        assert_eq!(m.check(io, R), Ok(())); // GPIO0_STATUS
        assert_eq!(m.check(io + 4, W), Ok(())); // GPIO0_CTRL
        assert_eq!(m.check(io + 8 * 29 + 4, W), Ok(())); // GPIO29_CTRL
                                                         // INTR0 follows GPIO29_CTRL directly on the RP2040 (0x0F0).
        assert_eq!(m.check(io + 8 * 30, W), Err(HalError::AccessDenied));
        for n in 0..4 {
            assert_eq!(m.check(io + 0xF0 + 4 * n, R), Ok(())); // INTR0..3
            assert_eq!(m.check(io + 0xF0 + 4 * n, W), Err(HalError::AccessDenied));
        }
        assert_eq!(m.check(io + 0x100, R), Err(HalError::AccessDenied)); // PROC0_INTE0
        assert_eq!(m.check(io + 0x2000 + 4, W), Ok(())); // SET alias
        let pads = 0x4001_C000;
        assert_eq!(m.check(pads, R), Ok(())); // VOLTAGE_SELECT
        assert_eq!(m.check(pads, W), Err(HalError::AccessDenied));
        assert_eq!(m.check(pads + 4 * 26, W), Ok(())); // GPIO25
        assert_eq!(m.check(pads + 4 * 31, W), Err(HalError::AccessDenied)); // SWCLK
        let timer = 0x4005_4000;
        assert_eq!(m.check(timer + 0x24, R), Ok(())); // TIMERAWH
        assert_eq!(m.check(timer + 0x28, R), Ok(())); // TIMERAWL
        assert_eq!(m.check(timer + 0x0C, R), Err(HalError::AccessDenied)); // TIMELR
        assert_eq!(m.check(timer + 0x10, W), Err(HalError::AccessDenied)); // ALARM0
        let pwm = 0x4005_0000;
        assert_eq!(m.check(pwm + 0x14 * 7 + 0x10, W), Ok(())); // CH7_TOP
        assert_eq!(m.check(pwm + 0xA0, W), Ok(())); // EN
        assert_eq!(m.check(pwm + 0xA4, W), Err(HalError::AccessDenied)); // INTR
        assert_eq!(m.check(pwm + 0x2000 + 0xA0, W), Ok(()));
        // The RP2350's blocks are not the RP2040's, and vice versa.
        assert_eq!(m.check(RP2350.io_bank0, R), Err(HalError::BadAddress));
        assert_eq!(m.check(RP2350.timer + 0x28, R), Err(HalError::BadAddress));
        assert_eq!(RP2350.check(io, R), Err(HalError::BadAddress));
        assert_eq!(RP2350.check(pwm, R), Err(HalError::BadAddress));
    }

    #[test]
    fn rp2040_irqover_is_never_set() {
        let ctrl2 = 0x4001_4000 + 8 * 2 + 4;
        assert_eq!(RP2040.check_write(ctrl2, 4), Ok(())); // FUNCSEL = PWM
        for v in [1 << 28, 3 << 28] {
            assert_eq!(RP2040.check_write(ctrl2, v), Err(HalError::AccessDenied));
            assert_eq!(
                RP2040.check_write(ctrl2 + 0x2000, v),
                Err(HalError::AccessDenied)
            );
            assert_eq!(RP2040.check_write(ctrl2 + 0x3000, v), Ok(()));
        }
    }

    #[test]
    fn chip_names() {
        assert_eq!(RP2350.chip, "rp2350");
        assert_eq!(RP2040.chip, "rp2040");
    }
}
