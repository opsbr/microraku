use super::*;

/// Arduino Nesso N1 (TPX00227, made with M5Stack; the user's board, the
/// C6's tier-2 board): M5Stack's LoRa C6 module (`M5Stack_Lora_C6`, U8 in
/// Arduino's schematic), which holds the ESP32-C6, an external 16 MB
/// GD25Q128/W25Q128 on the chip's dedicated SPI-flash pins (GPIO 24-26,
/// 28-30), the SX1262 and one of the two PI4IOE5V6408 I/O expanders
/// (0x43). The chip is the QFN40 ESP32-C6: the only C6 without flash in the
/// package, and the board uses GPIO10 and GPIO11, which the QFN32 parts
/// (C6FH4/FH8) lack. No PSRAM (the C6 has none). The one USB-C goes to the
/// chip's USB pins (12, 13, through 22 Ω): the USB-Serial-JTAG console,
/// `303a:1001` (arduino-esp32's variant has that VID/PID too), DTR sensed
/// as on every C6.
///
/// The ESP32-C6 GPIOs (Arduino's names): SPI shared by the ST7789P3 LCD and
/// the SX1262, SCK 20 and MOSI 21 (MISO 22 to the SX1262 only); LCD_CS 17,
/// LCD_RS 16 (U0RXD/U0TXD); LoRa NSS 23, BUSY 19, IRQ (DIO1) 15; the
/// internal I2C bus SDA 10, SCL 8 (with pull-ups, also on the Qwiic port:
/// the BMI270, the FT6336U touch, the BQ27220 fuel gauge, the AW32001
/// charger, both expanders); SYS_IRQ 3 (the touch's, the IMU's and the
/// expanders' interrupt line); the buzzer on 11 (`BEEP_PIN`) and the IR LED
/// on 9 (`IR_TX_PIN`), each through 1 µF in series to a MOSFET's gate with
/// 22 kΩ to GND, so only a changing level sounds or lights them (a steady
/// one lights the IR LED only briefly: no `LED` candidate) and neither
/// loads the strap; GPIO9 is the BOOT strap, which the power-button
/// controller, a PMS150G, pulls low for download mode; the Grove port's
/// GROVE_IO_0/1 on 5 and 4 (no pull resistors, only TVS diodes; both
/// straps, MTDI and MTMS); the HAT port's D1, D2, D3 on 7, 2, 6 (TVS diodes
/// only); GPIO18 tied to GND on the board. Behind the I/O expanders, not
/// GPIOs: KEY1/KEY2 (E0.P0/P1), the SX1262's reset, antenna switch and LNA
/// (E0.P7/P6/P5), and power off (E1.P0), LCD reset (E1.P1), Grove power
/// (E1.P2), VIN detect (E1.P5), LCD backlight (E1.P6) and the green user
/// LED (E1.P7). So the board has **no `LED`**: its only programmable LED
/// is an expander pin.
///
/// Refused ([`Why::Board`]): the I2C bus (8, 10: garbage on it reaches the
/// charger), SYS_IRQ (3, driven by the touch, IMU and expanders), the
/// SX1262's IRQ and BUSY outputs (15, 19), the LCD's CS and RS (16, 17),
/// GPIO18 (to GND: driving it high is a short) and the shared SPI bus with
/// the LoRa NSS (20-23). Left to programs: the Grove pins (4, 5), the HAT
/// pins (2, 6, 7), the IR LED (9), the buzzer (11), and GPIO0 and GPIO1
/// (the 32 kHz crystal pins XTAL_32K_P/N, which leave no pad of the
/// module; their use inside it is UNVERIFIED). Refused besides: GPIO14,
/// which the QFN40 package does not bond out (a `Pin.new(14)` would take
/// a pad that does nothing), and GPIO27, the QFN40's VDD_SPI pad, the
/// external flash's supply (with the flash pins: driving it as a pin cuts
/// the flash's power or does nothing). `TEST0`/`TEST1` are the HAT port's D2
/// and D3 (GPIO2, GPIO6): no strap, no pull resistor, nothing else on them
/// (the Grove pins are straps, and the Qwiic pins the pulled-up I2C bus);
/// for `t/hw` leave them **unconnected** (nothing in the HAT port: the pin
/// tests use the pins' own pulls as a wire-free edge source). The BOOT
/// strap has no button the firmware can read: the power button goes to the
/// PMS150G, whose long press pulls GPIO9 low and restarts the module
/// (its `Module_PWR_EN`), so the chip starts in download mode; a single
/// press resets, a double press powers off. So no safe-boot gesture
/// ([`BoardDef::boot_button`] `None`, as on the PaperS3), and download
/// mode comes through espflash's reset over the USB-Serial-JTAG or that
/// long press.
///
/// Sources: Arduino's Nesso N1 user manual (TPX00227, modified
/// 19/11/2026: the 16 MB external flash, the LoRa pins, the Grove, Qwiic
/// and HAT tables, the power button, the buzzer and IR transistors), its
/// full pinout (21 Nov 2025: every GPIO and expander pin above), its
/// schematic (`TPX00227-schematics.pdf`, 3/27/2025: the module's pads,
/// GPIO18 to GND, the PMS150G's PA5 on G9_BOOT/IR, the buzzer's and IR
/// LED's coupling capacitors, the TVS-only Grove and HAT lines, the 22 Ω
/// USB resistors) and block diagram ("SPI_Flash (dedicated) for Flash
/// only"), M5Stack's Arduino Nesso N1 page
/// (`docs.m5stack.com/en/core/Arduino_Nesso_N1`: the pin tables, the green
/// LED on the expander's P7, download mode by holding the power button),
/// arduino-esp32's `variants/arduino_nesso_n1/pins_arduino.h` (the GPIO
/// names, `LED_BUILTIN` an expander pin) and `boards.txt`
/// (`arduino_nesso_n1`: `flash_size=16MB`, `flash_mode=qio`; dio here, as
/// on every board) and Espressif's ESP32-C6 datasheet v1.6 (Table 1-1 the
/// variants, Table 2-5 the QFN32's GPIOs, Table 2-16 the flash pins,
/// Table 3-1 the straps 4, 5, 8, 9, 15). Not on silicon yet. UNVERIFIED:
/// the chip's package and revision and the flash chip (by espflash on the
/// board), what the module does with GPIO 0 and 1, that the
/// PMS150G only ever pulls GPIO9 low (an open-drain PA5, so a program that
/// drives the IR LED cannot fight it), the user manual's "GPIO-controlled"
/// green LED (the pinout, M5Stack and the variant put it on E1.P7), that
/// the HAT pins carry no pull inside the module, and the PMS150G's
/// sequence (its program is M5Stack's).
pub const ESP32C6_NESSO: BoardDef = BoardDef {
    name: "esp32c6-nesso",
    feature: "board-esp32c6-nesso",
    link: LinkTime {
        flash_bytes: 16 * 1024 * 1024,
        ..ESP32C6_DEVKITC.link
    },
    reserved: &[
        res(3, 3, Why::Board),
        res(8, 8, Why::Board),
        res(10, 10, Why::Board),
        res(12, 13, Why::Usb),
        res(14, 14, Why::Board),
        res(15, 23, Why::Board),
        res(24, 30, Why::Flash),
    ],
    boot_button: None,
    run: RunTime {
        bootsel: NESSO_BOOTSEL,
        ..run(REPL_RV32, None, pins(30, [2, 6]), 160_000_000)
    },
    ..ESP32C6_DEVKITC
};

/// The Nesso N1's `:bootsel`: no BOOT or RESET button; download mode is a
/// long press of the power button (its power controller pulls GPIO9 low).
pub const NESSO_BOOTSEL: &str =
    "this board enters download mode through espflash's reset (or hold the power button until it restarts into download mode); nothing to do";
const _: () = ESP32C6_NESSO.validate();

#[cfg(test)]
mod tests {
    use super::*;
    use hal::HalError;

    /// The Nesso N1 (Arduino's manual, pinout and schematic, M5Stack's
    /// page, see the definition's docs).
    #[test]
    fn the_nesso() {
        let n = ESP32C6_NESSO;
        assert_eq!(n.chip, Chip::Esp32c6);
        assert!(n.link.flash == layout::ESP_4MB);
        assert_eq!(n.link.flash_bytes, 16 << 20);
        assert_eq!(n.link.psram, None);
        assert!(n.link.ram == ESP32C6_DEVKITC.link.ram);
        assert_eq!(n.console, Console::UsbSerialJtag { senses_dtr: true });
        assert_eq!(n.boot_button, None);
        assert_eq!(n.run.bootsel, NESSO_BOOTSEL);
        // The green LED is the expander's E1.P7: no `LED`.
        assert_eq!(n.run.led, None);
        assert_eq!(n.pin("LED"), None);
        // HAT D2 and D3.
        assert_eq!(n.run.pins.test, [2, 6]);
        assert_eq!(n.pin("TEST0"), Some(PinName::Gpio(2)));
        assert_eq!(n.pin("TEST1"), Some(PinName::Gpio(6)));
        assert_eq!(n.pin("GPIO30"), Some(PinName::Gpio(30)));
        assert_eq!(n.reserved(12), Some(Why::Usb));
        assert_eq!(n.reserved(13), Some(Why::Usb));
        // The flash pins and GPIO27, the QFN40's VDD_SPI (the flash's
        // supply).
        for g in 24..=30 {
            assert_eq!(n.reserved(g), Some(Why::Flash), "GPIO{g}");
        }
        // GPIO14, which the QFN40 package does not bond out.
        assert_eq!(n.reserved(14), Some(Why::Board));
        // I2C (8, 10), SYS_IRQ (3), LoRa IRQ (15), LCD RS/CS (16, 17),
        // GPIO18 to GND, LoRa BUSY (19), SPI SCK/MOSI/MISO (20-22), LoRa
        // NSS (23).
        for g in [3, 8, 10, 15, 16, 17, 18, 19, 20, 21, 22, 23] {
            assert_eq!(n.reserved(g), Some(Why::Board), "GPIO{g}");
        }
        // HAT (2, 6, 7), Grove (5, 4), IR (9), buzzer (11), and the 32 kHz
        // crystal pins no pad of the module has (0, 1).
        for g in [2, 6, 7, 5, 4, 9, 11, 0, 1] {
            assert_eq!(n.reserved(g), None, "GPIO{g}");
        }
        // The test pins are no straps; the Grove pins are.
        for t in n.run.pins.test {
            assert!(!n.chip.strapping().contains(&t));
        }
        assert!(n.chip.strapping().contains(&4) && n.chip.strapping().contains(&5));
        assert_eq!(n.overflow_guard(), Some("trigger 2"));
        assert!(n.debug_backstop && !n.emulated);
    }

    #[test]
    fn mmio_reserved() {
        let m = &crate::mmio::ESP32C6;
        let gpio = 0x6009_1000;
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
    }
}
