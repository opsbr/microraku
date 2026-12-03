//! The simulated MMIO register map.

use std::collections::BTreeMap;

use hal::HalError;

/// What a simulated register allows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Reads and writes.
    ReadWrite,
    /// Reads only; writes fail with [`HalError::AccessDenied`].
    ReadOnly,
    /// Writes only; reads fail with [`HalError::AccessDenied`].
    WriteOnly,
}

/// Plain 32-bit registers at fixed addresses. Unmapped addresses fail with
/// [`HalError::BadAddress`].
///
/// The SIO block (see [`sio`]) is not stored here: [`FakeHal`](crate::FakeHal)
/// computes it from the simulated pins.
///
/// ```
/// use hal_fake::{Access, MmioMap};
/// let mut map = MmioMap::new();
/// map.define(0x4000_0000, Access::ReadWrite, 0);
/// map.write(0x4000_0000, 7).unwrap();
/// assert_eq!(map.read(0x4000_0000), Ok(7));
/// ```
#[derive(Clone, Debug, Default)]
pub struct MmioMap {
    regs: BTreeMap<u32, (u32, Access)>,
}

impl MmioMap {
    /// An empty map.
    pub fn new() -> Self {
        MmioMap::default()
    }

    /// Maps a register at `addr` (replacing any previous definition).
    ///
    /// # Panics
    /// If `addr` is not 4-byte aligned.
    pub fn define(&mut self, addr: u32, access: Access, initial: u32) {
        assert!(
            addr.is_multiple_of(4),
            "MMIO register {addr:#x} is not 4-byte aligned"
        );
        self.regs.insert(addr, (initial, access));
    }

    /// Maps `count` consecutive registers starting at `base`.
    pub fn define_block(&mut self, base: u32, count: u32, access: Access, initial: u32) {
        for i in 0..count {
            self.define(base + 4 * i, access, initial);
        }
    }

    /// `true` if `addr` is mapped.
    pub fn contains(&self, addr: u32) -> bool {
        self.regs.contains_key(&addr)
    }

    /// The value at `addr` regardless of access rights (for test assertions).
    pub fn peek(&self, addr: u32) -> Option<u32> {
        self.regs.get(&addr).map(|r| r.0)
    }

    /// Sets the value at `addr` regardless of access rights, as hardware would.
    /// Maps a read-write register if `addr` is unmapped.
    pub fn poke(&mut self, addr: u32, value: u32) {
        self.regs
            .entry(addr)
            .and_modify(|r| r.0 = value)
            .or_insert((value, Access::ReadWrite));
    }

    /// A VM-side read.
    pub fn read(&self, addr: u32) -> Result<u32, HalError> {
        match self.regs.get(&addr) {
            None => Err(HalError::BadAddress),
            Some((_, Access::WriteOnly)) => Err(HalError::AccessDenied),
            Some((v, _)) => Ok(*v),
        }
    }

    /// A VM-side write.
    pub fn write(&mut self, addr: u32, value: u32) -> Result<(), HalError> {
        match self.regs.get_mut(&addr) {
            None => Err(HalError::BadAddress),
            Some((_, Access::ReadOnly)) => Err(HalError::AccessDenied),
            Some((v, _)) => {
                *v = value;
                Ok(())
            }
        }
    }
}

/// The simulated RP2350 SIO block (single-cycle IO) at `0xD000_0000`.
///
/// `GPIO_IN`/`GPIO_HI_IN` show the pad levels of pins 0–31 / 32–47;
/// `GPIO_OUT`/`GPIO_HI_OUT` are the output latches, and writing them
/// (directly or through the `SET`/`CLR`/`XOR` aliases) drives the simulated
/// output pins, which shows up in the pin-write log. `GPIO_OE` is the
/// output enable of pins 0–31: a set bit makes the pin an output, a clear
/// one an input (the pad then shows the external level or its pull).
///
/// Access follows the Pico 2's MMIO allow-list (`rp2_logic::mmio::RP2350`):
/// other registers of the block are `AccessDenied`. With more than 30 pins
/// (an RP2350B-like fake) the `GPIO_HI_OUT` registers are writable too; on
/// the Pico 2 they drive the QSPI flash pins and are denied.
pub mod sio {
    /// Base address.
    pub const BASE: u32 = 0xD000_0000;
    /// Core number (always 0 in the fake). Read-only.
    pub const CPUID: u32 = BASE;
    /// Input levels of GPIO 0–31. Read-only.
    pub const GPIO_IN: u32 = BASE + 0x004;
    /// Input levels of GPIO 32–47 (bits 0–15). Read-only.
    pub const GPIO_HI_IN: u32 = BASE + 0x008;
    /// Output latch of GPIO 0–31. Read-write.
    pub const GPIO_OUT: u32 = BASE + 0x010;
    /// Output latch of GPIO 32–47. Read-write.
    pub const GPIO_HI_OUT: u32 = BASE + 0x014;
    /// Atomic set alias of `GPIO_OUT`. Write-only.
    pub const GPIO_OUT_SET: u32 = BASE + 0x018;
    /// Atomic set alias of `GPIO_HI_OUT`. Write-only.
    pub const GPIO_HI_OUT_SET: u32 = BASE + 0x01C;
    /// Atomic clear alias of `GPIO_OUT`. Write-only.
    pub const GPIO_OUT_CLR: u32 = BASE + 0x020;
    /// Atomic clear alias of `GPIO_HI_OUT`. Write-only.
    pub const GPIO_HI_OUT_CLR: u32 = BASE + 0x024;
    /// Atomic XOR alias of `GPIO_OUT`. Write-only.
    pub const GPIO_OUT_XOR: u32 = BASE + 0x028;
    /// Atomic XOR alias of `GPIO_HI_OUT`. Write-only.
    pub const GPIO_HI_OUT_XOR: u32 = BASE + 0x02C;
    /// Output enable of GPIO 0–31. Read-write.
    pub const GPIO_OE: u32 = BASE + 0x030;
    /// Atomic set alias of `GPIO_OE`. Write-only.
    pub const GPIO_OE_SET: u32 = BASE + 0x038;
    /// Atomic clear alias of `GPIO_OE`. Write-only.
    pub const GPIO_OE_CLR: u32 = BASE + 0x040;
    /// Atomic XOR alias of `GPIO_OE`. Write-only.
    pub const GPIO_OE_XOR: u32 = BASE + 0x048;
}

/// The simulated `IO_BANK0` block: per GPIO `n` (0–29) a read-only
/// `GPIOn_STATUS` at `8n` (bit 17 `INFROMPAD`: the pad level; bits 9
/// `OUTTOPAD` and 13 `OETOPAD`: the latch and output enable while `FUNCSEL`
/// is SIO) and a
/// read-write `GPIOn_CTRL` at `8n + 4` (`FUNCSEL` in bits 0–4, reset
/// `0x1F`; configuring a pin through the HAL selects SIO, 5). `INTR0..3`
/// read as 0. Writes also go through the atomic aliases (XOR `+0x1000`,
/// SET `+0x2000`, CLR `+0x3000`).
pub mod io_bank0 {
    /// Base address.
    pub const BASE: u32 = 0x4002_8000;
    /// `GPIOn_STATUS` of GPIO `n`.
    pub const fn status(n: u32) -> u32 {
        BASE + 8 * n
    }
    /// `GPIOn_CTRL` of GPIO `n`.
    pub const fn ctrl(n: u32) -> u32 {
        BASE + 8 * n + 4
    }
    /// `FUNCSEL` value of SIO.
    pub const FUNCSEL_SIO: u32 = 5;
    /// `FUNCSEL` reset value (no function).
    pub const FUNCSEL_NULL: u32 = 0x1F;
    /// `GPIOn_CTRL.IRQOVER` (bits 28-29): never set through MMIO, since
    /// forcing a pin's interrupt would stall the board's firmware.
    pub const CTRL_IRQOVER: u32 = 0b11 << 28;
    /// `GPIOn_STATUS` bit: the level coming from the pad.
    pub const STATUS_INFROMPAD: u32 = 1 << 17;
    /// `GPIOn_STATUS` bit: the output level going to the pad (SIO's latch
    /// while `FUNCSEL` is SIO).
    pub const STATUS_OUTTOPAD: u32 = 1 << 9;
    /// `GPIOn_STATUS` bit: the output enable going to the pad.
    pub const STATUS_OETOPAD: u32 = 1 << 13;
}

/// The simulated `PADS_BANK0` block: `VOLTAGE_SELECT` (read-only 0, 3.3 V)
/// and per GPIO `n` (0–29) the read-write pad control `GPIOn` at `4 + 4n`,
/// with atomic aliases. Its pull bits drive an input pin's level: `PUE`
/// alone pulls it high, `PDE` alone low (a listened pin then sees an
/// edge), both or neither keep the level.
pub mod pads_bank0 {
    /// Base address.
    pub const BASE: u32 = 0x4003_8000;
    /// `GPIOn` pad control of GPIO `n`.
    pub const fn gpio(n: u32) -> u32 {
        BASE + 4 + 4 * n
    }
    /// Pull-up enable.
    pub const PUE: u32 = 1 << 3;
    /// Pull-down enable.
    pub const PDE: u32 = 1 << 2;
    /// Input enable.
    pub const IE: u32 = 1 << 6;
    /// Output disable.
    pub const OD: u32 = 1 << 7;
    /// Pad isolation (RP2350; set at reset).
    pub const ISO: u32 = 1 << 8;
    /// Reset value: `ISO`, 4 mA drive, pull-down, Schmitt trigger.
    pub const RESET: u32 = 0x116;
}

/// The simulated `TIMER0` raw count: `TIMERAWH`/`TIMERAWL` read the fake's
/// virtual microseconds.
pub mod timer0 {
    /// Base address.
    pub const BASE: u32 = 0x400B_0000;
    /// High word of the raw count. Read-only.
    pub const TIMERAWH: u32 = BASE + 0x24;
    /// Low word of the raw count. Read-only.
    pub const TIMERAWL: u32 = BASE + 0x28;
}

/// An atomic access to an output latch, OE or APB register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutOp {
    Assign,
    Set,
    Clear,
    Xor,
}

impl OutOp {
    pub(crate) fn apply(self, old: u32, v: u32) -> u32 {
        match self {
            OutOp::Assign => v,
            OutOp::Set => old | v,
            OutOp::Clear => old & !v,
            OutOp::Xor => old ^ v,
        }
    }
}

/// The decoded meaning of an address in the simulated RP2350 blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reg {
    CpuId,
    /// Input levels of a bank (0 = GPIO 0–31, 1 = GPIO 32–47).
    In(u16),
    /// Output latch access of a bank.
    Out(u16, OutOp),
    /// Output enable of bank 0.
    Oe(OutOp),
    IoStatus(usize),
    IoCtrl(usize, OutOp),
    IoIntr,
    PadsVoltage,
    Pad(usize, OutOp),
    /// The raw timer: high word when true.
    TimerRaw(bool),
    /// Inside a simulated block, but not accessible.
    Denied,
}

impl Reg {
    /// Whether the register can be read / written (the Pico allow-list).
    pub(crate) fn readable(self) -> bool {
        matches!(
            self,
            Reg::CpuId
                | Reg::In(_)
                | Reg::Out(_, OutOp::Assign)
                | Reg::Oe(OutOp::Assign)
                | Reg::IoStatus(_)
                | Reg::IoCtrl(_, OutOp::Assign)
                | Reg::IoIntr
                | Reg::PadsVoltage
                | Reg::Pad(_, OutOp::Assign)
                | Reg::TimerRaw(_)
        )
    }

    pub(crate) fn writable(self) -> bool {
        matches!(
            self,
            Reg::Out(..) | Reg::Oe(_) | Reg::IoCtrl(..) | Reg::Pad(..)
        )
    }

    /// Whether a write of `value` is refused for its value, as on the Pico
    /// (`rp2_logic::mmio`): setting `GPIOn_CTRL.IRQOVER` through the
    /// register or its XOR/SET alias.
    pub(crate) fn value_denied(self, value: u32) -> bool {
        matches!(self, Reg::IoCtrl(_, op) if op != OutOp::Clear)
            && value & io_bank0::CTRL_IRQOVER != 0
    }
}

/// GPIOs with `IO_BANK0`/`PADS_BANK0` registers (the RP2350A's bank 0).
pub(crate) const BANK0_PINS: usize = 30;

/// Decodes an address of the simulated blocks (`None` outside them);
/// `pins` is the fake's pin count (more than 30 enables the bank-1 output
/// registers, as on an RP2350B).
pub(crate) fn decode(addr: u32, pins: usize) -> Option<Reg> {
    let in_block = |base: u32, len: u32| addr.wrapping_sub(base) < len;
    let alias = |off: u32| -> Option<(u32, OutOp)> {
        let op = match off / 0x1000 {
            0 => OutOp::Assign,
            1 => OutOp::Xor,
            2 => OutOp::Set,
            3 => OutOp::Clear,
            _ => return None,
        };
        Some((off % 0x1000, op))
    };
    if in_block(sio::BASE, 0x1000) {
        let hi = pins > BANK0_PINS;
        return Some(match addr {
            sio::CPUID => Reg::CpuId,
            sio::GPIO_IN => Reg::In(0),
            sio::GPIO_HI_IN => Reg::In(1),
            sio::GPIO_OUT => Reg::Out(0, OutOp::Assign),
            sio::GPIO_OUT_SET => Reg::Out(0, OutOp::Set),
            sio::GPIO_OUT_CLR => Reg::Out(0, OutOp::Clear),
            sio::GPIO_OUT_XOR => Reg::Out(0, OutOp::Xor),
            sio::GPIO_HI_OUT if hi => Reg::Out(1, OutOp::Assign),
            sio::GPIO_HI_OUT_SET if hi => Reg::Out(1, OutOp::Set),
            sio::GPIO_HI_OUT_CLR if hi => Reg::Out(1, OutOp::Clear),
            sio::GPIO_HI_OUT_XOR if hi => Reg::Out(1, OutOp::Xor),
            sio::GPIO_OE => Reg::Oe(OutOp::Assign),
            sio::GPIO_OE_SET => Reg::Oe(OutOp::Set),
            sio::GPIO_OE_CLR => Reg::Oe(OutOp::Clear),
            sio::GPIO_OE_XOR => Reg::Oe(OutOp::Xor),
            _ => Reg::Denied,
        });
    }
    if in_block(io_bank0::BASE, 0x4000) {
        let (off, op) = alias(addr - io_bank0::BASE)?;
        let n = (off / 8) as usize;
        return Some(if n < BANK0_PINS && off % 8 == 4 {
            Reg::IoCtrl(n, op)
        } else if n < BANK0_PINS && op == OutOp::Assign {
            Reg::IoStatus(n)
        } else if (0x230..=0x23C).contains(&off) && op == OutOp::Assign {
            Reg::IoIntr
        } else {
            Reg::Denied
        });
    }
    if in_block(pads_bank0::BASE, 0x4000) {
        let (off, op) = alias(addr - pads_bank0::BASE)?;
        return Some(if off == 0 && op == OutOp::Assign {
            Reg::PadsVoltage
        } else if (4..4 + 4 * BANK0_PINS as u32).contains(&off) {
            Reg::Pad((off as usize - 4) / 4, op)
        } else {
            Reg::Denied
        });
    }
    if in_block(timer0::BASE, 0x4000) {
        return Some(match addr {
            timer0::TIMERAWH => Reg::TimerRaw(true),
            timer0::TIMERAWL => Reg::TimerRaw(false),
            _ => Reg::Denied,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_rules() {
        let mut m = MmioMap::new();
        m.define(0x10, Access::ReadWrite, 1);
        m.define(0x14, Access::ReadOnly, 2);
        m.define(0x18, Access::WriteOnly, 3);
        assert_eq!(m.read(0x10), Ok(1));
        assert_eq!(m.read(0x14), Ok(2));
        assert_eq!(m.read(0x18), Err(HalError::AccessDenied));
        assert_eq!(m.write(0x14, 9), Err(HalError::AccessDenied));
        assert_eq!(m.write(0x18, 9), Ok(()));
        assert_eq!(m.peek(0x18), Some(9));
        assert_eq!(m.read(0x1C), Err(HalError::BadAddress));
        assert_eq!(m.write(0x1C, 0), Err(HalError::BadAddress));
    }

    #[test]
    fn poke_bypasses_access_and_maps() {
        let mut m = MmioMap::new();
        m.define(0x20, Access::ReadOnly, 0);
        m.poke(0x20, 5);
        assert_eq!(m.read(0x20), Ok(5));
        assert!(!m.contains(0x24));
        m.poke(0x24, 6);
        assert_eq!(m.read(0x24), Ok(6));
        assert_eq!(m.write(0x24, 7), Ok(()));
    }

    #[test]
    fn define_block_maps_consecutive_words() {
        let mut m = MmioMap::new();
        m.define_block(0x100, 3, Access::ReadWrite, 0xAA);
        assert_eq!(m.peek(0x108), Some(0xAA));
        assert!(!m.contains(0x10C));
    }

    #[test]
    #[should_panic(expected = "not 4-byte aligned")]
    fn misaligned_define_panics() {
        MmioMap::new().define(0x2, Access::ReadWrite, 0);
    }

    #[test]
    fn rp2350_decoding_follows_the_pico_allow_list() {
        assert_eq!(decode(0xD000_0000, 30), Some(Reg::CpuId));
        assert_eq!(decode(0xD000_0004, 30), Some(Reg::In(0)));
        // GPIO_HI_OUT: denied on the Pico 2 (QSPI pins), an RP2350B has it.
        assert_eq!(decode(0xD000_002C, 30), Some(Reg::Denied));
        assert_eq!(decode(0xD000_002C, 48), Some(Reg::Out(1, OutOp::Xor)));
        assert_eq!(decode(0xD000_0030, 30), Some(Reg::Oe(OutOp::Assign)));
        assert_eq!(decode(0xD000_0048, 30), Some(Reg::Oe(OutOp::Xor)));
        assert_eq!(decode(0xD000_0100, 30), Some(Reg::Denied));
        assert_eq!(
            decode(io_bank0::ctrl(29), 30),
            Some(Reg::IoCtrl(29, OutOp::Assign))
        );
        assert_eq!(decode(io_bank0::ctrl(30), 30), Some(Reg::Denied));
        assert_eq!(decode(io_bank0::status(3), 30), Some(Reg::IoStatus(3)));
        assert_eq!(decode(io_bank0::status(3) + 0x2000, 30), Some(Reg::Denied));
        assert_eq!(
            decode(io_bank0::ctrl(2) + 0x3000, 30),
            Some(Reg::IoCtrl(2, OutOp::Clear))
        );
        assert_eq!(decode(io_bank0::BASE + 0x230, 30), Some(Reg::IoIntr));
        assert_eq!(decode(pads_bank0::BASE, 30), Some(Reg::PadsVoltage));
        assert_eq!(
            decode(pads_bank0::gpio(2) + 0x2000, 30),
            Some(Reg::Pad(2, OutOp::Set))
        );
        assert_eq!(decode(pads_bank0::gpio(30), 30), Some(Reg::Denied));
        assert_eq!(decode(timer0::TIMERAWL, 30), Some(Reg::TimerRaw(false)));
        assert_eq!(decode(timer0::BASE, 30), Some(Reg::Denied));
        assert_eq!(decode(0x4000_0000, 30), None);
        assert_eq!(decode(io_bank0::BASE + 0x4000, 30), None);
        for r in [Reg::Out(0, OutOp::Set), Reg::Pad(0, OutOp::Xor)] {
            assert!(r.writable() && !r.readable());
        }
        assert!(!Reg::Denied.readable() && !Reg::Denied.writable());
    }
}
