//! The QEMU board as a `board_runtime::Platform`: thin glue between the
//! shared board runtime (`ports/common/runtime`, host-tested) and this
//! machine's parts.
//!
//! | Runtime part | Here |
//! | --- | --- |
//! | HAL | [`TetherHal`]: the suite firmware's simulated board (`crate::board`: 30 pins, 16 HAL timers on the TIMER1 alarm interrupt, the `EventRing`), plus an optional pin trace |
//! | Transport | [`crate::uart::Uart0`] (RX interrupt into a ring) |
//! | Flash | [`crate::flash::QemuFlash`] (NOR emulated over file-backed PSRAM) |
//! | `run_slice` | [`run_slice`], placed in RAM like the suite firmware's |
//! | `wait` / `idle` | `board::wait_live` / `board::idle`: check and WFI in one critical section, woken by the alarm or by UART input |
//! | clock | the polled TIMER0 counter (`crate::cycles`), real time (no `-icount`) |
//! | `reset` | `SYSRESETREQ`: QEMU resets the machine and reloads the ELFs; the flash file keeps its contents |

use board_runtime::{BoardInfo, Platform, RtHal, RustHeap};
use hal::{
    Clock, Console, Edges, Event, Events, HalError, Mmio, PinId, PinMode, Pins, Pull, SourceId,
    TimerId, Timers, Uart, Wake,
};
use port_common::timeline::Table;
use vm_core::{PauseClock, Status, Vm};

use crate::board;
use crate::cycles::{self, COUNTS_PER_US};
use crate::flash::QemuFlash;
use crate::heap;
use crate::semi::Line;
use crate::stackmeter;
use crate::uart::{self, Uart0};

/// The board's name in `HELLO`, the banner and `INFO`.
pub const BOARD_NAME: &str = crate::arch::machine_name!();

/// The QEMU board.
pub struct Qemu {
    /// Its name for `HELLO`, the banner and `INFO`: [`BOARD_NAME`], with
    /// safe boot's note after a crash (`crate::safeboot::board_name`).
    pub name: &'static str,
}

/// The VM-facing HAL: the simulated board of `crate::board`.
pub struct TetherHal {
    /// Print every output write on the debug channel, as `microraku
    /// --trace-pins` prints them on the host.
    pub trace_pins: bool,
    /// Print the stack and Rust-heap peaks at the end of every job.
    pub trace_mem: bool,
}

impl TetherHal {
    fn wrote(&self, pin: PinId, high: bool) {
        if self.trace_pins {
            Line::new()
                .dec(board::now_us())
                .str(" pin.set pin=")
                .dec(u64::from(pin))
                .str(if high { " level=1" } else { " level=0" })
                .send();
        }
    }
}

impl Clock for TetherHal {
    fn now_us(&self) -> u64 {
        board::now_us()
    }
}

impl Pins for TetherHal {
    fn pin_configure(&mut self, pin: PinId, mode: PinMode, pull: Pull) -> Result<(), HalError> {
        board::pin_configure(pin, mode, pull)
    }

    fn pin_set(&mut self, pin: PinId, high: bool) -> Result<(), HalError> {
        board::pin_set(pin, high)?;
        self.wrote(pin, high);
        Ok(())
    }

    fn pin_read(&mut self, pin: PinId) -> Result<bool, HalError> {
        board::pin_read(pin)
    }

    fn pin_toggle(&mut self, pin: PinId) -> Result<bool, HalError> {
        let high = board::pin_toggle(pin)?;
        self.wrote(pin, high);
        Ok(high)
    }

    fn pin_listen(&mut self, pin: PinId, edges: Edges) -> Result<(), HalError> {
        board::pin_listen(pin, edges)
    }

    fn pin_pull(&mut self, pin: PinId, pull: Pull) -> Result<(), HalError> {
        board::pin_pull(pin, pull)
    }
}

impl Timers for TetherHal {
    fn timer_slots(&self) -> u16 {
        board::TIMER_SLOTS
    }

    fn timer_start(&mut self, id: TimerId, delay_us: u64, period_us: u64) -> Result<(), HalError> {
        board::timer_start(id, delay_us, period_us)
    }

    fn timer_cancel(&mut self, id: TimerId) -> Result<bool, HalError> {
        board::timer_cancel(id)
    }
}

impl Uart for TetherHal {}

/// The simulated RP2350 registers, as on the suite board.
impl Mmio for TetherHal {
    fn mmio_read32(&mut self, addr: u32) -> Result<u32, HalError> {
        board::mmio_read32(addr)
    }

    fn mmio_write32(&mut self, addr: u32, value: u32) -> Result<(), HalError> {
        let (mut wrote, levels) = board::mmio_write32(addr, value)?;
        // Pins in increasing order, as hal-fake logs them.
        while wrote != 0 {
            let pin = wrote.trailing_zeros() as PinId;
            self.wrote(pin, levels >> pin & 1 != 0);
            wrote &= wrote - 1;
        }
        Ok(())
    }
}

/// Unused: the board runtime routes program output itself (`RtHal`).
impl Console for TetherHal {
    fn console_write(&mut self, _bytes: &[u8]) {}
}

impl Events for TetherHal {
    fn poll_event(&mut self) -> Option<Event> {
        board::EVENTS.pop()
    }

    fn wait_for_event(&mut self, deadline_us: Option<u64>) -> Wake {
        board::wait_live(deadline_us, |_| false)
    }

    fn events_dropped(&self, source: SourceId) -> u32 {
        board::EVENTS.dropped(source)
    }

    fn events_dropped_untracked(&self) -> u32 {
        board::EVENTS.dropped_untracked()
    }
}

/// Runs up to `budget` interpreter steps: the dispatch loop instantiated
/// for this board's HAL inside a function in `.data`, which cortex-m-rt
/// copies to SRAM at reset (docs/design.md, "Interpreter placement"; the
/// suite firmware's `vm::run_slice` is its twin).
#[inline(never)]
#[link_section = ".data.ram_func.vm_run_slice"]
fn run_slice(vm: &mut Vm, hal: &mut RtHal<'_, Qemu>, budget: u32) -> Status {
    vm_core::run_loop(vm, hal, budget)
}

impl Platform for Qemu {
    type Hal = TetherHal;
    type Transport = Uart0;
    type Flash = QemuFlash;

    fn run_slice(vm: &mut Vm, hal: &mut RtHal<'_, Self>, budget: u32) -> Status {
        run_slice(vm, hal, budget)
    }

    fn wait(
        &mut self,
        _hal: &mut TetherHal,
        _transport: &mut Uart0,
        deadline: Option<u64>,
        wake_on_rx: bool,
    ) -> Wake {
        if wake_on_rx {
            board::wait_live(deadline, uart::input_in)
        } else {
            board::wait_live(deadline, |_| false)
        }
    }

    fn idle(&mut self, _hal: &mut TetherHal, _transport: &mut Uart0) {
        board::idle(uart::input_in);
    }

    fn now_us(&self) -> u64 {
        cycles::now() / COUNTS_PER_US
    }

    fn reset(&mut self) {
        crate::safeboot::reset_with(port_common::safeboot::Cause::Requested);
    }

    fn info(&self) -> BoardInfo {
        BoardInfo {
            name: self.name,
            firmware: env!("CARGO_PKG_VERSION"),
            identity: &crate::board::IDENTITY,
            bootsel: BoardInfo::NO_BOOTLOADER,
        }
    }

    fn rust_heap(&self) -> Option<RustHeap> {
        Some(heap::rust_heap())
    }

    /// `SP − floor`, the floor a linker symbol (ADR 0014 D1): the main
    /// stack's bottom (`_stack_end`, where `MSPLIM` is set), or on the v6m
    /// lane the thread stack's (`__microraku_thread_stack_bottom`, where
    /// `PSPLIM` is set). The standalone REPL's stack guard (ADR 0012).
    fn stack_free(&self) -> Option<usize> {
        Some(stackmeter::sp().saturating_sub(stackmeter::floor()))
    }

    fn stack_size(&self) -> Option<usize> {
        Some(stackmeter::size())
    }

    /// The handler stack's painted peak, on the split layout (the v6m
    /// lane, ADR 0014 D1).
    fn handler_stack_peak(&self) -> Option<usize> {
        stackmeter::split().then(stackmeter::handler_peak)
    }


    fn pause_clock(&self) -> Option<PauseClock> {
        Some(PauseClock {
            now: cycles::now,
            ticks_per_us: COUNTS_PER_US as u32,
        })
    }

    /// The HAL clock restarts at 0 and the simulated pins and timers are
    /// fresh, as for a new `microraku` process on the host (whose output
    /// and pin times the tests compare with).
    fn program_start(&mut self, _hal: &mut TetherHal) {
        board::start(Table::EMPTY, 0, 0);
    }

    /// Also the end of every job: with `trace-mem`, the memory peaks so
    /// far go to the debug channel.
    fn quiesce(&mut self, hal: &mut TetherHal) {
        board::quiesce();
        if hal.trace_mem {
            let h = heap::rust_heap();
            let line = Line::new()
                .str("# mem: stack-peak=")
                .dec(stackmeter::peak() as u64)
                .str("/")
                .dec(stackmeter::size() as u64)
                .str(" rust-heap-peak=")
                .dec(h.peak as u64)
                .str("/")
                .dec(h.size as u64);
            let line = if stackmeter::split() {
                line.str(" handler-stack-peak=")
                    .dec(stackmeter::handler_peak() as u64)
                    .str("/")
                    .dec(stackmeter::handler_size() as u64)
            } else {
                line
            };
            line.send();
        }
    }
}
