use super::*;

/// The Arduino Nano RP2040 Connect (ABX00053; the RP2040's tier-2
/// board, M6): the Pico's chip, so the Pico's link-time
/// part (flash plan, boot2, both RAM splits), limits and clock; its own
/// pins, `LED`, `:bootsel` sentence and USB product string. Not run on
/// silicon yet: everything it does there is UNVERIFIED.
///
/// **Flash.** Arduino's bill of materials lists an AT25SF128A (16 MB,
/// U5), but Arduino also mounted an ISSI part on a batch (pico-sdk
/// commit cd4e53a, PR #537, by Arduino: "we were forced to mount an
/// alternative part number in a batch"), and moved the board to the
/// W25Q080 boot2, "requiring that the sticky bit [QE] has already been
/// programmed during production"; pico-sdk's board header and
/// arduino-pico (`boot2_w25q080_2_padded_checksum`) use it today. So the
/// board boots with the Pico's boot2 (embassy-rp's `boot2-w25q080`), not
/// `boot2-at25sf128a` (which embassy-rp 0.10.0 has, but which would not
/// suit the ISSI batch). The flash plan is the Pico's 2 MiB one
/// (`layout::PICO`): the firmware uses the first 2 MiB of the 16 MB chip
/// and leaves the rest, as the C6 boards leave half of theirs. The USB
/// serial is the flash's unique ID (`0x4B`), as on the Pico: Arduino's
/// mbed core reads it the same way (`flash_get_unique_id`) for its own
/// USB serial. The clock is the Pico's too: a 12 MHz MEMS oscillator
/// (U7, DSC6111) on XIN.
///
/// **Pins** (Arduino's D/A numbers are not GPIO numbers): D0 GPIO1 (RX),
/// D1 GPIO0 (TX), D2 GPIO25, D3 15, D4 16, D5 17, D6 18, D7 19, D8 20, D9
/// 21, D10 5, D11 7, D12 4, D13 6; A0-A3 GPIO26-29; A4/A5 GPIO12/13 (I2C0
/// SDA/SCL, 4.7 kΩ pull-ups, shared with the LSM6DSOX IMU and the
/// ATECC608A crypto chip); A6/A7 are the NINA-W102's ADC, not the
/// RP2040's. Wired on the board, on no header: GPIO2 (the NINA's GPIO0,
/// its boot strap), GPIO3 (the NINA's RESET_N, 220 kΩ pull-up: low holds
/// the module in reset), GPIO8-11 and 14 (SPI1 to the NINA: CIPO, CS,
/// ACK, COPI, SCK; also its UART), GPIO22/23 (the MP34DT06 microphone's
/// PDM data and clock), GPIO24 (the IMU's INT1). The rp2 port refuses no
/// GPIO (the Pico's GPIO 23, 24 and 29 are not refused either), so every
/// GPIO is named, `GP0` to `GP29` (A3 is GPIO29); a program that drives
/// GPIO8, 10 or 24 as an output fights the NINA's or the IMU's output.
/// The RGB LED is the NINA's (its GPIO 25-27), not the RP2040's.
///
/// **`LED`**: D13's orange LED (DL2) on GPIO6 (also SPI0 SCK), switched by
/// a 2N7002 with a 976 kΩ gate pull-down: lit when high.
/// **`TEST0`/`TEST1`**: D2 and D3 (GPIO25, GPIO15), neighbours on the
/// digital header with nothing else on them (as D2/D3 on the Nano ESP32);
/// for `t/hw` leave them **unconnected** (the pin tests use the pins' own
/// pulls as a wire-free edge source).
///
/// **The console** is the RP2040's USB (the firmware's CDC), as on the
/// Pico. **BOOTSEL**: the board has no BOOTSEL button: the REC pin
/// (JP2-13, next to GND) is the flash's chip select (`QSPI_CSn`), so
/// connecting REC to GND and pressing RST starts the boot ROM's USB
/// bootloader (Arduino's technical reference). Arduino's double tap of
/// RST and its 1200-baud touch of the USB serial port are its own
/// firmware's, which this firmware does not have (the touch reached the
/// boot ROM, `2e8a:0003`, on the user's board from Arduino's firmware,
/// 2026-12-04); under MicroRaku `:bootsel` and the tether's `bootsel`
/// work as on the Pico.
///
/// Sources: Arduino's ABX00053 datasheet (the AT25SF128A-MHB-T, "Board
/// Recovery", the JP1/JP2 headers, REC = BOOTSEL), its schematic (V3.4,
/// 2021-05-10: every net above), its full pinout, its technical reference
/// ("Forcing Bootloader": REC to GND, then RST), ArduinoCore-mbed's
/// `variants/NANO_RP2040_CONNECT` (`variant.cpp`: the D/A to GPIO map and
/// the internal pins; `pins_arduino.h`: NINA_RESETN, SPIWIFI_SS/ACK, PDM,
/// INT_IMU), arduino-pico's `variants/arduino_nano_connect/pins_arduino.h`
/// and `boards.txt`, pico-sdk's `boards/arduino_nano_rp2040_connect.h`
/// (LED 6, UART 0/1, I2C 12/13, `PICO_BOOT_STAGE2_CHOOSE_W25Q080`, 16 MB,
/// `PICO_FLASH_SPI_CLKDIV` 2) and embassy-rp 0.10.0's boot2 features.
/// UNVERIFIED until the board is on the bench: the user's board's flash
/// part (AT25SF128A or the ISSI one) and that the W25Q080 boot2 boots it,
/// that its unique ID reads back (the USB serial and `picotool --ser`),
/// the LED and the test pins' pulls on silicon, and every figure measured
/// so far on the v6m QEMU lane for the Pico.
pub const NANO_RP2040: BoardDef = BoardDef {
    name: "nano-rp2040",
    feature: "board-nano-rp2040",
    chip: Chip::Rp2040,
    default_profile: Profile::Full,
    link: PICO.link,
    run: RunTime {
        led: Some(NANO_RP2040_LED),
        pins: NANO_RP2040_PINS,
        bootsel: NANO_RP2040_BOOTSEL,
        ..PICO.run
    },
    usb: Usb {
        product: "microraku-nano-rp2040",
        ..PICO.usb
    },
    bootsel_how: "connect REC to GND and press RST",
};
const _: () = NANO_RP2040.validate();

/// The Nano RP2040 Connect's `:bootsel`: the firmware reboots into the
/// USB bootloader as a Pico's does; by hand, it takes the REC pin.
pub const NANO_RP2040_BOOTSEL: &str = "rebooting into the USB bootloader: flash with picotool or copy a UF2 (by hand: connect REC to GND and press RST)";

/// The Nano RP2040 Connect's named pins: `GP0` up to `GP29` (A3 is
/// GPIO29), and D2 and D3 (GPIO25, GPIO15) as `TEST0` and `TEST1`.
pub const NANO_RP2040_PINS: Pins = Pins {
    prefix: "GP",
    last: 29,
    test: [25, 15],
};

/// The Nano RP2040 Connect's `LED`: D13's LED on GPIO6, lit when high.
pub const NANO_RP2040_LED: Led = Led::Gpio {
    gpio: 6,
    active_low: false,
};

#[cfg(test)]
mod tests {
    use super::*;

    /// The Nano RP2040 Connect: the Pico's chip, link-time part and
    /// limits; its own pins, LED, `:bootsel` and USB product.
    #[test]
    fn nano_rp2040_is_a_pico_with_its_own_pins() {
        let b = NANO_RP2040;
        assert_eq!(b.chip, Chip::Rp2040);
        assert!(b.link == PICO.link);
        assert!(b.link.flash == layout::PICO);
        assert_eq!(b.link.boot.feature(), Some("boot2-w25q080"));
        assert_eq!(b.default_profile, Profile::Full);
        assert_eq!(b.run.repl, PICO.run.repl);
        assert_eq!(b.run.images, PICO.run.images);
        assert_eq!(b.run.clock_hz, 125_000_000);
        assert_eq!(b.usb.product, "microraku-nano-rp2040");
        assert_eq!(b.usb.serial, Serial::FlashUniqueId);
        assert_eq!((b.usb.vid, b.usb.pid), (PICO.usb.vid, PICO.usb.pid));
        assert_eq!(b.run.bootsel, NANO_RP2040_BOOTSEL);
        assert!(b.run.bootsel.contains("REC to GND"));
        assert_eq!(b.split_map(Profile::Full), PICO.split_map(Profile::Full));
        // D13's LED; D2 and D3 as the test pins.
        assert_eq!(b.pin("LED"), Some(6));
        assert_eq!(b.pin("TEST0"), Some(25));
        assert_eq!(b.pin("TEST1"), Some(15));
        // Every GPIO is named: A3 is GPIO29.
        assert_eq!(b.pin("GP0"), Some(0));
        assert_eq!(b.pin("GP29"), Some(29));
        assert_eq!(b.pin("GP30"), None);
        assert_eq!(b.pin("D13"), None);
    }
}
