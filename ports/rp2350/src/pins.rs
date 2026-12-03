//! GPIO: the `hal::Pins` side over the RP2350's registers, and pin edges
//! from the GPIO interrupt into the event ring.
//!
//! The semantics (which call is valid when, what an output starts at, which
//! queued events a reconfiguration removes) are
//! `rp2350_logic::pins::PinBank`'s, tested on the host. This module is the
//! [`PinIo`] it drives, plus one Embassy task per claimed pin for edges.
//!
//! **Levels** go straight to the hardware: SIO's atomic `GPIO_OUT_SET/CLR`
//! and `GPIO_OE_SET/CLR` registers, `GPIO_IN`, and the pad's pull bits.
//! Nothing here allocates or blocks.
//!
//! **Edges.** embassy-rp owns the `IO_IRQ_BANK0` interrupt handler (its
//! `#[interrupt] fn IO_IRQ_BANK0` is a strong symbol; a second handler would
//! not link), and that handler only wakes the waker of an embassy-rp input
//! future. So a pin's edges are awaited by an Embassy task in the interrupt
//! executor, [`edge_task`], which owns the pin's `Flex` (created at the
//! pin's first `pin_configure`, never dropped: dropping one disconnects the
//! pin). When the interrupt fires, embassy-rp disables the pin's interrupt
//! and wakes the task, which runs right away (the executor's software
//! interrupt): it reads which edges `IO_BANK0.INTR` latched (embassy-rp does
//! not clear them), clears exactly those, stamps them with the HAL clock,
//! and pushes the listened ones into the ring
//! (`rp2350_logic::pins::decode_edges`), then re-arms. Edges are latched by
//! the hardware, so none is lost while the task runs; only an edge in the
//! few cycles between the task's clear and its re-arm (which clears the
//! latch again) can be missed, and two edges of the same kind before the
//! task runs count as one. The timestamp is the task's, a few microseconds
//! after the interrupt. The task never allocates and never runs Raku.

use core::cell::RefCell;

use critical_section::Mutex;
use embassy_executor::SendSpawner;
use embassy_futures::select::{select, Either};
use embassy_rp::gpio::{AnyPin, Flex};
use embassy_rp::pac;
use embassy_rp::Peri;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use hal::{Edges, Pull};
use rp2350_logic::pins::{decode_edges, PinBank, PinIo, PIN_COUNT};

use crate::clock;
use crate::events::EVENTS;

const PINS: usize = PIN_COUNT as usize;

/// The pins' HAL state. The edge tasks read which edges are listened to.
pub static BANK: Mutex<RefCell<PinBank>> = Mutex::new(RefCell::new(PinBank::new()));

/// Tells a pin's [`edge_task`] that its listened edges changed.
static CHANGED: [Signal<CriticalSectionRawMutex, ()>; PINS] = [const { Signal::new() }; PINS];

/// The chip side of [`PinBank`].
pub struct RegIo {
    /// Pins not claimed yet.
    unclaimed: [Option<Peri<'static, AnyPin>>; PINS],
    /// The interrupt executor, for the edge tasks.
    spawner: SendSpawner,
}

impl RegIo {
    /// Owns GPIO 0..29.
    pub fn new(pins: [Peri<'static, AnyPin>; PINS], spawner: SendSpawner) -> RegIo {
        RegIo {
            unclaimed: pins.map(Some),
            spawner,
        }
    }
}

fn mask(pin: u8) -> u32 {
    1 << pin
}

impl PinIo for RegIo {
    fn claim(&mut self, pin: u8) {
        let Some(p) = self.unclaimed[usize::from(pin)].take() else {
            return;
        };
        // GPIO function (SIO), input buffer on, pad isolation off.
        let flex = Flex::new(p);
        // The pool has a task per pin, so spawning cannot fail; if it did,
        // the pin would still work, without edge events.
        if let Ok(task) = edge_task(pin, flex) {
            self.spawner.spawn(task);
        }
    }

    fn set_output_enable(&mut self, pin: u8, on: bool) {
        let oe = pac::SIO.gpio_oe(0);
        if on {
            oe.value_set().write_value(mask(pin));
        } else {
            oe.value_clr().write_value(mask(pin));
        }
    }

    fn set_pull(&mut self, pin: u8, pull: Pull) {
        pac::PADS_BANK0.gpio(usize::from(pin)).modify(|w| {
            w.set_pue(pull == Pull::Up);
            w.set_pde(pull == Pull::Down);
        });
    }

    fn write(&mut self, pin: u8, high: bool) {
        let out = pac::SIO.gpio_out(0);
        if high {
            out.value_set().write_value(mask(pin));
        } else {
            out.value_clr().write_value(mask(pin));
        }
    }

    fn read(&self, pin: u8) -> bool {
        pac::SIO.gpio_in(0).read() & mask(pin) != 0
    }

    fn listen(&mut self, pin: u8, _edges: Edges) {
        // The task re-reads the bank's edges.
        CHANGED[usize::from(pin)].signal(());
    }
}

/// Which edges `IO_BANK0.INTR` latched for `pin`; clears exactly those.
fn take_edges(pin: u8) -> (bool, bool) {
    let n = usize::from(pin);
    let reg = pac::IO_BANK0.intr(n / 8);
    let latched = reg.read();
    let (rose, fell) = (latched.edge_high(n % 8), latched.edge_low(n % 8));
    let mut clear = pac::io::regs::Int(0);
    clear.set_edge_high(n % 8, rose);
    clear.set_edge_low(n % 8, fell);
    // Write 1 to clear; zero bits leave other pins' latches alone.
    reg.write_value(clear);
    (rose, fell)
}

/// Disables `pin`'s interrupts on this core (an input future dropped by
/// [`edge_task`]'s `select` leaves them enabled).
fn disable_interrupts(pin: u8) {
    let n = usize::from(pin);
    let inte = pac::IO_BANK0.int_proc(0).inte(n / 8);
    // The register's atomic clear alias (+0x3000): no read-modify-write
    // race with embassy-rp's handler.
    let clear = inte
        .as_ptr()
        .cast::<u8>()
        .wrapping_add(0x3000)
        .cast::<u32>();
    // SAFETY: `clear` is the CLR alias of PROC0_INTEx, a valid, aligned
    // device register on every RP2350; writing ones only clears this pin's
    // enable bits.
    unsafe { clear.write_volatile(0xF << (4 * (n % 8))) };
}

/// Delivers `pin`'s edges while the program listens to them (see the
/// module docs). One per claimed pin.
#[embassy_executor::task(pool_size = 30)]
async fn edge_task(pin: u8, mut flex: Flex<'static>) -> ! {
    let changed = &CHANGED[usize::from(pin)];
    let id = u16::from(pin);
    loop {
        let wanted = critical_section::with(|cs| BANK.borrow_ref(cs).listened(id));
        if wanted.is_empty() {
            disable_interrupts(pin);
            changed.wait().await;
            continue;
        }
        if let Either::First(()) = select(flex.wait_for_any_edge(), changed.wait()).await {
            let (rose, fell) = take_edges(pin);
            let level = flex.is_high();
            critical_section::with(|cs| {
                // Re-read: the program may have stopped listening since.
                let wanted = BANK.borrow_ref(cs).listened(id);
                let at = clock::hal_us_in(cs);
                for ev in decode_edges(id, rose, fell, level, wanted, at)
                    .into_iter()
                    .flatten()
                {
                    EVENTS.push_in(cs, ev);
                }
            });
        }
    }
}
