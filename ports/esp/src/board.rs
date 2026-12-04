//! [`EspBoard`]: the `board_runtime::Platform` of the ESP boards, and the
//! runtime's [`config`] from the board definition. What the board does is
//! the shared runtime's; this is how on these chips (as `ports/rp2`'s
//! `board.rs`).

use board_runtime::{BoardInfo, Config, Platform, RtHal, RustHeap};
use esp_logic::boards::Carve;
use hal::Wake;
use port_common::board::{ImageLimits, ReplLimits};
use port_common::layout::FlashPlan;
use vm_core::{PauseClock, Status, Vm};

use crate::clock;
use crate::console::{self, Console};
use crate::esphal::EspHal;
use crate::flash::EspFlash;
use crate::heap;
use crate::safeboot;
use crate::timers;
use crate::vm;
use crate::BOARD;

/// The board's flash plan.
pub const PLAN: FlashPlan = BOARD.link.flash;

/// The runtime's settings from the board definition (ADR 0014 D3, ADR 0018
/// D7: the REPL's and the images' limits per board).
pub fn config(autorun: bool) -> Config {
    const REPL: ReplLimits = crate::RUN.repl;
    const IMAGES: ImageLimits = crate::RUN.images;
    const CONFIG: Config = Config {
        max_ram_image: IMAGES.max_ram_image as usize,
        repl_budget: IMAGES.repl_budget as usize,
        install_headroom: IMAGES.install_headroom as usize,
        max_depth: REPL.max_depth,
        repl_heap_reserve: REPL.heap_reserve as usize,
        stack_margin: REPL.stack_margin as usize,
        eval_stack: REPL.eval_stack as usize,
        ..Config::DEFAULT
    };
    Config { autorun, ..CONFIG }
}

/// The board as programs see it (ADR 0014 D6): `Board::name()`,
/// `Board::chip()`, and its named pins (`LED`, `TEST0`, `TEST1`,
/// `GPIO0`...).
pub static IDENTITY: vm_core::BoardIdentity = vm_core::BoardIdentity {
    name: BOARD.name,
    chip: crate::CHIP.name(),
    pin: pin_named,
};

fn pin_named(name: &str) -> Option<hal::PinId> {
    match crate::RUN.pin(name)? {
        port_common::board::PinName::Gpio(n) => Some(hal::PinId::from(n)),
        port_common::board::PinName::Led(_) => Some(esp_logic::pins::LED_PIN),
    }
}

/// The board ([`BOARD`]).
pub struct EspBoard {
    info: BoardInfo,
    carve: Carve,
}

impl EspBoard {
    /// The platform, named for the banner, with the boot-time carve.
    pub fn new(info: BoardInfo, carve: Carve) -> EspBoard {
        EspBoard { info, carve }
    }
}

impl Platform for EspBoard {
    type Hal = EspHal;
    type Transport = Console;
    type Flash = EspFlash;

    fn run_slice(vm: &mut Vm, hal: &mut RtHal<'_, Self>, budget: u32) -> Status {
        safeboot::feed();
        vm::run_slice(vm, hal, budget)
    }

    fn wait(
        &mut self,
        _hal: &mut EspHal,
        transport: &mut Console,
        deadline: Option<u64>,
        wake_on_rx: bool,
    ) -> Wake {
        timers::sleep(deadline, |cs| wake_on_rx && transport.input_pending(cs))
    }

    fn now_us(&self) -> u64 {
        clock::raw_us()
    }

    fn reset(&mut self) {
        // Let the reply or "resetting" reach the host first (bounded).
        console::drain(100_000);
        safeboot::requested_reset()
    }

    // `reboot_to_bootloader`: the default (returns). ESP boards enter
    // download mode through espflash's reset; `FORCE_DOWNLOAD_BOOT` sticks
    // across resets (ADR 0018 D5), and `:bootsel` says so.

    fn info(&self) -> BoardInfo {
        self.info
    }

    fn rust_heap(&self) -> Option<RustHeap> {
        Some(heap::usage())
    }

    /// `SP − floor`, the floor the stack's carved bottom (the guard's top,
    /// ADR 0018 D9): the standalone REPL's stack check (ADR 0012).
    fn stack_free(&self) -> Option<usize> {
        Some((crate::chip::stack_pointer() as usize).saturating_sub(self.carve.stack.base as usize))
    }

    fn stack_size(&self) -> Option<usize> {
        Some(self.carve.stack.size as usize)
    }

    fn idle_us(&self) -> Option<u64> {
        Some(timers::idle_us())
    }

    fn pause_clock(&self) -> Option<PauseClock> {
        Some(PauseClock {
            now: clock::raw_us,
            ticks_per_us: 1,
        })
    }

    fn program_start(&mut self, hal: &mut EspHal) {
        clock::rebase();
        hal.reset_pins();
    }

    fn quiesce(&mut self, hal: &mut EspHal) {
        hal.quiesce();
    }
}
