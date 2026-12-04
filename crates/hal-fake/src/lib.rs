//! Host implementation of the microraku HAL with a virtual clock and
//! deterministic event scripts, for tier-0 tests and the host REPL.
//!
//! * [`FakeHal`] implements every [`hal`] trait, so the VM can hold it as
//!   `&mut dyn hal::Hal`. Its clock is virtual: `wait_for_event` jumps to the
//!   next scripted stimulus or timer instead of sleeping, so a ten-minute
//!   `react` test runs in microseconds and always produces the same result.
//! * [`Script`] parses event scripts such as `at 500ms pin 15 falling` or
//!   `at 1.2s uart0 rx 'a'` (format in [`script`]).
//! * Tests inspect simulated pins ([`FakeHal::pin_history`]), UART and console
//!   output, the simulated MMIO map ([`MmioMap`]) and RP2350 register
//!   blocks ([`sio`], [`io_bank0`], [`pads_bank0`], [`timer0`], with the
//!   Pico 2's access rules) and a trace log
//!   ([`FakeHal::trace_text`], [`FakeHal::trace_jsonl`]).
//!
//! See `docs/adr/0005-hal-and-event-queue.md`.

pub mod mmio;
pub mod script;
pub mod trace;

mod fake;

pub use fake::{ConsoleMode, FakeConfig, FakeHal, PinActivity, PinWrite};
pub use mmio::{io_bank0, pads_bank0, sio, timer0, Access, MmioMap};
pub use script::{Action, Script, ScriptEntry, ScriptError};
pub use trace::{TraceEntry, TraceOp};

#[cfg(test)]
mod tests;

/// The simulated board's name, as programs see it (`Board::name()`; ADR
/// 0014 D6).
pub const BOARD_NAME: &str = "sim";

/// The chip whose registers the simulated board has (`Board::chip()`): the
/// MMIO map simulates the RP2350's blocks.
pub const BOARD_CHIP: &str = "rp2350";

/// The pin a name means on the simulated board, as on a Pico 2: `LED` is
/// GPIO 25, `TEST0` and `TEST1` GPIO 2 and 3 (the unconnected pins `t/hw`
/// drives through their pulls, ADR 0018 D11), `GP0` up to `GP28` the
/// header pins (`Pin.new('LED', :out)`; the boards' table is
/// `port_common::board::RunTime::pin`).
pub fn pin_named(name: &str) -> Option<hal::PinId> {
    match name {
        "LED" => return Some(25),
        "TEST0" => return Some(2),
        "TEST1" => return Some(3),
        _ => {}
    }
    let digits = name.strip_prefix("GP")?;
    if digits.is_empty() || digits.len() > 2 || (digits.len() > 1 && digits.starts_with('0')) {
        return None;
    }
    // ASCII digits only, as the boards' `BoardDef::pin` (`parse` would
    // also take a leading `+`).
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: hal::PinId = digits.parse().ok()?;
    (n <= 28).then_some(n)
}
