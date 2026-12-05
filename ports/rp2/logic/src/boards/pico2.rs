use super::*;

/// The Raspberry Pi Pico 2 (RP2350A): today's values (ADR 0012's split
/// and limits), unchanged by ADR 0014.
pub const PICO2: BoardDef = BoardDef {
    name: "pico2",
    feature: "board-pico2",
    chip: Chip::Rp2350,
    default_profile: Profile::Full,
    link: LinkTime {
        flash: layout::RP2350,
        boot: Boot::ImageDef,
        // The stack takes the rest (~49.6 KiB with today's statics).
        full: RamSplit {
            stacks: Stacks::Single,
            rust_heap: 128 * 1024,
            gc_heap: GcHeap::Fixed(320 * 1024),
        },
        tethered: RamSplit {
            stacks: Stacks::Single,
            rust_heap: 128 * 1024,
            gc_heap: GcHeap::Fixed(320 * 1024),
        },
    },
    run: RunTime {
        repl: ReplLimits {
            max_depth: 32,
            stack_margin: 6 * 1024,
            eval_stack: 20 * 1024,
            heap_reserve: 48 * 1024,
        },
        images: ImageLimits {
            max_ram_image: 32 * 1024,
            repl_budget: 16 * 1024,
            install_headroom: 16 * 1024,
            rust_heap_limit: RUST_HEAP_LIMIT,
        },
        led: Some(PICO_LED),
        pins: PICO_PINS,
        clock_hz: 150_000_000,
        bootsel: BOOTSEL,
    },
    usb: Usb {
        vid: 0x1209,
        pid: 0x0001,
        manufacturer: "microraku",
        product: "microraku-pico2",
        serial: Serial::ChipId,
    },
    bootsel_how: "hold BOOTSEL while plugging it in",
};
const _: () = PICO2.validate();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pico2_keeps_todays_values() {
        let b = PICO2;
        assert_eq!(b.chip, Chip::Rp2350);
        assert!(b.link.flash == layout::RP2350);
        assert_eq!(b.gc_heap(Profile::Full), Some(320 * 1024));
        assert_eq!(b.ram(Profile::Full).rust_heap, 128 * 1024);
        assert_eq!(b.ram(Profile::Full).stacks, Stacks::Single);
        assert_eq!(b.run.repl.max_depth, 32);
        assert_eq!(b.run.repl.stack_margin, 6 * 1024);
        assert_eq!(b.run.repl.eval_stack, 20 * 1024);
        assert_eq!(b.run.repl.heap_reserve, 48 * 1024);
        assert_eq!(b.run.images.max_ram_image, 32 * 1024);
        assert_eq!(b.run.images.repl_budget, 16 * 1024);
        assert_eq!(b.run.images.install_headroom, 16 * 1024);
        assert_eq!(b.usb.product, "microraku-pico2");
        assert_eq!(b.usb.serial, Serial::ChipId);
        assert_eq!(b.run.bootsel, BOOTSEL);
    }
}
