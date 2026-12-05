use super::*;

/// Espressif ESP32-S3-DevKitC-1-N16R8 v1.1: 16 MB Quad flash, 8 MB Octal
/// PSRAM, the WS2812 on GPIO38. Built with the esp toolchain (ADR 0018
/// step 6) on the 8 MiB flash plan (`layout::ESP_S3_8MB`).
pub const ESP32S3_DEVKITC: BoardDef = BoardDef {
    name: "esp32s3-devkitc",
    feature: "board-esp32s3-devkitc",
    chip: Chip::Esp32s3,
    default_profile: Profile::Full,
    link: LinkTime {
        flash: layout::ESP_S3_8MB,
        flash_bytes: 16 * 1024 * 1024,
        flash_mode: FlashMode::Dio,
        ram: RAM_S3,
        psram: Some(octal_8mb([4, 5], Some(Led::Ws2812 { gpio: 38 }), BOOTSEL)),
    },
    console: Console::UsbSerialJtag { senses_dtr: false },
    reserved: S3_OCTAL,
    boot_button: Some(0),
    debug_backstop: true,
    emulated: false,
    run: run(
        REPL_S3,
        Some(Led::Ws2812 { gpio: 38 }),
        pins(48, [4, 5]),
        240_000_000,
    ),
};
const _: () = ESP32S3_DEVKITC.validate();

#[cfg(test)]
mod tests {
    use super::*;

    /// ADR 0018 D3's table.
    #[test]
    fn the_adr_table() {
        let s3 = ESP32S3_DEVKITC;
        assert_eq!(s3.run.led, Some(Led::Ws2812 { gpio: 38 }));
        assert_eq!(s3.run.pins.test, [4, 5]);
        assert_eq!(s3.link.flash_bytes, 16 << 20);
        assert_eq!(s3.link.psram.map(|p| p.bytes), Some(8 << 20));
        assert_eq!(s3.run.bootsel, BOOTSEL);
    }

    #[test]
    fn named_pins() {
        assert_eq!(ESP32S3_DEVKITC.pin("GPIO48"), Some(PinName::Gpio(48)));
    }

    #[test]
    fn reserved_pins() {
        assert_eq!(ESP32S3_DEVKITC.reserved(35), Some(Why::Psram));
        assert_eq!(ESP32S3_DEVKITC.reserved(38), None);
    }
}
