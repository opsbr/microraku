//! GPIO: the `hal::Pins` side over the GPIO matrix and IO MUX registers,
//! and pin edges from esp-hal's GPIO interrupt into the event ring.
//!
//! The semantics (which call is valid when, which pins a board refuses,
//! the `LED` capability) are `esp_logic::pins::PinBank`'s, tested on the
//! host. This module is the [`PinIo`] it drives, plus one Embassy task per
//! claimed pin for edges.
//!
//! **Levels** go straight to the registers: `GPIO_OUT_W1TS/W1TC`,
//! `GPIO_ENABLE_W1TS/W1TC`, `GPIO_IN` and the IO MUX pad's pull bits
//! (`FUN_WPU`, `FUN_WPD`). Nothing here allocates or blocks.
//!
//! **Claiming** a pin builds an esp-hal `Flex` for it (`AnyPin::steal`:
//! `esp_logic::pins` admits only GPIOs no driver of the firmware owns),
//! which routes it to the GPIO function (`FUNCn_OUT_SEL_CFG` = the GPIO
//! output, IO MUX function GPIO) with its input buffer on. The first
//! claim hands the `Flex` to the pin's [`edge_task`]; later claims build a
//! throwaway one to undo what MMIO writes may have changed.
//!
//! **Edges.** esp-hal's GPIO interrupt handler disables a pin's interrupt
//! and wakes the `Flex::wait_for_any_edge` future of the pin's
//! [`edge_task`]. The ESP GPIO latches one interrupt bit per pin, not one
//! per direction, so the task reports by level
//! (`esp_logic::pins::edges_since`): a different level is an edge towards
//! it, the same level after an interrupt a pulse (both edges). An edge
//! between the task's last report and its re-arm leaves no interrupt, only
//! a different level, so right after arming the task compares the level
//! with the one it last reported. The tasks share the rp2 port's re-arm
//! budget (`rp2_logic::edgebudget`), so a listened pin driven at MHz
//! rates (LEDC through MMIO) cannot keep the CPU in interrupts. The
//! timestamp is the task's. The task never allocates and never runs Raku.

use core::cell::RefCell;
use core::future::{poll_fn, Future};
use core::pin::pin;
use core::task::Poll;

use critical_section::Mutex;
use embassy_executor::SendSpawner;
use embassy_futures::select::{select, Either};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use esp_hal::gpio::{AnyPin, Flex};
use esp_hal::peripherals::{GPIO, IO_MUX};
use esp_logic::pins::{decode_edges, edges_since, PinBank, PinIo};
use hal::{Edges, Pull};
use rp2_logic::edgebudget::EdgeBudget;

use crate::clock;
use crate::events::EVENTS;
use crate::{BOARD, CHIP};

/// The chip's GPIOs (each may have an edge task).
const PINS: usize = CHIP.gpios() as usize;

/// The pins' HAL state. The edge tasks read which edges are listened to.
pub static BANK: Mutex<RefCell<PinBank>> = Mutex::new(RefCell::new(PinBank::new(&BOARD_DEF)));

/// The board definition, as a static the bank can point to.
static BOARD_DEF: esp_logic::boards::BoardDef = BOARD;

/// How often the edge tasks may re-arm, all pins together.
static EDGE_BUDGET: Mutex<RefCell<EdgeBudget>> = Mutex::new(RefCell::new(EdgeBudget::new()));

/// Tells a pin's [`edge_task`] that its listened edges changed.
static CHANGED: [Signal<CriticalSectionRawMutex, ()>; PINS] = [const { Signal::new() }; PINS];

/// The chip side of [`PinBank`].
pub struct RegIo {
    /// Pins whose edge task runs.
    claimed: u64,
    /// The interrupt executor, for the edge tasks.
    spawner: SendSpawner,
}

impl RegIo {
    /// The GPIOs, with edge tasks spawned on `spawner`.
    pub fn new(spawner: SendSpawner) -> RegIo {
        RegIo {
            claimed: 0,
            spawner,
        }
    }
}

fn mask(pin: u8) -> u32 {
    1 << (pin % 32)
}

/// Whether `pin`'s bit is in the second bank (GPIO 32-48: the S3's
/// `OUT1`, `ENABLE1`, `IN1` and their aliases; the C3 and C6 have fewer
/// than 32 GPIOs).
#[cfg_attr(not(feature = "esp32s3"), allow(dead_code))]
fn high_bank(pin: u8) -> bool {
    pin >= 32
}

/// Sets (`on`) or clears `pin`'s bit through a W1TS/W1TC pair of the
/// GPIO block, `$set`/`$clr` for GPIO 0-31, `$set1`/`$clr1` for 32-48.
macro_rules! w1 {
    ($pin:expr, $on:expr, $set:ident, $clr:ident, $set1:ident, $clr1:ident) => {{
        let g = GPIO::regs();
        let m = mask($pin);
        // SAFETY: W1TS/W1TC change exactly the bits written.
        #[cfg(feature = "esp32s3")]
        if high_bank($pin) {
            if $on {
                g.$set1().write(|w| unsafe { w.bits(m) });
            } else {
                g.$clr1().write(|w| unsafe { w.bits(m) });
            }
            return;
        }
        if $on {
            g.$set().write(|w| unsafe { w.bits(m) });
        } else {
            g.$clr().write(|w| unsafe { w.bits(m) });
        }
    }};
}

/// A `Flex` on GPIO `pin`, routed to the GPIO function with its input
/// buffer on.
fn flex(pin: u8) -> Flex<'static> {
    // SAFETY: `PinBank` admits only GPIOs that exist and that no driver of
    // the firmware owns (not the console's, flash's or a WS2812's pins), so
    // this is the only user of the pin besides its own edge task, whose
    // `Flex` only waits for edges (thread mode changes levels and
    // directions through the registers, never through a `Flex`).
    let mut f = Flex::new(unsafe { AnyPin::steal(pin) });
    f.set_input_enable(true);
    f
}

impl PinIo for RegIo {
    fn claim(&mut self, pin: u8) {
        let f = flex(pin);
        if self.claimed & (1 << pin) != 0 {
            return;
        }
        self.claimed |= 1 << pin;
        // The pool has a task per GPIO, so spawning cannot fail; if it did,
        // the pin would still work, without edge events.
        if let Ok(task) = edge_task(pin, f) {
            self.spawner.spawn(task);
        }
    }

    fn set_output_enable(&mut self, pin: u8, on: bool) {
        w1!(
            pin,
            on,
            enable_w1ts,
            enable_w1tc,
            enable1_w1ts,
            enable1_w1tc
        )
    }

    fn set_pull(&mut self, pin: u8, pull: Pull) {
        IO_MUX::regs().gpio(usize::from(pin)).modify(|_, w| {
            w.fun_wpu().bit(pull == Pull::Up);
            w.fun_wpd().bit(pull == Pull::Down)
        });
    }

    fn write(&mut self, pin: u8, high: bool) {
        w1!(pin, high, out_w1ts, out_w1tc, out1_w1ts, out1_w1tc)
    }

    fn latch(&self, pin: u8) -> bool {
        #[cfg(feature = "esp32s3")]
        if high_bank(pin) {
            return GPIO::regs().out1().read().bits() & mask(pin) != 0;
        }
        GPIO::regs().out().read().bits() & mask(pin) != 0
    }

    fn read(&self, pin: u8) -> bool {
        level(pin)
    }

    fn listen(&mut self, pin: u8, _edges: Edges) {
        // The task re-reads the bank's edges.
        CHANGED[usize::from(pin)].signal(());
    }
}

/// The pad level of `pin` (`GPIO_IN`).
fn level(pin: u8) -> bool {
    #[cfg(feature = "esp32s3")]
    if high_bank(pin) {
        return GPIO::regs().in1().read().bits() & mask(pin) != 0;
    }
    GPIO::regs().in_().read().bits() & mask(pin) != 0
}

/// Delivers `pin`'s edges while the program listens to them (see the
/// module docs). One per claimed pin.
#[embassy_executor::task(pool_size = PINS)]
async fn edge_task(pin: u8, mut flex: Flex<'static>) -> ! {
    let changed = &CHANGED[usize::from(pin)];
    let id = u16::from(pin);
    // The level the task last reported, or found when listening began.
    let mut last: Option<bool> = None;
    loop {
        let wanted = critical_section::with(|cs| BANK.borrow_ref(cs).listened(id));
        if wanted.is_empty() {
            flex.unlisten();
            last = None;
            changed.wait().await;
            continue;
        }
        let since = *last.get_or_insert_with(|| level(pin));
        let woke = {
            // `wait_for_any_edge` arms at its first poll; right after that
            // the level is compared with `since`: an edge between the last
            // report and the arm left no interrupt, only a level.
            let mut edge = pin!(flex.wait_for_any_edge());
            let mut armed = false;
            let edge_or_lost = poll_fn(|cx| {
                if edge.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(true);
                }
                if !core::mem::replace(&mut armed, true) && level(pin) != since {
                    return Poll::Ready(false);
                }
                Poll::Pending
            });
            select(edge_or_lost, changed.wait()).await
        };
        if let Either::First(fired) = woke {
            let now = level(pin);
            let (rose, fell) = edges_since(since, fired, now);
            last = Some(now);
            critical_section::with(|cs| {
                // Re-read: the program may have stopped listening since.
                let wanted = BANK.borrow_ref(cs).listened(id);
                let at = clock::hal_us_in(cs);
                for ev in decode_edges(id, rose, fell, now, wanted, at)
                    .into_iter()
                    .flatten()
                {
                    EVENTS.push_in(cs, ev);
                }
            });
            // The shared re-arm budget (see the module docs).
            let wait = critical_section::with(|cs| {
                // Raw time: the HAL clock restarts at 0 with every program.
                EDGE_BUDGET.borrow(cs).borrow_mut().take(clock::raw_us())
            });
            if wait > 0 {
                crate::timers::at(clock::raw_us().saturating_add(wait)).await;
            }
        }
    }
}
