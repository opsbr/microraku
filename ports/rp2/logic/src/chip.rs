//! The two chips of the rp2 port as values (ADR 0014 D1): what differs
//! between the RP2040 and the RP2350 that the firmware, its build script
//! and the tools decide from a table rather than from code.
//!
//! Every table here is a `const` value, so one host test run checks both
//! chips; only the firmware crate picks one, through its board's
//! [`crate::boards::BoardDef::chip`].

use crate::mmio::{self, MmioMap};

/// A chip of the rp2 family.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Chip {
    /// RP2040 (Raspberry Pi Pico): two Cortex-M0+ cores (ARMv6-M), 264 KiB
    /// SRAM, external QSPI flash behind a second stage bootloader.
    Rp2040,
    /// RP2350, package A (Raspberry Pi Pico 2): two Cortex-M33 cores
    /// (ARMv8-M Main, single-precision FPU), 520 KiB SRAM.
    Rp2350,
}

impl Chip {
    /// Both chips.
    pub const ALL: [Chip; 2] = [Chip::Rp2040, Chip::Rp2350];

    /// The chip [`name`](Self::name) names.
    pub fn named(name: &str) -> Option<Chip> {
        Chip::ALL.into_iter().find(|c| c.name() == name)
    }

    /// The chip's name as `Board::chip()`, `HELLO` and the requirement
    /// tags (`# requires: chip rp2040`) write it.
    pub const fn name(self) -> &'static str {
        match self {
            Chip::Rp2040 => "rp2040",
            Chip::Rp2350 => "rp2350",
        }
    }

    /// The Rust target the firmware is built for.
    pub const fn target(self) -> &'static str {
        match self {
            Chip::Rp2040 => "thumbv6m-none-eabi",
            Chip::Rp2350 => "thumbv8m.main-none-eabihf",
        }
    }

    /// The firmware's Cargo feature for the chip (each forwards to
    /// embassy-rp's feature of the same name).
    pub const fn feature(self) -> &'static str {
        match self {
            Chip::Rp2040 => "rp2040",
            Chip::Rp2350 => "rp235xa",
        }
    }

    /// The chip as probe-rs names it (`probe-rs download --chip`).
    pub const fn probe_chip(self) -> &'static str {
        match self {
            Chip::Rp2040 => "RP2040",
            Chip::Rp2350 => "RP235x",
        }
    }

    /// The UF2 family ID the boot ROM accepts (pico-sdk `boot/uf2.h`):
    /// `RP2040`, or `RP2350_ARM_S` for a Secure Arm image.
    pub const fn uf2_family(self) -> u32 {
        match self {
            Chip::Rp2040 => 0xE48B_FF56,
            Chip::Rp2350 => 0xE48B_FF59,
        }
    }

    /// The UF2 family's name for `xtask uf2 --family`.
    pub const fn uf2_family_name(self) -> &'static str {
        match self {
            Chip::Rp2040 => "rp2040",
            Chip::Rp2350 => "rp2350-arm-s",
        }
    }

    /// Start of the XIP-mapped flash window (cached).
    pub const fn xip_base(self) -> u32 {
        0x1000_0000
    }

    /// The SRAM the firmware links into: `(base, size)`. The RP2040's
    /// striped SRAM0-3 (256 KiB) and SRAM4/5 (4 KiB each) follow each
    /// other up to `0x2004_2000`; the RP2350's SRAM0-7 (512 KiB) and the
    /// scratch banks SRAM8/9 up to `0x2008_2000`.
    pub const fn ram(self) -> (u32, u32) {
        match self {
            Chip::Rp2040 => (0x2000_0000, (256 + 4 + 4) * 1024),
            Chip::Rp2350 => (0x2000_0000, (512 + 4 + 4) * 1024),
        }
    }

    /// The MMIO allow-list ([`mmio::RP2040`], [`mmio::RP2350`]).
    pub const fn mmio(self) -> &'static MmioMap {
        match self {
            Chip::Rp2040 => &mmio::RP2040,
            Chip::Rp2350 => &mmio::RP2350,
        }
    }

    /// What a watchdog reset resets (`PSM_WDSEL`): every power-on state
    /// machine stage except the ring and crystal oscillators, as the Pico
    /// SDK's `watchdog_reboot` selects (`PSM_WDSEL_BITS & ~(ROSC | XOSC)`).
    /// The RP2040 has 17 stages with `ROSC` and `XOSC` first; the RP2350
    /// 25, with `PROC_COLD` and `OTP` before them.
    pub const fn psm_wdsel(self) -> u32 {
        match self {
            Chip::Rp2040 => 0x0001_FFFF & !(1 << 0 | 1 << 1),
            Chip::Rp2350 => 0x01FF_FFFF & !(1 << 2 | 1 << 3),
        }
    }

    /// The watchdog `LOAD` value for a period of `us` microseconds, or
    /// `None` if the counter (24 bits) cannot hold it. RP2040-E1: the
    /// RP2040's watchdog counts down twice per microsecond tick, so its
    /// `LOAD` is twice the period (embassy-rp's own driver does the same).
    pub const fn watchdog_load(self, us: u32) -> Option<u32> {
        const MAX: u32 = 0x00FF_FFFF;
        let load = match self {
            Chip::Rp2040 => match us.checked_mul(2) {
                Some(l) => l,
                None => return None,
            },
            Chip::Rp2350 => us,
        };
        if load > MAX {
            None
        } else {
            Some(load)
        }
    }

    /// `IO_BANK0` `GPIOn_CTRL.FUNCSEL` for software control (SIO): 5 on
    /// both chips (`SIO_0` on the RP2040, `SIOB_PROC_0` on the RP2350).
    pub const fn funcsel_sio(self) -> u8 {
        5
    }

    /// Whether the pads have an isolation latch (`PADS_BANK0` `ISO`, set at
    /// reset on the RP2350) that claiming a pin must clear.
    pub const fn pad_iso(self) -> bool {
        matches!(self, Chip::Rp2350)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chips_by_name() {
        for c in Chip::ALL {
            assert_eq!(Chip::named(c.name()), Some(c));
        }
        assert_eq!(Chip::named("rp2305"), None);
        assert_eq!(Chip::named("RP2040"), None);
    }

    #[test]
    fn names_and_targets() {
        assert_eq!(Chip::Rp2040.name(), "rp2040");
        assert_eq!(Chip::Rp2350.name(), "rp2350");
        assert_eq!(Chip::Rp2040.target(), "thumbv6m-none-eabi");
        assert_eq!(Chip::Rp2350.target(), "thumbv8m.main-none-eabihf");
        assert_eq!(Chip::Rp2040.feature(), "rp2040");
        assert_eq!(Chip::Rp2350.feature(), "rp235xa");
        assert_eq!(Chip::Rp2040.probe_chip(), "RP2040");
        assert_eq!(Chip::Rp2350.probe_chip(), "RP235x");
        assert_eq!(Chip::Rp2040.mmio().chip, "rp2040");
        assert_eq!(Chip::Rp2350.mmio().chip, "rp2350");
    }

    #[test]
    fn uf2_families() {
        assert_eq!(Chip::Rp2040.uf2_family(), 0xE48B_FF56);
        assert_eq!(Chip::Rp2350.uf2_family(), 0xE48B_FF59);
        assert_eq!(Chip::Rp2040.uf2_family_name(), "rp2040");
        assert_eq!(Chip::Rp2350.uf2_family_name(), "rp2350-arm-s");
    }

    #[test]
    fn ram_ends_where_the_datasheets_say() {
        let (base, size) = Chip::Rp2040.ram();
        assert_eq!(base + size, 0x2004_2000);
        let (base, size) = Chip::Rp2350.ram();
        assert_eq!(base + size, 0x2008_2000);
    }

    #[test]
    fn watchdog_reset_selection_keeps_the_oscillators() {
        // RP2040: 17 stages, ROSC bit 0, XOSC bit 1.
        assert_eq!(Chip::Rp2040.psm_wdsel(), 0x0001_FFFC);
        // RP2350: 25 stages, ROSC bit 2, XOSC bit 3 (today's firmware value).
        assert_eq!(Chip::Rp2350.psm_wdsel(), 0x01FF_FFF3);
    }

    #[test]
    fn watchdog_load_compensates_rp2040_e1() {
        assert_eq!(Chip::Rp2350.watchdog_load(8_000_000), Some(8_000_000));
        assert_eq!(Chip::Rp2040.watchdog_load(8_000_000), Some(16_000_000));
        // The RP2040's longest period: 0xFF_FFFF / 2 µs, about 8.39 s.
        assert_eq!(Chip::Rp2040.watchdog_load(8_388_607), Some(16_777_214));
        assert_eq!(Chip::Rp2040.watchdog_load(8_388_608), None);
        assert_eq!(Chip::Rp2350.watchdog_load(16_777_215), Some(16_777_215));
        assert_eq!(Chip::Rp2350.watchdog_load(16_777_216), None);
        assert_eq!(Chip::Rp2040.watchdog_load(u32::MAX), None);
    }

    #[test]
    fn pin_function_and_pads() {
        assert_eq!(Chip::Rp2040.funcsel_sio(), 5);
        assert_eq!(Chip::Rp2350.funcsel_sio(), 5);
        assert!(!Chip::Rp2040.pad_iso());
        assert!(Chip::Rp2350.pad_iso());
    }
}
