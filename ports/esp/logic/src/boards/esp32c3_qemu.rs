use super::*;

/// Espressif QEMU's `esp32c3` machine (ADR 0018 D12): the C3 split, a
/// UART0 console on GPIO21 (TX) and GPIO20 (RX), `LED` on GPIO7 as on the
/// RUST-1 (a plain output: the machine models no pad; step 7) and no
/// button.
/// The first ESP firmware that runs anywhere (tier 1, step 7).
pub const ESP32C3_QEMU: BoardDef = BoardDef {
    name: "esp32c3-qemu",
    feature: "board-esp32c3-qemu",
    chip: Chip::Esp32c3,
    default_profile: Profile::Full,
    link: LinkTime {
        flash: layout::ESP_4MB,
        flash_bytes: 4 * 1024 * 1024,
        flash_mode: FlashMode::Dio,
        ram: RAM_RV32,
        psram: None,
    },
    console: Console::Uart0 { tx: 21, rx: 20 },
    reserved: &[
        res(12, 17, Why::Flash),
        res(18, 19, Why::Usb),
        res(20, 21, Why::Console),
    ],
    boot_button: None,
    debug_backstop: false,
    emulated: true,
    run: RunTime {
        bootsel: NO_BOOTLOADER,
        ..run(
            REPL_RV32,
            Some(Led::Gpio {
                gpio: 7,
                active_low: false,
            }),
            pins(21, [3, 4]),
            160_000_000,
        )
    },
};
const _: () = ESP32C3_QEMU.validate();

#[cfg(test)]
mod tests {
    use super::*;

    /// ADR 0018 D3's table.
    #[test]
    fn the_adr_table() {
        let q = ESP32C3_QEMU;
        assert_eq!(q.console, Console::Uart0 { tx: 21, rx: 20 });
        assert_eq!(
            q.run.led,
            Some(Led::Gpio {
                gpio: 7,
                active_low: false
            })
        );
        assert_eq!(q.boot_button, None);
        // Espressif QEMU's RISC-V harts have two triggers, and neither
        // machine has ASSIST_DEBUG.
        assert!(!q.debug_backstop);
        assert!(q.emulated);
        // The deliberate overflow's guard (tools/run-hw's test 10): none
        // on Espressif's `esp32c3`, DBREAK0 on its `esp32s3`.
        assert_eq!(q.overflow_guard(), None);
        assert_eq!(q.run.bootsel, NO_BOOTLOADER);
    }

    #[test]
    fn named_pins() {
        assert_eq!(ESP32C3_QEMU.pin("LED"), Some(PinName::Gpio(7)));
    }

    #[test]
    fn reserved_pins() {
        assert_eq!(ESP32C3_QEMU.reserved(20), Some(Why::Console));
    }
}
