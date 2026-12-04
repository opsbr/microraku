//! `xtask board [NAME [KEY]]`: the rp2 board definitions
//! (`rp2_logic::boards`, ADR 0014 D6) for the shell tools, which cannot
//! read Rust constants: `tools/run-hw` takes the target, the Cargo
//! feature, the USB product string and the firmware's file name from here.
//!
//! Without a name, lists the boards; with a name, prints `KEY VALUE` lines;
//! with a key, prints that value alone.

use rp2_logic::boards::{self, BoardDef, GcHeap, Profile};

/// The keys and values of a board, in a stable order.
pub fn pairs(b: &BoardDef) -> Vec<(&'static str, String)> {
    let full = b.ram(Profile::Full);
    let repl = b.run.repl;
    let images = b.run.images;
    vec![
        ("name", b.name.to_string()),
        ("chip", b.chip.name().to_string()),
        ("target", b.chip.target().to_string()),
        ("feature", b.feature.to_string()),
        ("chip_feature", b.chip.feature().to_string()),
        ("probe_chip", b.chip.probe_chip().to_string()),
        ("uf2_family", b.chip.uf2_family_name().to_string()),
        ("usb_product", b.usb.product.to_string()),
        ("default_profile", b.default_profile.name().to_string()),
        ("elf", elf_name(b, Profile::Full)),
        ("elf_tethered", elf_name(b, Profile::Tethered)),
        ("flash_bytes", b.link.flash.flash_size.to_string()),
        ("firmware_bytes", b.link.flash.firmware.size.to_string()),
        ("rust_heap", full.rust_heap.to_string()),
        (
            "gc_heap",
            match full.gc_heap {
                GcHeap::Fixed(n) => n.to_string(),
                GcHeap::Rest => "rest".to_string(),
            },
        ),
        ("max_depth", repl.max_depth.to_string()),
        ("stack_margin", repl.stack_margin.to_string()),
        ("eval_stack", repl.eval_stack.to_string()),
        ("repl_heap_reserve", repl.heap_reserve.to_string()),
        ("max_ram_image", images.max_ram_image.to_string()),
        ("repl_budget", images.repl_budget.to_string()),
        ("install_headroom", images.install_headroom.to_string()),
        ("rust_heap_limit", images.rust_heap_limit.to_string()),
        // The idle figure every board's Rust-heap contract is checked
        // against (the same for every board); tools/test-qemu-tether
        // checks that the booted firmware stays within it.
        ("rust_heap_idle", boards::RUST_HEAP_IDLE.to_string()),
        ("clock_hz", b.run.clock_hz.to_string()),
        // The unconnected pins t/hw's untagged edge and latency programs
        // drive (`TEST0`, `TEST1`; ADR 0018 D11).
        (
            "test_pins",
            format!("{} {}", b.run.pins.test[0], b.run.pins.test[1]),
        ),
    ]
}

/// The file the tools copy a build to: `microraku-<board>[-tethered].elf`
/// (cargo names every build `microraku-rp2`).
pub fn elf_name(b: &BoardDef, p: Profile) -> String {
    match p {
        Profile::Full => format!("microraku-{}.elf", b.name),
        Profile::Tethered => format!("microraku-{}-tethered.elf", b.name),
    }
}

/// Runs the command; returns its output.
pub fn run(positional: &[String]) -> Result<String, String> {
    match positional {
        [] => Ok(boards::BOARDS
            .iter()
            .map(|b| format!("{} {}\n", b.name, b.chip.name()))
            .collect()),
        [name, rest @ ..] => {
            let b = boards::by_name(name).ok_or_else(|| {
                let known: Vec<&str> = boards::BOARDS.iter().map(|b| b.name).collect();
                format!("no board `{name}` (boards: {})", known.join(", "))
            })?;
            let pairs = pairs(b);
            match rest {
                [] => Ok(pairs.iter().map(|(k, v)| format!("{k} {v}\n")).collect()),
                [key] => pairs
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| format!("{v}\n"))
                    .ok_or_else(|| {
                        let keys: Vec<&str> = pairs.iter().map(|(k, _)| *k).collect();
                        format!("board {name} has no key `{key}` (keys: {})", keys.join(" "))
                    }),
                _ => Err("usage: board [NAME [KEY]]".to_string()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn lists_both_boards() {
        assert_eq!(run(&[]).unwrap(), "pico rp2040\npico2 rp2350\n");
    }

    #[test]
    fn pico2_values() {
        let get = |k| run(&s(&["pico2", k])).unwrap();
        assert_eq!(get("target"), "thumbv8m.main-none-eabihf\n");
        assert_eq!(get("feature"), "board-pico2\n");
        assert_eq!(get("probe_chip"), "RP235x\n");
        assert_eq!(get("uf2_family"), "rp2350-arm-s\n");
        assert_eq!(get("usb_product"), "microraku-pico2\n");
        assert_eq!(get("elf"), "microraku-pico2.elf\n");
        assert_eq!(get("elf_tethered"), "microraku-pico2-tethered.elf\n");
        assert_eq!(get("gc_heap"), "327680\n");
        assert_eq!(get("rust_heap_limit"), "32768\n");
        assert_eq!(get("max_depth"), "32\n");
        assert_eq!(get("test_pins"), "2 3\n");
    }

    #[test]
    fn pico_values() {
        let get = |k| run(&s(&["pico", k])).unwrap();
        assert_eq!(get("target"), "thumbv6m-none-eabi\n");
        assert_eq!(get("probe_chip"), "RP2040\n");
        assert_eq!(get("uf2_family"), "rp2040\n");
        assert_eq!(get("gc_heap"), "rest\n");
        assert_eq!(get("max_depth"), "20\n");
    }

    #[test]
    fn every_key_once_and_errors() {
        let all = run(&s(&["pico2"])).unwrap();
        assert!(all.starts_with("name pico2\nchip rp2350\n"));
        assert!(run(&s(&["pico3"]))
            .unwrap_err()
            .contains("boards: pico, pico2"));
        assert!(run(&s(&["pico2", "nope"]))
            .unwrap_err()
            .contains("no key `nope`"));
        assert!(run(&s(&["pico2", "a", "b"])).is_err());
        // The UF2 family names are ones `xtask uf2 --family` knows.
        for b in &boards::BOARDS {
            assert_eq!(
                crate::uf2::family(b.chip.uf2_family_name()),
                Ok(b.chip.uf2_family())
            );
        }
    }
}
