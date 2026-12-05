use super::*;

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

#[cfg(test)]
mod tests {
    use super::*;
    use hal::HalError;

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

    #[test]
    fn mmio_reserved() {
        let m = &crate::mmio::ESP32S3;
        let gpio = 0x6000_4000;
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
