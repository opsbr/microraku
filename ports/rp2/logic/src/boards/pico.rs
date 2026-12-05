use super::*;

/// The Raspberry Pi Pico (RP2040), ADR 0014 D3 and D6. The RAM split is
/// the one after the boot-RAM cuts (M6 step 4): a 64 KiB Rust heap in both
/// profiles, the GC heap the rest. The firmware is built since M6 step 5
/// (static RAM 25,072 B, so a GC heap of 141,840 B in the full profile
/// and 154,144 B tethered), but has not run on a Pico 1: everything it
/// does on silicon is UNVERIFIED. The QEMU v6m tether firmware runs with
/// this definition (`ports/qemu/build.rs`, M6 step 3), which measured on
/// ARMv6-M code: the deepest compile at `max_depth` 20 takes 27.9 KB of
/// the 32 KiB thread stack; compile-time code needs up to 11.2 KB of
/// stack once it starts (`eval_stack` = that + 4 KiB); 79,296 B of GC
/// heap are free after boot (with the QEMU board's statics).
pub const PICO: BoardDef = BoardDef {
    name: "pico",
    feature: "board-pico",
    chip: Chip::Rp2040,
    default_profile: Profile::Full,
    link: LinkTime {
        flash: layout::PICO,
        boot: Boot::Boot2W25q080,
        full: RamSplit {
            stacks: Stacks::Split {
                thread: 32 * 1024,
                handler: 4 * 1024,
                guard: 1024,
            },
            rust_heap: 64 * 1024,
            gc_heap: GcHeap::Rest,
        },
        tethered: RamSplit {
            stacks: Stacks::Split {
                thread: 20 * 1024,
                handler: 4 * 1024,
                guard: 1024,
            },
            rust_heap: 64 * 1024,
            gc_heap: GcHeap::Rest,
        },
    },
    run: RunTime {
        repl: ReplLimits {
            max_depth: 20,
            stack_margin: 2 * 1024,
            eval_stack: 15 * 1024,
            heap_reserve: 40 * 1024,
        },
        images: ImageLimits {
            max_ram_image: 16 * 1024,
            repl_budget: 16 * 1024,
            install_headroom: 16 * 1024,
            rust_heap_limit: RUST_HEAP_LIMIT,
        },
        led: Some(PICO_LED),
        pins: PICO_PINS,
        clock_hz: 125_000_000,
        bootsel: BOOTSEL,
    },
    usb: Usb {
        vid: 0x1209,
        pid: 0x0001,
        manufacturer: "microraku",
        product: "microraku-pico",
        serial: Serial::FlashUniqueId,
    },
    bootsel_how: "hold BOOTSEL while plugging it in",
};
const _: () = PICO.validate();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pico_follows_adr_0014() {
        let b = PICO;
        assert_eq!(b.chip, Chip::Rp2040);
        assert!(b.link.flash == layout::PICO);
        assert_eq!(b.link.boot.feature(), Some("boot2-w25q080"));
        assert_eq!(
            b.ram(Profile::Full).stacks,
            Stacks::Split {
                thread: 32 * 1024,
                handler: 4 * 1024,
                guard: 1024
            }
        );
        assert_eq!(b.gc_heap(Profile::Full), None);
        let Stacks::Split { thread, .. } = b.ram(Profile::Tethered).stacks else {
            panic!("split stacks");
        };
        assert_eq!(thread, 20 * 1024);
        assert_eq!(b.run.repl.max_depth, 20);
        assert_eq!(b.run.repl.stack_margin, 2 * 1024);
        assert_eq!(b.run.repl.eval_stack, 15 * 1024);
        assert_eq!(b.run.repl.heap_reserve, 40 * 1024);
        assert_eq!(b.run.images.max_ram_image, 16 * 1024);
        assert_eq!(b.usb.product, "microraku-pico");
        assert_eq!(b.usb.serial, Serial::FlashUniqueId);
        assert_eq!(b.run.clock_hz, 125_000_000);
    }

    #[test]
    fn the_picos_split_map() {
        let m = PICO.split_map(Profile::Full).unwrap();
        assert_eq!(m.low_guard, 0x1FFF_E000);
        assert_eq!(m.thread_bottom, 0x2000_0000);
        assert_eq!(m.thread_top, 0x2000_8000);
        assert_eq!(m.guard, 0x2004_0C00);
        assert_eq!(m.handler_bottom, 0x2004_1000);
        assert_eq!(m.handler_top, 0x2004_2000);
        let t = PICO.split_map(Profile::Tethered).unwrap();
        assert_eq!(t.thread_top, 0x2000_5000);
        assert_eq!((t.guard, t.handler_bottom), (m.guard, m.handler_bottom));
        assert!(PICO2.split_map(Profile::Full).is_none());
        // Both guards are MPU regions (PMSAv6: a power of two, aligned).
        assert!(crate::mpu::no_access(0, m.low_guard, LOW_GUARD).is_some());
        assert!(crate::mpu::no_access(1, m.guard, m.handler_bottom - m.guard).is_some());
    }
}
