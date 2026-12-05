use super::*;

/// Espressif ESP32-C6-DevKitC-1-N8 (v1.2): an 8 MB flash module, the
/// WS2812 on GPIO8, the USJ on GPIO12/13 (and a USB-UART bridge port).
pub const ESP32C6_DEVKITC: BoardDef = BoardDef {
    name: "esp32c6-devkitc",
    feature: "board-esp32c6-devkitc",
    chip: Chip::Esp32c6,
    default_profile: Profile::Full,
    link: LinkTime {
        flash: layout::ESP_4MB,
        flash_bytes: 8 * 1024 * 1024,
        flash_mode: FlashMode::Dio,
        ram: RAM_RV32,
        psram: None,
    },
    console: Console::UsbSerialJtag { senses_dtr: true },
    reserved: &[
        res(12, 13, Why::Usb),
        res(24, 26, Why::Flash),
        res(28, 30, Why::Flash),
    ],
    boot_button: Some(9),
    debug_backstop: true,
    emulated: false,
    run: run(
        REPL_RV32,
        Some(Led::Ws2812 { gpio: 8 }),
        pins(30, [2, 3]),
        160_000_000,
    ),
};
const _: () = ESP32C6_DEVKITC.validate();

#[cfg(test)]
mod tests {
    use super::*;

    /// ADR 0018 D3's table.
    #[test]
    fn the_adr_table() {
        let c6 = ESP32C6_DEVKITC;
        assert_eq!(c6.chip, Chip::Esp32c6);
        assert_eq!(c6.run.led, Some(Led::Ws2812 { gpio: 8 }));
        assert_eq!(c6.run.pins.test, [2, 3]);
        assert_eq!(c6.console, Console::UsbSerialJtag { senses_dtr: true });
        assert_eq!(c6.boot_button, Some(9));
        assert_eq!(c6.run.clock_hz, 160_000_000);
        assert_eq!(c6.link.flash_bytes, 8 << 20);
        assert_eq!(c6.run.bootsel, BOOTSEL);
    }

    #[test]
    fn named_pins() {
        let c6 = ESP32C6_DEVKITC;
        assert_eq!(c6.pin("LED"), Some(PinName::Led(Led::Ws2812 { gpio: 8 })));
        assert_eq!(c6.pin("TEST0"), Some(PinName::Gpio(2)));
        assert_eq!(c6.pin("GPIO30"), Some(PinName::Gpio(30)));
        assert_eq!(c6.pin("GPIO31"), None);
        assert_eq!(c6.pin("GP2"), None);
    }

    #[test]
    fn reserved_pins() {
        assert_eq!(ESP32C6_DEVKITC.reserved(12), Some(Why::Usb));
        assert_eq!(ESP32C6_DEVKITC.reserved(24), Some(Why::Flash));
        assert_eq!(ESP32C6_DEVKITC.reserved(27), None);
    }
}
