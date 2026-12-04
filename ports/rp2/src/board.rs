//! [`Rp2Board`]: the `board_runtime::Platform` of the rp2 boards, and the
//! runtime's [`config`] from the board definition. Everything about
//! *what* the board does (boot, console, tether server, jobs, install) is
//! the shared runtime's, tested on the host; this is *how* on this chip.

use board_runtime::{BoardInfo, Config, Platform, RtHal, RustHeap};
use hal::Wake;
use vm_core::{PauseClock, Status, Vm};

use crate::chip;
use crate::clock;
use crate::flash::PicoFlash;
use crate::heap;
use crate::picohal::PicoHal;
use crate::safeboot;
use crate::timers;
use crate::usb::{self, UsbTransport};
use crate::vm;

use port_common::layout::FlashPlan;
use rp2_logic::boards::{ImageLimits, ReplLimits};

pub use crate::{BOARD, CHIP};

/// The board's flash plan. Values used at run time are taken from the
/// board definition through `const` items like this one: a field read
/// straight off the `BOARD` constant in a function makes the whole
/// definition a constant in flash.
pub const PLAN: FlashPlan = BOARD.link.flash;

/// The runtime's settings from the board definition (ADR 0014 D3: the
/// REPL's and the images' limits are per board).
pub fn config(autorun: bool) -> Config {
    const REPL: ReplLimits = BOARD.run.repl;
    const IMAGES: ImageLimits = BOARD.run.images;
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

/// The board as programs see it (ADR 0014 D6): `Board::name()` and
/// `Board::chip()` from the board definition, and its named pins (`LED`,
/// `TEST0`, `TEST1`, `GP0`...) for `Pin.new('LED', :out)`.
pub static IDENTITY: vm_core::BoardIdentity = vm_core::BoardIdentity {
    name: BOARD.name,
    chip: CHIP.name(),
    pin: pin_named,
};

fn pin_named(name: &str) -> Option<hal::PinId> {
    BOARD.pin(name).map(hal::PinId::from)
}

/// The board ([`BOARD`]).
pub struct Rp2Board {
    info: BoardInfo,
}

impl Rp2Board {
    /// The platform, named for the banner (see `safeboot::board_name`).
    pub fn new(info: BoardInfo) -> Rp2Board {
        Rp2Board { info }
    }
}

impl Platform for Rp2Board {
    type Hal = PicoHal;
    type Transport = UsbTransport;
    type Flash = PicoFlash;

    fn run_slice(vm: &mut Vm, hal: &mut RtHal<'_, Self>, budget: u32) -> Status {
        safeboot::feed();
        vm::run_slice(vm, hal, budget)
    }

    fn wait(
        &mut self,
        _hal: &mut PicoHal,
        transport: &mut UsbTransport,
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
        usb::drain(100_000);
        safeboot::requested_reset()
    }

    fn reboot_to_bootloader(&mut self) {
        usb::drain(100_000);
        safeboot::reboot_to_bootsel()
    }

    fn info(&self) -> BoardInfo {
        self.info
    }

    fn rust_heap(&self) -> Option<RustHeap> {
        Some(heap::usage())
    }

    /// `SP − floor`, the floor a linker symbol (`chip::stack_floor`; on
    /// the RP2350 `_stack_end`, where `MSPLIM` also points; on the RP2040
    /// `__microraku_thread_stack_bottom`, the start of SRAM): the
    /// standalone REPL's stack check (ADR 0012 R3, ADR 0014 D1).
    fn stack_free(&self) -> Option<usize> {
        Some(chip::stack_pointer().saturating_sub(chip::stack_floor()))
    }

    fn stack_size(&self) -> Option<usize> {
        Some(safeboot::stack_size())
    }

    /// The RP2040's handler stack (MSP) peak since boot, from its paint
    /// (`chip::handler_stack_peak`); the RP2350 has one stack.
    fn handler_stack_peak(&self) -> Option<usize> {
        chip::handler_stack_peak()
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

    fn program_start(&mut self, hal: &mut PicoHal) {
        clock::rebase();
        hal.reset_pins();
    }

    fn quiesce(&mut self, hal: &mut PicoHal) {
        hal.quiesce();
    }
}
