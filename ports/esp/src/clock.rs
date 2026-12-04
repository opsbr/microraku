//! Time: esp-hal's microsecond clock (the 52-bit SYSTIMER, the clock
//! esp-rtos's embassy time driver counts in), in two bases.
//!
//! - [`raw_us`]: microseconds since boot. The board runtime's own timeouts
//!   (`Platform::now_us`), GC pause timing, and embassy-time deadlines use
//!   it.
//! - [`hal_us`]: the HAL clock the VM sees (`hal::Clock::now_us`, Raku's
//!   `now`, timer schedules, event timestamps): microseconds since the
//!   current program started ([`rebase`], called by
//!   `Platform::program_start`), as on the host, where every program gets
//!   a fresh virtual clock starting at 0, and on tier 1.
//!
//! The epoch is shared with the interrupt executor's tasks (timer firings
//! and pin edges are stamped in HAL time), so it lives in a
//! `critical_section::Mutex`; reading it costs one short critical section.

use core::cell::Cell;

use critical_section::{CriticalSection, Mutex};

/// Raw time of the current program's start.
static EPOCH: Mutex<Cell<u64>> = Mutex::new(Cell::new(0));

/// Microseconds since boot.
pub fn raw_us() -> u64 {
    esp_hal::time::Instant::now()
        .duration_since_epoch()
        .as_micros()
}

/// The current epoch (raw microseconds).
pub fn epoch_in(cs: CriticalSection<'_>) -> u64 {
    EPOCH.borrow(cs).get()
}

/// HAL microseconds, inside a critical section.
pub fn hal_us_in(cs: CriticalSection<'_>) -> u64 {
    raw_us().saturating_sub(epoch_in(cs))
}

/// HAL microseconds: since the current program started.
pub fn hal_us() -> u64 {
    critical_section::with(hal_us_in)
}

/// A HAL time as raw time.
pub fn to_raw(cs: CriticalSection<'_>, hal_us: u64) -> u64 {
    hal_us.saturating_add(epoch_in(cs))
}

/// Starts a new HAL time base at the current raw time (a program starts).
/// Every HAL timer is stopped by then (the runtime cancels them when the
/// previous program ends), so no schedule straddles two bases.
pub fn rebase() {
    critical_section::with(|cs| EPOCH.borrow(cs).set(raw_us()));
}
