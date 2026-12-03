//! [`PicoHal`]: the VM-facing HAL of the rp2 boards (ADR 0005), thin glue over
//! the host-tested logic in `rp2-logic`:
//!
//! | Trait | Here |
//! | --- | --- |
//! | `Clock` | microseconds since the program started (`crate::clock`) |
//! | `Pins` | GPIO 0..29 (`rp2_logic::pins::PinBank` over `crate::pins::RegIo`); the LED is GPIO 25 |
//! | `Timers` | 16 HAL timers (`crate::timers`), firing through the system timer's alarm (`TIMER0` on the RP2350, `TIMER` on the RP2040) |
//! | `Events` | the ring the timer and edge tasks fill (`crate::events`); sleep in WFI (`crate::timers::sleep`) |
//! | `Mmio` | 32-bit access to an allow-list of SIO, `IO_BANK0`, `PADS_BANK0`, timer and `PWM` registers (`rp2_logic::mmio`, the board's chip's table: `RP2350` or `RP2040`) |
//! | `Console` | unused: the board runtime routes program output itself (`board_runtime::RtHal`) |
//! | `Uart` | unsupported (the trait defaults) |

use hal::{
    Clock, Console, Edges, Event, Events, HalError, Mmio, PinId, PinMode, Pins, Pull, SourceId,
    TimerId, Timers, Uart, Wake,
};
use rp2_logic::mmio::Access;

use crate::clock;
use crate::events::{InCs, EVENTS};
use crate::pins::{RegIo, BANK};
use crate::timers::{self, TIMER_SLOTS};
use crate::CHIP;

/// The board's HAL.
pub struct PicoHal {
    io: RegIo,
}

impl PicoHal {
    /// The HAL over GPIO 0..29.
    pub fn new(io: RegIo) -> PicoHal {
        PicoHal { io }
    }

    /// After a job: stops pin listening (configurations and levels stay,
    /// for the REPL that goes on in the job's VM). The runtime has
    /// cancelled every timer already.
    pub fn quiesce(&mut self) {
        critical_section::with(|cs| {
            BANK.borrow_ref_mut(cs)
                .stop_listening(&mut self.io, &mut InCs(cs))
        });
    }

    /// Before a program starts in a fresh VM: also forgets every pin's
    /// configuration (levels stay), so it starts from a fresh HAL as on
    /// the host.
    pub fn reset_pins(&mut self) {
        critical_section::with(|cs| BANK.borrow_ref_mut(cs).reset(&mut self.io, &mut InCs(cs)));
    }
}

impl Clock for PicoHal {
    fn now_us(&self) -> u64 {
        clock::hal_us()
    }
}

impl Pins for PicoHal {
    fn pin_configure(&mut self, pin: PinId, mode: PinMode, pull: Pull) -> Result<(), HalError> {
        critical_section::with(|cs| {
            BANK.borrow_ref_mut(cs)
                .configure(&mut self.io, &mut InCs(cs), pin, mode, pull)
        })
    }

    fn pin_set(&mut self, pin: PinId, high: bool) -> Result<(), HalError> {
        critical_section::with(|cs| BANK.borrow_ref_mut(cs).set(&mut self.io, pin, high))
    }

    fn pin_read(&mut self, pin: PinId) -> Result<bool, HalError> {
        critical_section::with(|cs| BANK.borrow_ref(cs).read(&self.io, pin))
    }

    fn pin_toggle(&mut self, pin: PinId) -> Result<bool, HalError> {
        critical_section::with(|cs| BANK.borrow_ref_mut(cs).toggle(&mut self.io, pin))
    }

    fn pin_listen(&mut self, pin: PinId, edges: Edges) -> Result<(), HalError> {
        critical_section::with(|cs| {
            BANK.borrow_ref_mut(cs)
                .listen(&mut self.io, &mut InCs(cs), pin, edges)
        })
    }

    fn pin_pull(&mut self, pin: PinId, pull: Pull) -> Result<(), HalError> {
        critical_section::with(|cs| BANK.borrow_ref(cs).pull(&mut self.io, pin, pull))
    }
}

impl Timers for PicoHal {
    fn timer_slots(&self) -> u16 {
        TIMER_SLOTS as u16
    }

    fn timer_start(&mut self, id: TimerId, delay_us: u64, period_us: u64) -> Result<(), HalError> {
        timers::start(id, delay_us, period_us)
    }

    fn timer_cancel(&mut self, id: TimerId) -> Result<bool, HalError> {
        timers::cancel(id)
    }
}

impl Uart for PicoHal {}

impl Mmio for PicoHal {
    fn mmio_read32(&mut self, addr: u32) -> Result<u32, HalError> {
        CHIP.mmio().check(addr, Access::Read)?;
        // SAFETY: `check` admits only aligned addresses of device registers
        // that exist on every chip of this kind and whose reads have no
        // side effects (rp2_logic::mmio lists them and why).
        Ok(unsafe { (addr as *const u32).read_volatile() })
    }

    fn mmio_write32(&mut self, addr: u32, value: u32) -> Result<(), HalError> {
        CHIP.mmio().check_write(addr, value)?;
        // SAFETY: as above, for registers and values whose writes cannot
        // break the firmware (GPIO levels, directions, functions and pads of
        // bank 0, never an interrupt override; the unused PWM slices).
        unsafe { (addr as *mut u32).write_volatile(value) };
        Ok(())
    }
}

impl Console for PicoHal {
    /// Not used: `board_runtime::RtHal` routes program output to the
    /// console or the tether protocol.
    fn console_write(&mut self, _bytes: &[u8]) {}
}

impl Events for PicoHal {
    fn poll_event(&mut self) -> Option<Event> {
        EVENTS.pop()
    }

    fn wait_for_event(&mut self, deadline_us: Option<u64>) -> Wake {
        timers::sleep(deadline_us, |_| false)
    }

    fn events_dropped(&self, source: SourceId) -> u32 {
        EVENTS.dropped(source)
    }

    fn events_dropped_untracked(&self) -> u32 {
        EVENTS.dropped_untracked()
    }
}
