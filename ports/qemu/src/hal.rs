//! The VM-facing HAL of the QEMU port (ADR 0005).
//!
//! Tier 1 proves the VM core runs on a Cortex-M33; peripherals stay fake
//! (docs/design.md, "Tier 1 details"):
//!
//! - **Console**: a program's standard output is compared, byte by byte as
//!   it is written, with the output the host produced from the same image
//!   ([`OutputCheck`]), and optionally echoed into the TAP stream as
//!   `# | ...` comment lines. Nothing is buffered.
//! - **Clock**: microseconds of virtual time from the polled TIMER0 counter
//!   ([`crate::cycles`]), deterministic under `-icount`.
//! - **Pins**: [`FakePins`] accepts configuration and output writes for the
//!   RP2350's 48 GPIOs and records them; there are no inputs or edges.
//! - **Timers, UART, MMIO**: unsupported (the trait defaults).
//! - **Events**: nothing ever arrives, so `wait_for_event` without a
//!   deadline reports [`Wake::Exhausted`] and with one waits it out.

use hal::{
    Clock, Console, Edges, Event, Events, HalError, Mmio, PinId, PinMode, Pins, Pull, SourceId,
    Timers, Uart, Wake,
};
use port_common::expect::OutputCheck;
use port_common::tap::CommentLines;

use crate::console;
use crate::cycles;

/// GPIOs on the RP2350B (the Pico 2's RP2350A bonds out 30 of them).
pub const PIN_COUNT: PinId = 48;

/// Prefix of echoed standard-output lines in the TAP stream.
pub const STDOUT_PREFIX: &str = "# | ";

/// Fake GPIO: configuration and every output write are recorded, so a
/// program that drives pins runs and the port can report what it did.
#[derive(Default)]
pub struct FakePins {
    /// Bit `n`: pin `n` is configured as an output.
    outputs: u64,
    /// Bit `n`: the level pin `n` drives (outputs) or reads (inputs).
    levels: u64,
    /// Output writes (`pin_set` and `pin_toggle`) so far.
    writes: u32,
}

impl FakePins {
    /// Output writes recorded so far.
    pub fn writes(&self) -> u32 {
        self.writes
    }

    fn bit(pin: PinId) -> Result<u64, HalError> {
        if pin < PIN_COUNT {
            Ok(1 << pin)
        } else {
            Err(HalError::InvalidPin)
        }
    }

    fn output_bit(&self, pin: PinId) -> Result<u64, HalError> {
        let bit = Self::bit(pin)?;
        if self.outputs & bit == 0 {
            return Err(HalError::WrongMode);
        }
        Ok(bit)
    }
}

/// The HAL a program runs against.
pub struct QemuHal<'a> {
    check: OutputCheck<'a>,
    echo: Option<CommentLines<console::Console>>,
    /// The fake GPIO bank.
    pub pins: FakePins,
}

impl<'a> QemuHal<'a> {
    /// A HAL whose console checks the output against `expected`, and echoes
    /// it into the TAP stream when `echo` is set.
    pub fn new(expected: &'a [u8], echo: bool) -> Self {
        Self {
            check: OutputCheck::new(expected),
            echo: echo.then(|| CommentLines::new(console::Console::open(), STDOUT_PREFIX)),
            pins: FakePins::default(),
        }
    }

    /// The output comparison so far.
    pub fn check(&self) -> &OutputCheck<'a> {
        &self.check
    }

    /// Ends the echoed output; returns false when the program's output did
    /// not end with a newline (one was added to keep the TAP stream valid).
    pub fn finish_echo(&mut self) -> bool {
        self.echo.as_mut().is_none_or(CommentLines::finish)
    }
}

impl Clock for QemuHal<'_> {
    fn now_us(&self) -> u64 {
        cycles::now_us()
    }
}

impl Pins for QemuHal<'_> {
    fn pin_configure(&mut self, pin: PinId, mode: PinMode, pull: Pull) -> Result<(), HalError> {
        let bit = FakePins::bit(pin)?;
        let p = &mut self.pins;
        match mode {
            PinMode::Output => {
                p.outputs |= bit;
                // Outputs start low.
                p.levels &= !bit;
            }
            PinMode::Input => {
                p.outputs &= !bit;
                // Nothing drives an input here: it idles at its pull level.
                if pull == Pull::Up {
                    p.levels |= bit;
                } else {
                    p.levels &= !bit;
                }
            }
        }
        Ok(())
    }

    fn pin_set(&mut self, pin: PinId, high: bool) -> Result<(), HalError> {
        let bit = self.pins.output_bit(pin)?;
        let p = &mut self.pins;
        if high {
            p.levels |= bit;
        } else {
            p.levels &= !bit;
        }
        p.writes = p.writes.saturating_add(1);
        Ok(())
    }

    fn pin_read(&mut self, pin: PinId) -> Result<bool, HalError> {
        Ok(self.pins.levels & FakePins::bit(pin)? != 0)
    }

    fn pin_toggle(&mut self, pin: PinId) -> Result<bool, HalError> {
        let bit = self.pins.output_bit(pin)?;
        let p = &mut self.pins;
        p.levels ^= bit;
        p.writes = p.writes.saturating_add(1);
        Ok(p.levels & bit != 0)
    }

    fn pin_listen(&mut self, pin: PinId, edges: Edges) -> Result<(), HalError> {
        FakePins::bit(pin)?;
        // Nothing ever changes an input here, so listening is harmless, but
        // no edge will ever arrive.
        if edges.is_empty() {
            Ok(())
        } else {
            Err(HalError::Unsupported)
        }
    }
}

impl Timers for QemuHal<'_> {}
impl Uart for QemuHal<'_> {}
impl Mmio for QemuHal<'_> {}

impl Console for QemuHal<'_> {
    fn console_write(&mut self, bytes: &[u8]) {
        self.check.feed(bytes);
        if let Some(echo) = self.echo.as_mut() {
            echo.write(bytes);
        }
    }
}

impl Events for QemuHal<'_> {
    fn poll_event(&mut self) -> Option<Event> {
        None
    }

    /// Nothing can arrive: without a deadline this is [`Wake::Exhausted`];
    /// with one it busy-waits until then. Busy-waiting (rather than WFI)
    /// keeps the instruction count, and so virtual time, deterministic.
    fn wait_for_event(&mut self, deadline_us: Option<u64>) -> Wake {
        let Some(deadline) = deadline_us else {
            return Wake::Exhausted;
        };
        while cycles::now_us() < deadline {
            core::hint::spin_loop();
        }
        Wake::Deadline
    }

    fn events_dropped(&self, _source: SourceId) -> u32 {
        0
    }
}
