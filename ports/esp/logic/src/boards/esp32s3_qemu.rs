use super::*;

/// Espressif QEMU's `esp32s3` machine (ADR 0018 D12): the S3 split, a
/// UART0 console on GPIO43 (TX) and GPIO44 (RX), `LED` on GPIO21 (a plain
/// output: the machine models no pad, so `examples/blink.raku` runs
/// and installs there, step 7) and no button, the
/// DevKitC's module pins reserved, an 8 MB `-drive if=mtd` image (the S3
/// boards' 8 MiB plan); its `gc-psram` build is for `-m 8M`
/// (whether Espressif's QEMU models Octal PSRAM there is the S3 firmware
/// lane's question, step 7).
pub const ESP32S3_QEMU: BoardDef = BoardDef {
    name: "esp32s3-qemu",
    feature: "board-esp32s3-qemu",
    chip: Chip::Esp32s3,
    default_profile: Profile::Full,
    link: LinkTime {
        flash: layout::ESP_S3_8MB,
        flash_bytes: 8 * 1024 * 1024,
        flash_mode: FlashMode::Dio,
        ram: RAM_S3,
        psram: Some(octal_8mb([4, 5], Some(QEMU_S3_LED), NO_BOOTLOADER)),
    },
    console: Console::Uart0 { tx: 43, rx: 44 },
    reserved: &[
        res(19, 20, Why::Usb),
        res(26, 32, Why::Flash),
        res(33, 37, Why::Psram),
        res(43, 44, Why::Console),
    ],
    boot_button: None,
    debug_backstop: false,
    emulated: true,
    run: RunTime {
        bootsel: NO_BOOTLOADER,
        ..run(REPL_S3, Some(QEMU_S3_LED), pins(48, [4, 5]), 240_000_000)
    },
};
const _: () = ESP32S3_QEMU.validate();

/// `esp32s3-qemu`'s `LED`: GPIO21, lit when high (no LED is there; the
/// pin exists on every S3 module and straps nothing).
const QEMU_S3_LED: Led = Led::Gpio {
    gpio: 21,
    active_low: false,
};

#[cfg(test)]
mod tests {
    use super::*;

    /// ADR 0018 D3's table.
    #[test]
    fn the_adr_table() {
        let sq = ESP32S3_QEMU;
        assert!(!sq.debug_backstop);
        assert_eq!(sq.console, Console::Uart0 { tx: 43, rx: 44 });
        assert_eq!(sq.run.led, Some(QEMU_S3_LED));
        assert_eq!(sq.boot_button, None);
        assert_eq!(sq.run.pins.test, [4, 5]);
        assert_eq!(sq.reserved(43), Some(Why::Console));
        assert_eq!(sq.reserved(35), Some(Why::Psram));
        assert_eq!(sq.link.psram.map(|p| p.run.bootsel), Some(NO_BOOTLOADER));
        assert!(sq.emulated);
        // The deliberate overflow's guard (tools/run-hw's test 10): none
        // on Espressif's `esp32c3`, DBREAK0 on its `esp32s3`.
        assert_eq!(sq.overflow_guard(), Some("DBREAK0"));
    }

    #[test]
    fn named_pins() {
        assert_eq!(ESP32S3_QEMU.pin("LED"), Some(PinName::Gpio(21)));
    }
}
