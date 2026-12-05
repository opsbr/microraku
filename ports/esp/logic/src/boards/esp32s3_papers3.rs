//! The M5Stack PaperS3 (`esp32s3-papers3`, step 6) was checked against
//! M5Stack's PaperS3 page (`docs.m5stack.com/en/core/PaperS3`: the e-ink
//! bus, microSD, the touch, RTC and IMU I2C bus, the buzzer, the battery
//! ADC, USB detection and the expansion port's G1/G2) and M5Unified's board
//! code (`m5stack/M5Unified`, `src/M5Unified.inl` and
//! `src/utility/Power_Class.inl`: I2C on 41/42, the power-off line on
//! GPIO44, the charge state on GPIO4, the LED on GPIO0) and M5GFX's panel
//! wiring (`m5stack/M5GFX`,
//! `src/board_detect/m5/generated/esp32s3_board_data.hpp`, namespace
//! `wiring::papers3`: data 6-12, 14, SPH 13, LE 15, CL 16, SPV 17, CKV
//! 18, OE 45, PWR 46), not a schematic.

use super::*;

/// M5Stack PaperS3 (the user's board, ADR 0018 "First silicon"): the
/// ESP32-S3R8 package (8 MB Octal PSRAM inside, GPIO 33-37 taken), 16 MB
/// flash, a 4.7" e-ink panel on a parallel bus, its USB-C on the chip's own
/// USB-Serial-JTAG (`303a:1001`, no USB-UART chip; measured on the user's
/// board, chip revision v0.2). Most GPIOs belong to the board and are
/// refused ([`Why::Board`]): the panel's data bus and strobes (6-15, 17,
/// 18), its pixel clock CL (16), output enable OE (45) and power PWR (46;
/// M5GFX's `wiring::papers3`), microSD (38-40, 47), the I2C bus of the touch,
/// RTC and IMU (41, 42) and the touch interrupt (48), the battery ADC (3),
/// the charge state (4), USB detection (5) and the power-off line (44,
/// UART0's RX pad: a low pulse train powers the board off). The
/// expansion port's G1 and G2 are `TEST0`/`TEST1`, and for `t/hw` they
/// must be left unconnected (nothing plugged into the port: the pin tests
/// use the pins' own pulls as a wire-free edge source). `LED` is the LED
/// on GPIO0, lit when high (M5Unified's `Light_PWM`, not inverted); GPIO0
/// is the BOOT strap, so the board has no BOOT button the firmware reads
/// (download mode comes through the USB-Serial-JTAG). Left to programs
/// besides: 21 (the buzzer) and 43 (UART0's TX pad). UNVERIFIED: GPIO43's
/// wiring, the LED's polarity on the board (from M5Unified, not a
/// schematic), whether a BOOT button exists on the board, and that driving
/// GPIO0 never disturbs a reset.
pub const ESP32S3_PAPERS3: BoardDef = BoardDef {
    name: "esp32s3-papers3",
    feature: "board-esp32s3-papers3",
    chip: Chip::Esp32s3,
    default_profile: Profile::Full,
    link: LinkTime {
        flash: layout::ESP_S3_8MB,
        flash_bytes: 16 * 1024 * 1024,
        flash_mode: FlashMode::Dio,
        ram: RAM_S3,
        psram: Some(octal_8mb([1, 2], Some(PAPERS3_LED), BOOTSEL)),
    },
    console: Console::UsbSerialJtag { senses_dtr: false },
    reserved: &[
        res(3, 18, Why::Board),
        res(19, 20, Why::Usb),
        res(26, 32, Why::Flash),
        res(33, 37, Why::Psram),
        res(38, 42, Why::Board),
        res(44, 48, Why::Board),
    ],
    boot_button: None,
    debug_backstop: true,
    emulated: false,
    run: run(REPL_S3, Some(PAPERS3_LED), pins(48, [1, 2]), 240_000_000),
};
const _: () = ESP32S3_PAPERS3.validate();

/// The PaperS3's LED: GPIO0, lit when high.
const PAPERS3_LED: Led = Led::Gpio {
    gpio: 0,
    active_low: false,
};

#[cfg(test)]
mod tests {
    use super::*;
    use hal::HalError;

    /// The PaperS3 (M5Stack's page and M5Unified, see the module docs).
    #[test]
    fn the_papers3() {
        let p = ESP32S3_PAPERS3;
        assert_eq!(p.chip, Chip::Esp32s3);
        assert_eq!(p.link.flash_bytes, 16 << 20);
        assert_eq!(p.link.psram.map(|x| x.bytes), Some(8 << 20));
        assert_eq!(p.console, Console::UsbSerialJtag { senses_dtr: false });
        assert_eq!(p.run.pins.test, [1, 2]);
        assert_eq!(p.pin("TEST0"), Some(PinName::Gpio(1)));
        assert_eq!(p.pin("LED"), Some(PinName::Gpio(0)));
        assert_eq!(p.boot_button, None);
        assert_eq!(p.run.bootsel, BOOTSEL);
        // The panel (M5GFX's `wiring::papers3`: data bus and strobes 6-15,
        // CL 16, SPV 17, CKV 18, OE 45, PWR 46), microSD (38-40, 47), I2C
        // (41, 42), the touch INT (48), battery ADC (3), charge state (4),
        // USB detect (5), power off (44).
        for n in [
            3, 4, 5, 6, 10, 15, 16, 17, 18, 38, 39, 40, 41, 42, 44, 45, 46, 47, 48,
        ] {
            assert_eq!(p.reserved(n), Some(Why::Board), "GPIO{n}");
        }
        assert_eq!(p.reserved(35), Some(Why::Psram));
        assert_eq!(p.reserved(19), Some(Why::Usb));
        for n in [0, 1, 2, 21, 43] {
            assert_eq!(p.reserved(n), None, "GPIO{n}");
        }
    }

    #[test]
    fn mmio_reserved() {
        let m = &crate::mmio::ESP32S3;
        let gpio = 0x6000_4000;
        // The PaperS3's board pins (the panel's bus) are refused too.
        let p = ESP32S3_PAPERS3.mmio_reserved();
        assert_eq!(
            m.check_write(gpio + 0x08, 1 << 6, 0, p),
            Err(HalError::AccessDenied)
        );
        assert_eq!(m.check_write(gpio + 0x08, 1 << 1, 0, p), Ok(()));
    }
}
