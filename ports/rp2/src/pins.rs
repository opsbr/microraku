//! GPIO: the `hal::Pins` side over the chip's registers (RP2040 or RP2350), and pin edges
//! from the GPIO interrupt into the event ring.
//!
//! The semantics (which call is valid when, what an output starts at, which
//! queued events a reconfiguration removes) are
//! `rp2_logic::pins::PinBank`'s, tested on the host. This module is the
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
//! (`rp2_logic::pins::decode_edges`), then re-arms. Edges are latched by
//! the hardware, so none is lost while the task runs. Re-arming clears the
//! latch, so an edge between the task's read of the latch and the re-arm
//! would be lost; the task compares the pad's level right after arming
//! with the level it last reported and reports the difference as an edge
//! (`rp2_logic::pins::edges_since`), so the program always ends up
//! with the pin's real level. The edges reported are always a run that
//! alternates from the level last reported and ends at the level now (a
//! rise and a fall latched from low with the pad high now are rise, fall,
//! rise, not fall, rise: a Nano RP2040 Connect's 'ff' in
//! t/hw/edges.raku). Two edges of the same kind before the task runs
//! still count as one. The tasks share a re-arm budget
//! (`rp2_logic::edgebudget`: a burst of 64, then one wake-up per 50 µs
//! on average), so a listened pin driven at MHz rates (PWM, a fast external
//! signal) merges edges in its latch instead of starving thread mode (the
//! VM, the tether server, the watchdog feed). The timestamp is the task's, a few tens of
//! microseconds after the pad changed (on a Pico 2, `now` before a
//! `__pin-pull` native to `Edge.at` is 66-75 µs, of which the `now` and the
//! native call take about 50: docs/board.md, "Measured on a Pico 2"). The
//! task never allocates and never runs Raku.

use core::cell::RefCell;
use core::future::{poll_fn, Future};
use core::pin::pin;
use core::task::Poll;

use critical_section::Mutex;
use embassy_executor::SendSpawner;
use embassy_futures::select::{select, Either};
use embassy_rp::gpio::{AnyPin, Flex};
use embassy_rp::pac;
use embassy_rp::Peri;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::Timer;
use hal::{Edges, Pull};
use rp2_logic::edgebudget::EdgeBudget;
use rp2_logic::pins::{decode_edges, edges_since, PinBank, PinIo, PIN_COUNT};

use crate::clock;
use crate::events::EVENTS;
use crate::CHIP;

const PINS: usize = PIN_COUNT as usize;

/// The pins' HAL state. The edge tasks read which edges are listened to.
pub static BANK: Mutex<RefCell<PinBank>> = Mutex::new(RefCell::new(PinBank::new()));

/// How often the edge tasks may re-arm, all pins together
/// (`rp2_logic::edgebudget`).
static EDGE_BUDGET: Mutex<RefCell<EdgeBudget>> = Mutex::new(RefCell::new(EdgeBudget::new()));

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
            // Taken before: undo what MMIO writes may have changed since
            // (`Flex::new` did this the first time), so `Pin.new` always
            // leaves an SIO pin with its input buffer on, as hal-fake and
            // the QEMU board do. The `CTRL` overrides and the pad's drive,
            // slew and Schmitt bits are left alone, as there.
            let n = usize::from(pin);
            // SIO: `SIO_0` on the RP2040, `SIOB_PROC_0` on the RP2350.
            pac::IO_BANK0
                .gpio(n)
                .ctrl()
                .modify(|w| w.set_funcsel(CHIP.funcsel_sio()));
            pac::PADS_BANK0.gpio(n).modify(|w| {
                // Only the RP2350's pads have the isolation latch.
                #[cfg(feature = "rp235xa")]
                w.set_iso(false);
                w.set_od(false);
                w.set_ie(true);
            });
            return;
        };
        // GPIO function (SIO), input buffer on, pad isolation off.
        let mut flex = Flex::new(p);
        // `Flex::new` writes the whole pad register (input enable only),
        // which also turns off the input's Schmitt trigger, on at reset.
        // Without its hysteresis a pad that a pull moves slowly through
        // the threshold can toggle the input more than once per edge, the
        // likely cause of a Nano RP2040 Connect's pull-up latching a rise
        // and a fall (t/hw/edges.raku: 'ff' in two runs, one falling
        // edge too many in a flood). So it goes back on, as the chip
        // resets it.
        flex.set_schmitt(true);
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

    fn latch(&self, pin: u8) -> bool {
        pac::SIO.gpio_out(0).value().read() & mask(pin) != 0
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
    // device register on both chips; writing ones only clears this pin's
    // enable bits.
    unsafe { clear.write_volatile(0xF << (4 * (n % 8))) };
}

/// The pad level of `pin` (SIO `GPIO_IN`).
fn level(pin: u8) -> bool {
    pac::SIO.gpio_in(0).read() & mask(pin) != 0
}

/// Delivers `pin`'s edges while the program listens to them (see the
/// module docs). One per claimed pin.
#[embassy_executor::task(pool_size = 30)]
async fn edge_task(pin: u8, mut flex: Flex<'static>) -> ! {
    let changed = &CHANGED[usize::from(pin)];
    let id = u16::from(pin);
    // The level the task last reported, or found when listening began.
    let mut last: Option<bool> = None;
    loop {
        let wanted = critical_section::with(|cs| BANK.borrow_ref(cs).listened(id));
        if wanted.is_empty() {
            disable_interrupts(pin);
            last = None;
            changed.wait().await;
            continue;
        }
        let since = *last.get_or_insert_with(|| level(pin));
        let woke = {
            // Arming clears the latch (embassy-rp's input future does, at
            // its first poll), so right after that the level is compared
            // with `since`: an edge between the last report and the arm
            // left no latch, only a different level.
            let mut edge = pin!(flex.wait_for_any_edge());
            let mut armed = false;
            let edge_or_lost = poll_fn(|cx| {
                if edge.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(());
                }
                if !core::mem::replace(&mut armed, true) && level(pin) != since {
                    return Poll::Ready(());
                }
                Poll::Pending
            });
            select(edge_or_lost, changed.wait()).await
        };
        if let Either::First(()) = woke {
            let (rose, fell) = take_edges(pin);
            let now = level(pin);
            let count = edges_since(since, rose, fell, now);
            last = Some(now);
            critical_section::with(|cs| {
                // Re-read: the program may have stopped listening since.
                let wanted = BANK.borrow_ref(cs).listened(id);
                let at = clock::hal_us_in(cs);
                for ev in decode_edges(id, since, count, wanted, at)
                    .into_iter()
                    .flatten()
                {
                    EVENTS.push_in(cs, ev);
                }
            });
            // The shared re-arm budget: a listened pin driven faster than
            // the budget (a 1 MHz PWM) waits here, its edges merging in the
            // latch, instead of keeping the CPU in interrupts until the
            // watchdog resets the board.
            let wait = critical_section::with(|cs| {
                // Raw time: the HAL clock restarts at 0 with every program.
                EDGE_BUDGET.borrow(cs).borrow_mut().take(clock::raw_us())
            });
            if wait > 0 {
                Timer::after_micros(wait).await;
            }
        }
    }
}
