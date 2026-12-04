//! The run-time half of a board definition (ADR 0014 D6), shared by every
//! port (ADR 0018 D3): the standalone REPL's and the images' limits, the
//! LED, the named pins (`LED`, `TEST0`, `TEST1`, `GP0`...), the clock and
//! what `:bootsel` says, plus the **Rust-heap contract** every board's RAM
//! split must keep. Each port's logic crate keeps its chips and the
//! link-time half (flash plan, boot block, RAM split, USB identity) and
//! embeds a [`RunTime`] in its own `BoardDef` (`rp2_logic::boards`).
//!
//! Every board and the host keep the same global names: boards differ in
//! values, never in names (ADR 0014 D6), so one VM build id serves every
//! board of a checkout. Names are resolved at run time
//! ([`RunTime::pin`], through `vm_core::BoardIdentity::pin`).
//!
//! **The Rust-heap contract** (ADR 0014 D3), [`RunTime::check_rust_heap`]
//! for every RAM split against the stated idle figure [`RUST_HEAP_IDLE`]:
//! a program the host accepts may use [`RUST_HEAP_LIMIT`] of Rust heap for
//! native temporaries while the board holds its RAM image in the same
//! heap, so `Rust heap − idle − max_ram_image ≥ rust_heap_limit`; and the
//! standalone REPL keeps its reserve, `Rust heap − idle ≥ heap_reserve`.

/// Rust heap in use once a VM has booted, the figure every definition's
/// contract is checked against: the larger of the QEMU tether firmware's
/// two lanes (`--info` `rust-heap-used` right after boot, with the
/// prelude), measured 2026-12-03 (11,913 after M6, 11,885 at M6 step 4).
/// `tools/test-qemu-tether` check 1 fails when a lane's booted firmware
/// uses more, and `budgets.toml [qemu] rust-heap-idle-v6m` holds the v6m
/// figure exactly, so growth shows before it eats the contract's margins.
/// It was 47,129 B before the boot-RAM cuts of M6 step 4 (ADR 0014 D3: 256
/// roots, the natives and global names as tables in flash). Raised on
/// 2026-12-03 by +52 B to 11,965 (ADR 0015 step "metrics first"): the
/// prelude's fourth image, the built-in `GC` module, and `class VM`.
/// Raised on 2026-12-03 by +16 B to 11,981 (ADR 0015 step 2):
/// `GC::threshold` and `GC::idle` (the M33 lane read 11,981, now the
/// larger). Raised on 2026-12-03 by +952 B to 12,933 (ADR 0015 step 3,
/// D7): the immortal and dirty bitmaps of the sealed boot prefix (1 bit
/// each per block below `boot_top`, 3,790 blocks; the ADR's ESTIMATE was
/// +~940). Raised on 2026-12-03 by the merge of ADR 0016's constants
/// track: +36 B (step 2: the prelude's `&__const-positional`,
/// `&__const-associative` and `Map.new`, their globals and inline-cache
/// slots) and +4 B (step 8: the `HELLO` reply the runtime keeps encoded
/// gained `max_ram_image`, D8). Moved here from `rp2_logic::boards` on
/// 2026-12-04 (ADR 0018 D3); it is the Thumb figure until tier 1 measures
/// `rust_heap_idle` per architecture (ADR 0018 D7).
pub const RUST_HEAP_IDLE: u32 = 12_973;

/// Rust heap a program may use for native temporaries: what the host
/// enforces (`MICRORAKU_RUST_HEAP_LIMIT`, the justfile's `spec`,
/// `runners.toml [qemu] rust_heap_limit`).
pub const RUST_HEAP_LIMIT: u32 = 32 * 1024;

/// The standalone REPL's limits (ADR 0012's constants, per board since
/// ADR 0014 D3; `board_runtime::Config` fields).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "debug"), derive(Debug))]
pub struct ReplLimits {
    /// Nesting the board's parser accepts (the language limit, with its
    /// message; the host's is 48).
    pub max_depth: u32,
    /// Stack kept below the stack-check floor for what runs between two
    /// polls, bytes.
    pub stack_margin: u32,
    /// Stack that must be free before compile-time code runs, bytes.
    pub eval_stack: u32,
    /// Rust heap the REPL keeps free for compiling, bytes.
    pub heap_reserve: u32,
}

/// Program image limits (`board_runtime::Config` fields).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "debug"), derive(Debug))]
pub struct ImageLimits {
    /// Largest program or REPL line accepted into RAM, bytes.
    pub max_ram_image: u32,
    /// RAM all REPL lines of one tethered session may use, bytes.
    pub repl_budget: u32,
    /// Rust heap that must stay free after an installed program loads.
    pub install_headroom: u32,
    /// Rust heap a program may use for native temporaries (also read by
    /// the host tools).
    pub rust_heap_limit: u32,
}

/// The board's LED, the capability `Pin.new('LED', :out)` names (ADR 0014
/// D6, ADR 0018 D11): for `LED`, high means on whatever the wiring.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "debug"), derive(Debug))]
pub enum Led {
    /// A plain LED on a GPIO. With `active_low` the GPIO sinks it (the
    /// XIAO ESP32S3's): `LED` then inverts writes and reads, while the pin
    /// by number stays raw. The Picos' LED is active high.
    Gpio {
        /// The GPIO.
        gpio: u8,
        /// Lit when the GPIO is low.
        active_low: bool,
    },
    /// An addressable RGB LED (WS2812) whose data line is on a GPIO (the
    /// ESP32 DevKits'): `LED` is a virtual pin the firmware drives (on is
    /// a fixed dim white); reads return the last written level.
    Ws2812 {
        /// The data GPIO.
        gpio: u8,
    },
}

impl Led {
    /// The GPIO the LED is on (its data line for a WS2812).
    pub const fn gpio(self) -> u8 {
        match self {
            Led::Gpio { gpio, .. } | Led::Ws2812 { gpio } => gpio,
        }
    }
}

/// What a pin name means on a board ([`RunTime::pin`]).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "debug"), derive(Debug))]
pub enum PinName {
    /// A GPIO, used as is (a header pin, a test pin, a plain active-high
    /// LED).
    Gpio(u8),
    /// The LED when it is not a plain active-high GPIO: only the port's
    /// `Pins` knows how to drive it (a pseudo pin id of its own).
    Led(Led),
}

/// The board's named pins besides `LED`.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "debug"), derive(Debug))]
pub struct Pins {
    /// The prefix of the header pins' names (`GP` on the Picos: `GP0` up
    /// to `GP<last>`).
    pub prefix: &'static str,
    /// The last GPIO with a name.
    pub last: u8,
    /// `TEST0` and `TEST1` (ADR 0018 D11): two GPIOs the board leaves
    /// unconnected, which `t/hw`'s untagged edge and latency programs
    /// drive through their pulls (GPIO 2 and 3 on the Picos and in
    /// `hal-fake`).
    pub test: [u8; 2],
}

/// The run-time part of a board definition: values the firmware reads
/// (the schema of a later board blob).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "debug"), derive(Debug))]
pub struct RunTime {
    /// The standalone REPL's limits.
    pub repl: ReplLimits,
    /// Program image limits.
    pub images: ImageLimits,
    /// The LED, if the board has one the firmware can drive.
    pub led: Option<Led>,
    /// The named pins.
    pub pins: Pins,
    /// System clock, Hz.
    pub clock_hz: u32,
    /// What the REPL's `:bootsel` prints (`board_runtime::BoardInfo`):
    /// before the board reboots into its USB bootloader, or how to reach
    /// it on a board whose firmware cannot (an ESP board enters download
    /// mode through espflash's reset, ADR 0018 D5).
    pub bootsel: &'static str,
}

impl RunTime {
    /// What `name` means on this board: `LED`, `TEST0`, `TEST1`, or the
    /// prefix and a GPIO number up to [`Pins::last`] (no sign, no leading
    /// zero).
    pub fn pin(&self, name: &str) -> Option<PinName> {
        match name {
            "LED" => {
                return self.led.map(|led| match led {
                    Led::Gpio {
                        gpio,
                        active_low: false,
                    } => PinName::Gpio(gpio),
                    other => PinName::Led(other),
                })
            }
            "TEST0" => return Some(PinName::Gpio(self.pins.test[0])),
            "TEST1" => return Some(PinName::Gpio(self.pins.test[1])),
            _ => {}
        }
        let digits = name.strip_prefix(self.pins.prefix)?;
        if digits.is_empty() || digits.len() > 2 || (digits.len() > 1 && digits.starts_with('0')) {
            return None;
        }
        let mut n: u8 = 0;
        for b in digits.bytes() {
            if !b.is_ascii_digit() {
                return None;
            }
            n = n * 10 + (b - b'0');
        }
        (n <= self.pins.last).then_some(PinName::Gpio(n))
    }

    /// The port-neutral checks of a definition (call in a `const`, with
    /// the chip's own checks next to it): the nesting limit, the host's
    /// Rust-heap limit, the named pins.
    pub const fn validate(&self) {
        assert!(
            self.repl.max_depth >= 16 && self.repl.max_depth <= 48,
            "max_depth out of range"
        );
        assert!(
            self.images.rust_heap_limit == RUST_HEAP_LIMIT,
            "the host enforces RUST_HEAP_LIMIT"
        );
        assert!(!self.pins.prefix.is_empty(), "pin names need a prefix");
        let [t0, t1] = self.pins.test;
        assert!(
            t0 != t1 && t0 <= self.pins.last && t1 <= self.pins.last,
            "TEST0 and TEST1 are two named GPIOs"
        );
        if let Some(led) = self.led {
            let g = led.gpio();
            assert!(g != t0 && g != t1, "a test pin is the LED");
        }
        assert!(!self.bootsel.is_empty(), "`:bootsel` needs its sentence");
    }

    /// The Rust-heap contract (ADR 0014 D3) for a RAM split with
    /// `rust_heap` bytes of Rust heap; `standalone` for a build with the
    /// standalone REPL, which also keeps its reserve. Call in a `const`.
    pub const fn check_rust_heap(&self, rust_heap: u32, standalone: bool) {
        let free = match rust_heap.checked_sub(RUST_HEAP_IDLE + self.images.max_ram_image) {
            Some(f) => f,
            None => panic!("Rust heap smaller than idle + max_ram_image"),
        };
        assert!(
            free >= self.images.rust_heap_limit,
            "Rust heap - idle - max_ram_image < rust_heap_limit"
        );
        if standalone {
            assert!(
                rust_heap - RUST_HEAP_IDLE >= self.repl.heap_reserve,
                "Rust heap - idle < the REPL's heap reserve"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PICO_LIKE: RunTime = RunTime {
        repl: ReplLimits {
            max_depth: 20,
            stack_margin: 2048,
            eval_stack: 15 * 1024,
            heap_reserve: 40 * 1024,
        },
        images: ImageLimits {
            max_ram_image: 16 * 1024,
            repl_budget: 16 * 1024,
            install_headroom: 16 * 1024,
            rust_heap_limit: RUST_HEAP_LIMIT,
        },
        led: Some(Led::Gpio {
            gpio: 25,
            active_low: false,
        }),
        pins: Pins {
            prefix: "GP",
            last: 28,
            test: [2, 3],
        },
        clock_hz: 125_000_000,
        bootsel: "rebooting",
    };
    const _: () = PICO_LIKE.validate();
    const _: () = PICO_LIKE.check_rust_heap(64 * 1024, true);

    #[test]
    fn named_pins() {
        let b = PICO_LIKE;
        assert_eq!(b.pin("LED"), Some(PinName::Gpio(25)));
        assert_eq!(b.pin("TEST0"), Some(PinName::Gpio(2)));
        assert_eq!(b.pin("TEST1"), Some(PinName::Gpio(3)));
        assert_eq!(b.pin("GP0"), Some(PinName::Gpio(0)));
        assert_eq!(b.pin("GP28"), Some(PinName::Gpio(28)));
        for bad in [
            "GP29", "GP", "GP01", "GP+5", "GP-1", "GP100", "led", "25", "TEST2", "test0", "GPIO1",
        ] {
            assert_eq!(b.pin(bad), None, "{bad}");
        }
    }

    #[test]
    fn other_leds_and_prefixes() {
        let mut b = PICO_LIKE;
        b.pins = Pins {
            prefix: "GPIO",
            last: 48,
            test: [4, 5],
        };
        b.led = Some(Led::Ws2812 { gpio: 38 });
        b.validate();
        assert_eq!(b.pin("LED"), Some(PinName::Led(Led::Ws2812 { gpio: 38 })));
        assert_eq!(b.pin("GPIO48"), Some(PinName::Gpio(48)));
        assert_eq!(b.pin("GPIO49"), None);
        assert_eq!(b.pin("GP4"), None);
        assert_eq!(b.pin("TEST0"), Some(PinName::Gpio(4)));
        let low = Led::Gpio {
            gpio: 21,
            active_low: true,
        };
        b.led = Some(low);
        assert_eq!(b.pin("LED"), Some(PinName::Led(low)));
        assert_eq!(low.gpio(), 21);
        b.led = None;
        assert_eq!(b.pin("LED"), None);
    }

    /// The contract, written out (the `const` checks enforce it; this shows
    /// the margins of a 64 KiB Rust heap with 16 KiB images).
    #[test]
    fn rust_heap_contract_margins() {
        assert_eq!(64 * 1024 - RUST_HEAP_IDLE - 16 * 1024, 36_179);
        assert_eq!(36_179 - RUST_HEAP_LIMIT, 3_411, "above the 32 KiB limit");
        assert_eq!(64 * 1024 - RUST_HEAP_IDLE, 52_563);
        let r = std::panic::catch_unwind(|| PICO_LIKE.check_rust_heap(48 * 1024, false));
        assert!(r.is_err(), "48 KiB leaves less than the limit");
        let r = std::panic::catch_unwind(|| {
            let mut b = PICO_LIKE;
            b.repl.heap_reserve = 60 * 1024;
            b.check_rust_heap(64 * 1024, true)
        });
        assert!(r.is_err(), "the REPL's reserve");
        let r = std::panic::catch_unwind(|| {
            let mut b = PICO_LIKE;
            b.pins.test = [25, 3];
            b.validate()
        });
        assert!(r.is_err(), "a test pin on the LED");
    }
}
