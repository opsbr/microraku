use super::*;

/// Seeed XIAO ESP32S3: the S3R8 package (8 MB flash, 8 MB Octal PSRAM),
/// one USB-C port on the native PHY (UNVERIFIED), a plain LED on GPIO21
/// that lights when the pin is low. Its silkscreen names (`D0`-`D10`) need
/// aliases in `port_common::board::Pins` (not yet: step 6 left them);
/// `GPIO<n>` works.
pub const ESP32S3_XIAO: BoardDef = BoardDef {
    name: "esp32s3-xiao",
    feature: "board-esp32s3-xiao",
    chip: Chip::Esp32s3,
    default_profile: Profile::Full,
    link: LinkTime {
        flash: layout::ESP_S3_8MB,
        flash_bytes: 8 * 1024 * 1024,
        flash_mode: FlashMode::Dio,
        ram: RAM_S3,
        psram: Some(octal_8mb(
            [1, 2],
            Some(Led::Gpio {
                gpio: 21,
                active_low: true,
            }),
            BOOTSEL,
        )),
    },
    console: Console::UsbSerialJtag { senses_dtr: false },
    reserved: S3_OCTAL,
    boot_button: Some(0),
    debug_backstop: true,
    emulated: false,
    run: run(
        REPL_S3,
        Some(Led::Gpio {
            gpio: 21,
            active_low: true,
        }),
        pins(48, [1, 2]),
        240_000_000,
    ),
};
const _: () = ESP32S3_XIAO.validate();

#[cfg(test)]
mod tests {
    use super::*;

    /// ADR 0018 D3's table.
    #[test]
    fn the_adr_table() {
        let xiao = ESP32S3_XIAO;
        assert_eq!(
            xiao.run.led,
            Some(Led::Gpio {
                gpio: 21,
                active_low: true
            })
        );
        assert_eq!(xiao.run.pins.test, [1, 2]);
        assert_eq!(xiao.run.bootsel, BOOTSEL);
        assert_eq!(ESP32S3_XIAO.overflow_guard(), Some("DBREAK0"));
    }

    #[test]
    fn named_pins() {
        assert!(matches!(ESP32S3_XIAO.pin("LED"), Some(PinName::Led(_))));
    }
}
