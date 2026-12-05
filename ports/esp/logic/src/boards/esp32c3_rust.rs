use super::*;

/// Espressif ESP32-C3-DevKit-RUST-1 (or RUST-2): 4 MB flash, a plain LED
/// on GPIO7 (its WS2812 is GPIO2, not driven as `LED`), USJ on GPIO18/19.
pub const ESP32C3_RUST: BoardDef = BoardDef {
    name: "esp32c3-rust",
    feature: "board-esp32c3-rust",
    chip: Chip::Esp32c3,
    default_profile: Profile::Full,
    link: LinkTime {
        flash: layout::ESP_4MB,
        flash_bytes: 4 * 1024 * 1024,
        flash_mode: FlashMode::Dio,
        ram: RAM_RV32,
        psram: None,
    },
    console: Console::UsbSerialJtag { senses_dtr: false },
    reserved: &[res(12, 17, Why::Flash), res(18, 19, Why::Usb)],
    boot_button: Some(9),
    debug_backstop: true,
    emulated: false,
    run: run(
        REPL_RV32,
        Some(Led::Gpio {
            gpio: 7,
            active_low: false,
        }),
        pins(21, [3, 4]),
        160_000_000,
    ),
};
const _: () = ESP32C3_RUST.validate();

#[cfg(test)]
mod tests {
    use super::*;

    /// ADR 0018 D3's table.
    #[test]
    fn the_adr_table() {
        let c3 = ESP32C3_RUST;
        assert_eq!(
            c3.run.led,
            Some(Led::Gpio {
                gpio: 7,
                active_low: false
            })
        );
        assert_eq!(c3.run.pins.test, [3, 4]);
        assert_eq!(c3.console, Console::UsbSerialJtag { senses_dtr: false });
        assert_eq!(c3.run.bootsel, BOOTSEL);
        assert_eq!(ESP32C3_RUST.overflow_guard(), Some("trigger 2"));
    }

    #[test]
    fn named_pins() {
        assert_eq!(ESP32C3_RUST.pin("LED"), Some(PinName::Gpio(7)));
        assert_eq!(ESP32C3_RUST.pin("GPIO21"), Some(PinName::Gpio(21)));
        assert_eq!(ESP32C3_RUST.pin("GPIO22"), None);
    }

    #[test]
    fn reserved_pins() {
        assert_eq!(ESP32C3_RUST.reserved(18), Some(Why::Usb));
        assert_eq!(ESP32C3_RUST.reserved(20), None);
    }
}
