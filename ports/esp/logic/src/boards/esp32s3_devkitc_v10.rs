use super::*;

/// The same board's first version (v1.0): the WS2812 on GPIO48 (ADR 0018
/// open question 6: the firmware cannot tell the revisions apart).
pub const ESP32S3_DEVKITC_V10: BoardDef = BoardDef {
    name: "esp32s3-devkitc-v10",
    feature: "board-esp32s3-devkitc-v10",
    link: LinkTime {
        psram: Some(octal_8mb([4, 5], Some(Led::Ws2812 { gpio: 48 }), BOOTSEL)),
        ..ESP32S3_DEVKITC.link
    },
    run: RunTime {
        led: Some(Led::Ws2812 { gpio: 48 }),
        ..ESP32S3_DEVKITC.run
    },
    ..ESP32S3_DEVKITC
};
const _: () = ESP32S3_DEVKITC_V10.validate();

#[cfg(test)]
mod tests {
    use super::*;

    /// ADR 0018 D3's table.
    #[test]
    fn the_adr_table() {
        assert_eq!(ESP32S3_DEVKITC_V10.run.led, Some(Led::Ws2812 { gpio: 48 }));
        assert_eq!(ESP32S3_DEVKITC_V10.run.bootsel, BOOTSEL);
    }
}
