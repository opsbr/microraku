//! HAL timers and the board's sleep.
//!
//! **Timers.** The schedule is an `rp2_logic::timers::TimerTable` (host
//! tested: absolute periodic schedule, firings stamped with their scheduled
//! time, ties in id order) in a `critical_section::Mutex`. One Embassy task,
//! [`timer_task`], sleeps with [`at`] (esp-rtos's embassy time driver, on
//! TIMG0's alarm) until the earliest firing, then
//! pushes every due `TimerFired` into the event ring, in interrupt context:
//! no allocation, no Raku. `timer_start`/`timer_cancel` change the table and
//! purge the timer's queued events inside one critical section (ADR 0005,
//! "No stale events"), then [`KICK`] the task to re-plan.
//!
//! **Sleep** ([`sleep`]). The board runtime is synchronous and runs in
//! thread mode; Embassy runs in a software interrupt above it. So instead of
//! awaiting a signal, the runtime sleeps the way ADR 0005 prescribes for
//! boards: it asks the timer task for a wake-up at its deadline, then checks
//! the ring (and, when asked, the USB receive queue) and executes WFI inside
//! **one** critical section. Every producer is an interrupt (the time
//! driver's alarm, the GPIO interrupt, the console's), and WFI wakes on a
//! pending interrupt even with interrupts masked (esp-sync's critical
//! section clears `mstatus.MIE`, which the RISC-V `wfi` ignores, as
//! esp-rtos's own idle hook relies on), so an event that arrives between
//! the check and the WFI wakes it at once. On the S3 the wait is `waiti
//! 0`, which lowers the interrupt level to 0 and waits in one instruction
//! (the Xtensa idiom for the same race): a pending interrupt is taken at
//! once, inside the critical section (esp-sync's lock on the S3 lets the
//! same core re-enter it), and the rest of the section runs at level 0;
//! nothing there holds a borrow an interrupt handler takes
//! (`crate::chip::wait_for_interrupt`). Nothing busy-spins: an idle board

//! sleeps until an interrupt, at most [`FEED_US`] at a time so the watchdog
//! is fed (`crate::safeboot`).

use core::cell::{Cell, RefCell};

use core::future::poll_fn;
use core::task::Poll;
use critical_section::{CriticalSection, Mutex};
use embassy_futures::select::select;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use hal::{HalError, SourceId, TimerId, Wake};
use rp2_logic::timers::TimerTable;

use crate::clock;
use crate::events::EVENTS;
use crate::safeboot;

/// HAL timer ids, as on tier 1 and in `hal-fake`.
pub const TIMER_SLOTS: usize = 16;

/// The longest single sleep: the watchdog is fed at least this often.
pub const FEED_US: u64 = 1_000_000;

static TIMERS: Mutex<RefCell<TimerTable<TIMER_SLOTS>>> =
    Mutex::new(RefCell::new(TimerTable::new()));

/// When thread mode wants to be woken (raw microseconds), if at all.
static WAKE_AT: Mutex<Cell<Option<u64>>> = Mutex::new(Cell::new(None));

/// Microseconds thread mode has spent in WFI since boot ([`idle_us`]).
static IDLE_US: Mutex<Cell<u64>> = Mutex::new(Cell::new(0));

/// Time asleep in [`sleep`]'s WFI since boot, in microseconds: the board
/// runtime's `idle-ms` (`Platform::idle_us`). Interrupt handlers that run
/// while the CPU would otherwise sleep (USB, timers, edges) count as idle
/// only up to the moment they wake it.
pub fn idle_us() -> u64 {
    critical_section::with(|cs| IDLE_US.borrow(cs).get())
}

/// Tells [`timer_task`] that the schedule or [`WAKE_AT`] changed.
static KICK: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// `Timers::timer_start`.
pub fn start(id: TimerId, delay_us: u64, period_us: u64) -> Result<(), HalError> {
    critical_section::with(|cs| {
        let now = clock::hal_us_in(cs);
        TIMERS
            .borrow_ref_mut(cs)
            .start(id, now, delay_us, period_us)?;
        EVENTS.purge_in(cs, SourceId::timer(id));
        Ok::<(), HalError>(())
    })?;
    KICK.signal(());
    Ok(())
}

/// `Timers::timer_cancel`: whether the timer was running.
pub fn cancel(id: TimerId) -> Result<bool, HalError> {
    let was = critical_section::with(|cs| {
        let was = TIMERS.borrow_ref_mut(cs).cancel(id)?;
        EVENTS.purge_in(cs, SourceId::timer(id));
        Ok::<bool, HalError>(was)
    })?;
    KICK.signal(());
    Ok(was)
}

/// Fires the HAL timers and wakes thread mode at its deadline.
#[embassy_executor::task]
pub async fn timer_task() -> ! {
    loop {
        let next = critical_section::with(|cs| {
            let timer = TIMERS
                .borrow_ref(cs)
                .next_due()
                .map(|t| clock::to_raw(cs, t));
            match (timer, WAKE_AT.borrow(cs).get()) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            }
        });
        match next {
            None => KICK.wait().await,
            Some(at) => {
                // Either the alarm or a change of plan; both re-plan below.
                select(self::at(at), KICK.wait()).await;
            }
        }
        critical_section::with(|cs| {
            let now = clock::hal_us_in(cs);
            TIMERS
                .borrow_ref_mut(cs)
                .fire_due(now, |ev| EVENTS.push_in(cs, ev));
            let wake = WAKE_AT.borrow(cs);
            if wake.get().is_some_and(|w| w <= clock::raw_us()) {
                wake.set(None);
            }
        });
    }
}

/// Completes at raw time `at_us` (esp-rtos's embassy time driver, whose
/// clock is [`clock::raw_us`]'s). embassy-time's `Timer::at` without the
/// embassy-time crate.
pub async fn at(at_us: u64) {
    poll_fn(|cx| {
        if embassy_time_driver::now() >= at_us {
            Poll::Ready(())
        } else {
            embassy_time_driver::schedule_wake(at_us, cx.waker());
            Poll::Pending
        }
    })
    .await
}

/// Asks [`timer_task`] for an interrupt at raw time `at`.
fn wake_at(at: u64) {
    let changed = critical_section::with(|cs| {
        let w = WAKE_AT.borrow(cs);
        let changed = w.get() != Some(at);
        w.set(Some(at));
        changed
    });
    if changed {
        KICK.signal(());
    }
}

/// Sleeps until an event is queued (or `ready` reports something to do),
/// or the HAL clock reaches `deadline` (HAL microseconds). Returns
/// `Wake::Event` or `Wake::Deadline`; never `Wake::Exhausted` (a real
/// board cannot know that nothing will ever happen). See the module docs.
pub fn sleep(deadline: Option<u64>, ready: impl Fn(CriticalSection<'_>) -> bool) -> Wake {
    loop {
        safeboot::feed();
        let now = clock::raw_us();
        let deadline_raw = deadline.map(|d| critical_section::with(|cs| clock::to_raw(cs, d)));
        if deadline_raw.is_some_and(|d| now >= d) {
            return Wake::Deadline;
        }
        let target = deadline_raw
            .unwrap_or(u64::MAX)
            .min(now.saturating_add(FEED_US));
        wake_at(target);
        let woke = critical_section::with(|cs| {
            if !EVENTS.is_empty_in(cs) || ready(cs) {
                return true;
            }
            let before = clock::raw_us();
            if before < target {
                // A pending interrupt ends the wait even with interrupts
                // masked (`crate::chip::wait_for_interrupt`).
                crate::chip::wait_for_interrupt();

                let idle = IDLE_US.borrow(cs);
                idle.set(idle.get() + clock::raw_us().saturating_sub(before));
            }
            false
        });
        if woke {
            return Wake::Event;
        }
    }
}
