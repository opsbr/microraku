//! [`EspHal`]: the VM-facing HAL of the ESP boards (ADR 0005), thin glue
//! over the host-tested logic in `esp-logic` (as `ports/rp2`'s `picohal`):
//!
//! | Trait | Here |
//! | --- | --- |
//! | `Clock` | microseconds since the program started (`crate::clock`) |
//! | `Pins` | the chip's GPIOs the board does not reserve, and the `LED` (`esp_logic::pins::PinBank` over `crate::pins::RegIo` and `crate::led::WsLed`) |
//! | `Timers` | 16 HAL timers (`crate::timers`) |
//! | `Events` | the ring the timer and edge tasks fill (`crate::events`); sleep in WFI |
//! | `Mmio` | 32-bit access to the chip's allow-list (`esp_logic::mmio`: GPIO matrix, IO MUX, LEDC, SYSTIMER unit 0), the board's reserved pins protected |
//! | `Console` | unused: the board runtime routes program output itself |
//! | `Uart` | unsupported (the trait defaults) |

use esp_logic::mmio::Access;
use hal::{
    Clock, Console, Edges, Event, Events, HalError, Mmio, PinId, PinMode, Pins, Pull, SourceId,
    TimerId, Timers, Uart, Wake,
};

use crate::clock;
use crate::events::{InCs, EVENTS};
use crate::led::WsLed;
use crate::pins::{RegIo, BANK};
use crate::timers::{self, TIMER_SLOTS};
use crate::{BOARD, CHIP};

/// The pins `repr('MMIO')` may not change on this board.
const RESERVED: u64 = BOARD.mmio_reserved();

/// The board's HAL.
pub struct EspHal {
    io: RegIo,
}

impl EspHal {
    /// The HAL over the board's GPIOs.
    pub fn new(io: RegIo) -> EspHal {
        EspHal { io }
    }

    /// After a job: stops pin listening (configurations and levels stay).
    pub fn quiesce(&mut self) {
        critical_section::with(|cs| {
            BANK.borrow_ref_mut(cs)
                .stop_listening(&mut self.io, &mut InCs(cs))
        });
    }

    /// Before a program starts in a fresh VM: also forgets every pin's
    /// configuration (levels stay).
    pub fn reset_pins(&mut self) {
        critical_section::with(|cs| BANK.borrow_ref_mut(cs).reset(&mut self.io, &mut InCs(cs)));
    }
}

impl Clock for EspHal {
    fn now_us(&self) -> u64 {
        clock::hal_us()
    }
}

impl Pins for EspHal {
    fn pin_configure(&mut self, pin: PinId, mode: PinMode, pull: Pull) -> Result<(), HalError> {
        critical_section::with(|cs| {
            BANK.borrow_ref_mut(cs).configure(
                &mut self.io,
                &mut WsLed,
                &mut InCs(cs),
                pin,
                mode,
                pull,
            )
        })
    }

    fn pin_set(&mut self, pin: PinId, high: bool) -> Result<(), HalError> {
        critical_section::with(|cs| {
            BANK.borrow_ref_mut(cs)
                .set(&mut self.io, &mut WsLed, pin, high)
        })
    }

    fn pin_read(&mut self, pin: PinId) -> Result<bool, HalError> {
        critical_section::with(|cs| BANK.borrow_ref(cs).read(&self.io, pin))
    }

    fn pin_toggle(&mut self, pin: PinId) -> Result<bool, HalError> {
        critical_section::with(|cs| {
            BANK.borrow_ref_mut(cs)
                .toggle(&mut self.io, &mut WsLed, pin)
        })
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

impl Timers for EspHal {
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

impl Uart for EspHal {}

impl Mmio for EspHal {
    fn mmio_read32(&mut self, addr: u32) -> Result<u32, HalError> {
        let map = CHIP.mmio().ok_or(HalError::Unsupported)?;
        map.check(addr, Access::Read, RESERVED)?;
        // SAFETY: `check` admits only aligned addresses of this chip's
        // device registers whose reads have no side effects
        // (esp_logic::mmio lists them and why).
        Ok(unsafe { (addr as *const u32).read_volatile() })
    }

    fn mmio_write32(&mut self, addr: u32, value: u32) -> Result<(), HalError> {
        let map = CHIP.mmio().ok_or(HalError::Unsupported)?;
        map.check(addr, Access::Write, RESERVED)?;
        let current = if map.needs_current(addr) {
            // SAFETY: a readable GPIO bit register (`OUT`, `ENABLE`), as
            // `check` just confirmed.
            unsafe { (addr as *const u32).read_volatile() }
        } else {
            0
        };
        map.check_write(addr, value, current, RESERVED)?;
        // SAFETY: as above, for registers and values whose writes cannot
        // break the firmware (levels, directions, functions and pads of the
        // GPIOs the board leaves to programs, LEDC's timers and channels,
        // the SYSTIMER's update trigger).
        unsafe { (addr as *mut u32).write_volatile(value) };
        Ok(())
    }
}

impl Console for EspHal {
    /// Not used: `board_runtime::RtHal` routes program output.
    fn console_write(&mut self, _bytes: &[u8]) {}
}

impl Events for EspHal {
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
