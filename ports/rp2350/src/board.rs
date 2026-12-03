//! [`Pico2`]: the `board_runtime::Platform` of the Pico 2. Everything about
//! *what* the board does (boot, console, tether server, jobs, install) is
//! the shared runtime's, tested on the host; this is *how* on this chip.

use board_runtime::{BoardInfo, Platform, RtHal, RustHeap};
use hal::Wake;
use vm_core::{PauseClock, Status, Vm};

use crate::clock;
use crate::flash::PicoFlash;
use crate::heap;
use crate::picohal::PicoHal;
use crate::safeboot;
use crate::timers;
use crate::usb::{self, UsbTransport};
use crate::vm;

/// The Pico 2 (RP2350A).
pub struct Pico2 {
    info: BoardInfo,
}

impl Pico2 {
    /// The platform, named for the banner (see `safeboot::board_name`).
    pub fn new(info: BoardInfo) -> Pico2 {
        Pico2 { info }
    }
}

impl Platform for Pico2 {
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

    /// `SP − MSPLIM`: the standalone REPL's stack guard (ADR 0012).
    fn stack_free(&self) -> Option<usize> {
        let sp = cortex_m::register::msp::read() as usize;
        let limit = cortex_m::register::msplim::read() as usize;
        Some(sp.saturating_sub(limit))
    }

    fn stack_size(&self) -> Option<usize> {
        Some(safeboot::stack_size())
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
