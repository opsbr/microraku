//! The RP2350 registers of the simulated board (ADR 0011): decoding and
//! access rules, the same as `hal-fake`'s (`crates/hal-fake/src/mmio.rs`),
//! which follow the Pico 2's MMIO allow-list (`rp2350_logic::mmio`).
//! The host produced the expected output of every program, so the two
//! simulations must agree register for register; `t/spec/mmio.raku`
//! checks they do (`tools/run-qemu` compares the output and pin writes).
//!
//! | Block | Base | Registers | Access |
//! | --- | --- | --- | --- |
//! | SIO | `0xD000_0000` | `CPUID`, `GPIO_IN`, `GPIO_HI_IN` | read |
//! | | | `GPIO_OUT`, `GPIO_OE` | read, write |
//! | | | `GPIO_OUT_SET/CLR/XOR`, `GPIO_OE_SET/CLR/XOR` | write |
//! | `IO_BANK0` | `0x4002_8000` | `GPIOn_STATUS` (n < 30), `INTR0..3` | read |
//! | | | `GPIOn_CTRL` (n < 30) | read, write; atomic aliases write |
//! | `PADS_BANK0` | `0x4003_8000` | `VOLTAGE_SELECT` | read |
//! | | | `GPIOn` (n < 30) | read, write; atomic aliases write |
//! | `TIMER0` | `0x400B_0000` | `TIMERAWH`, `TIMERAWL` | read |
//!
//! Other registers of these blocks are `AccessDenied`, everything else
//! `BadAddress`.

/// SIO base.
pub const SIO: u32 = 0xD000_0000;
/// `IO_BANK0` base.
pub const IO_BANK0: u32 = 0x4002_8000;
/// `PADS_BANK0` base.
pub const PADS_BANK0: u32 = 0x4003_8000;
/// `TIMER0` base.
pub const TIMER0: u32 = 0x400B_0000;

/// `PADS_BANK0` `GPIOn` reset value: `ISO`, 4 mA, pull-down, Schmitt.
pub const PAD_RESET: u32 = 0x116;
/// Pad pull-up enable.
pub const PAD_PUE: u32 = 1 << 3;
/// Pad pull-down enable.
pub const PAD_PDE: u32 = 1 << 2;
/// Pad input enable.
pub const PAD_IE: u32 = 1 << 6;
/// Pad output disable.
pub const PAD_OD: u32 = 1 << 7;
/// Pad isolation.
pub const PAD_ISO: u32 = 1 << 8;
/// `FUNCSEL` reset value.
pub const FUNCSEL_NULL: u32 = 0x1F;
/// `FUNCSEL` of SIO.
pub const FUNCSEL_SIO: u32 = 5;
/// `GPIOn_CTRL.IRQOVER`: never set through MMIO (as on the Pico).
pub const CTRL_IRQOVER: u32 = 0b11 << 28;
/// `GPIOn_STATUS` bit `INFROMPAD`.
pub const STATUS_INFROMPAD: u32 = 1 << 17;
/// `GPIOn_STATUS` bit `OUTTOPAD` (the SIO latch while SIO is selected).
pub const STATUS_OUTTOPAD: u32 = 1 << 9;
/// `GPIOn_STATUS` bit `OETOPAD` (the SIO output enable, likewise).
pub const STATUS_OETOPAD: u32 = 1 << 13;

/// GPIOs with `IO_BANK0`/`PADS_BANK0` registers.
pub const BANK0_PINS: usize = 30;

/// An atomic access: plain, or through the SET/CLR/XOR aliases.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OutOp {
    Assign,
    Set,
    Clear,
    Xor,
}

impl OutOp {
    pub fn apply(self, old: u32, v: u32) -> u32 {
        match self {
            OutOp::Assign => v,
            OutOp::Set => old | v,
            OutOp::Clear => old & !v,
            OutOp::Xor => old ^ v,
        }
    }
}

/// A decoded register.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Reg {
    CpuId,
    /// `GPIO_IN` (bank 0) or `GPIO_HI_IN` (bank 1, no pins here).
    In(u8),
    Out(OutOp),
    Oe(OutOp),
    IoStatus(usize),
    IoCtrl(usize, OutOp),
    IoIntr,
    PadsVoltage,
    Pad(usize, OutOp),
    TimerRaw(bool),
    Denied,
}

impl Reg {
    pub fn readable(self) -> bool {
        matches!(
            self,
            Reg::CpuId
                | Reg::In(_)
                | Reg::Out(OutOp::Assign)
                | Reg::Oe(OutOp::Assign)
                | Reg::IoStatus(_)
                | Reg::IoCtrl(_, OutOp::Assign)
                | Reg::IoIntr
                | Reg::PadsVoltage
                | Reg::Pad(_, OutOp::Assign)
                | Reg::TimerRaw(_)
        )
    }

    pub fn writable(self) -> bool {
        matches!(
            self,
            Reg::Out(_) | Reg::Oe(_) | Reg::IoCtrl(..) | Reg::Pad(..)
        )
    }

    /// A write refused for its value, as on the Pico (`rp2350_logic::mmio`):
    /// setting `GPIOn_CTRL.IRQOVER` through the register or its XOR/SET
    /// alias.
    pub fn value_denied(self, value: u32) -> bool {
        matches!(self, Reg::IoCtrl(_, op) if op != OutOp::Clear) && value & CTRL_IRQOVER != 0
    }
}

/// Decodes `addr` (4-byte aligned); `None` outside the simulated blocks.
pub fn decode(addr: u32) -> Option<Reg> {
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
    if in_block(SIO, 0x1000) {
        return Some(match addr - SIO {
            0x000 => Reg::CpuId,
            0x004 => Reg::In(0),
            0x008 => Reg::In(1),
            0x010 => Reg::Out(OutOp::Assign),
            0x018 => Reg::Out(OutOp::Set),
            0x020 => Reg::Out(OutOp::Clear),
            0x028 => Reg::Out(OutOp::Xor),
            0x030 => Reg::Oe(OutOp::Assign),
            0x038 => Reg::Oe(OutOp::Set),
            0x040 => Reg::Oe(OutOp::Clear),
            0x048 => Reg::Oe(OutOp::Xor),
            _ => Reg::Denied,
        });
    }
    if in_block(IO_BANK0, 0x4000) {
        let (off, op) = alias(addr - IO_BANK0)?;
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
    if in_block(PADS_BANK0, 0x4000) {
        let (off, op) = alias(addr - PADS_BANK0)?;
        return Some(if off == 0 && op == OutOp::Assign {
            Reg::PadsVoltage
        } else if (4..4 + 4 * BANK0_PINS as u32).contains(&off) {
            Reg::Pad((off as usize - 4) / 4, op)
        } else {
            Reg::Denied
        });
    }
    if in_block(TIMER0, 0x4000) {
        return Some(match addr - TIMER0 {
            0x24 => Reg::TimerRaw(true),
            0x28 => Reg::TimerRaw(false),
            _ => Reg::Denied,
        });
    }
    None
}
