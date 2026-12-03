//! How fast the firmware reads its flash (XIP, execute in place).
//!
//! Everything but the interpreter loop runs from the QSPI flash through
//! the RP2350's 16 KiB XIP cache: the natives, the VM's helpers, the
//! prelude's and installed programs' bytecode. Each cache miss is a flash
//! read through the QMI, so its clock matters as soon as a program leaves
//! the loop (a native call or a prelude method costs 2-3 cycles per
//! instruction on a Pico 2, against 1.3 inside the loop).
//!
//! The boot ROM tries its four XIP read modes from fastest to safest
//! (`EBh` quad, `BBh` dual, `0Bh`, `03h`), keeps the first that works, and
//! leaves it at a conservative clock divisor: on a Pico 2 (RP2350 A4,
//! Winbond W25Q32RV) it picks `BBh` dual I/O at `clk_sys / 3`, 50 MHz
//! (`QMI.M0_RCMD = 0xbb`, `M0_TIMING = 0x6000_7203`, read on 2026-12-03).
//! The flash takes `BBh` at over 100 MHz, so the firmware asks the ROM
//! (`flash_select_xip_read_mode`) for the same mode at [`MAX_SCK_HZ`], 75
//! MHz at the default 150 MHz: a native call went from 52 to 24-32 µs
//! (the spread is the build's code layout in the cache).
//! It keeps the ROM's mode: quad mode needs the flash's QE bit set, a
//! status-register write this firmware does not risk (a board that no
//! longer boots needs BOOTSEL or a Debug Probe to recover).

/// Fastest flash clock the firmware asks for: the Pico SDK's default for
/// the RP2350 (`clk_sys / 2` at 150 MHz), well inside the W25Q32's limits.
pub const MAX_SCK_HZ: u32 = 75_000_000;

/// The boot ROM's XIP mode number for the read command it configured
/// (`QMI.M0_RCMD.PREFIX`): 0 `03h`, 1 `0Bh`, 2 `BBh`, 3 `EBh`.
pub fn rom_mode(read_cmd: u8) -> Option<u8> {
    match read_cmd {
        0x03 => Some(0),
        0x0B => Some(1),
        0xBB => Some(2),
        0xEB => Some(3),
        _ => None,
    }
}

/// The smallest clock divisor that keeps the flash clock at or below
/// [`MAX_SCK_HZ`] (at least 2: the QMI's limit for these modes).
pub fn clkdiv_for(sys_hz: u32) -> u8 {
    let div = sys_hz.div_ceil(MAX_SCK_HZ).max(2);
    u8::try_from(div).unwrap_or(u8::MAX)
}

/// What to ask the ROM for: `(mode, clkdiv)`, keeping the mode it found at
/// boot (`read_cmd`) and only ever making the clock faster than `clkdiv`
/// now is. `None`: leave XIP as it is (an unknown command, i.e. something
/// other than the ROM configured it, or already fast enough).
pub fn speed_up(read_cmd: u8, clkdiv: u8, sys_hz: u32) -> Option<(u8, u8)> {
    let mode = rom_mode(read_cmd)?;
    let want = clkdiv_for(sys_hz);
    (clkdiv > want).then_some((mode, want))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pico2_boot_setup_gets_75_mhz_in_the_same_mode() {
        assert_eq!(speed_up(0xbb, 3, 150_000_000), Some((2, 2)));
        // Already there (a second call, after a flash write re-applied
        // the ROM's setup it is not).
        assert_eq!(speed_up(0xbb, 2, 150_000_000), None);
        assert_eq!(speed_up(0xbb, 3, 150_000_000).map(|m| m.1), Some(2));
    }

    #[test]
    fn modes_and_clocks() {
        assert_eq!(rom_mode(0xeb), Some(3));
        assert_eq!(rom_mode(0x03), Some(0));
        assert_eq!(rom_mode(0x0b), Some(1));
        assert_eq!(speed_up(0x6b, 4, 150_000_000), None, "not the ROM's setup");
        // Never slower than the bus allows, never below 2.
        assert_eq!(clkdiv_for(150_000_000), 2);
        assert_eq!(clkdiv_for(200_000_000), 3);
        assert_eq!(clkdiv_for(48_000_000), 2);
        assert_eq!(clkdiv_for(u32::MAX), 58);
        assert_eq!(speed_up(0x03, 6, 300_000_000), Some((0, 4)));
    }
}
