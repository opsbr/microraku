//! The page as a `board_runtime::Platform` (ADR 0017 D1, D3, D4).
//!
//! | Runtime part | Here |
//! | --- | --- |
//! | HAL | `hal-fake` ([`FakeHal`]): tracing and the pin-write log off, its clock pegged to the page's or virtual ([`ClockMode`]) |
//! | Transport | [`WebTransport`]: an input queue the page fills between steps, an output buffer the port drains after every slice; it accepts everything (D3: JS cannot drain mid-step, so the runtime must never wait for room) |
//! | Flash | [`MemFlash`] over a static region |
//! | `wait` | never blocks (D3): in real time it pegs the clock, answers what is due, else records the wake-up time and returns early, which `Platform`'s contract allows; in virtual time it jumps the clock as on the host |
//! | `idle` | records "only input can wake it" |
//! | `program_start` | a fresh `hal-fake` HAL (as each `microraku FILE` has one: `now` counts from the program's start, pins unconfigured), with the event script `mr_load_events` gave |

use std::collections::VecDeque;

use board_runtime::{BoardInfo, Platform, RtHal, Transport};
use hal::{Clock, Events, Wake};
use hal_fake::{FakeConfig, FakeHal, Script};
use vm_core::{PauseClock, Status, Vm};

use crate::flash::MemFlash;
use crate::js;

/// How far the HAL clock catches up with the page's in one go (D4): a
/// starved Worker (a background tab, a sleeping laptop) skips the rest.
pub const CATCH_UP_US: u64 = 1_000_000;

/// The page's board as programs see it (ADR 0014 D6): `Board::name()` is
/// `playground`, the chip `hal-fake`'s register map (`rp2350`), the pins
/// named as on a Pico 2 (`Pin.new('LED')` is 25).
pub static PLAYGROUND: vm_core::BoardIdentity = vm_core::BoardIdentity {
    name: "playground",
    chip: hal_fake::BOARD_CHIP,
    pin: hal_fake::pin_named,
};

/// The board's clock (`mr_set_clock`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClockMode {
    /// The HAL clock follows the page's (`sleep 0.5` takes half a second).
    Real,
    /// `hal-fake`'s virtual clock, as on the host: waits jump to the
    /// deadline, and a wait nothing can end is a deadlock.
    Virtual,
}

/// The host link of the page: the console's bytes.
#[derive(Default)]
pub struct WebTransport {
    input: VecDeque<u8>,
    output: Vec<u8>,
}

impl WebTransport {
    /// Queues bytes typed or pasted in the page.
    pub fn push_input(&mut self, bytes: &[u8]) {
        self.input.extend(bytes.iter().copied());
    }

    /// True when input is waiting.
    pub fn has_input(&self) -> bool {
        !self.input.is_empty()
    }

    /// Takes what the board sent since the last call.
    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.output)
    }
}

impl Transport for WebTransport {
    fn read(&mut self, buf: &mut [u8]) -> usize {
        let n = buf.len().min(self.input.len());
        for (o, b) in buf.iter_mut().zip(self.input.drain(..n)) {
            *o = b;
        }
        n
    }

    fn write(&mut self, buf: &[u8]) -> usize {
        self.output.extend_from_slice(buf);
        buf.len()
    }
}

/// The page's platform.
pub struct WebPlatform {
    /// The clock mode.
    pub mode: ClockMode,
    /// In real time: page time (µs) minus HAL time.
    offset: i64,
    /// The last `wait` or `idle` could not block: the step loop should
    /// return to the page.
    blocked: bool,
    /// When a blocked board wakes up by itself (HAL time); `None`: only
    /// input can wake it.
    wake_at: Option<u64>,
    /// Microseconds of page time skipped by the catch-up cap, in total.
    skipped_us: u64,
    /// The HAL's configuration for every fresh HAL.
    pub hal_config: FakeConfig,
    /// The event script for the next program's HAL (`mr_load_events`).
    script: Option<Script>,
    /// Counts fresh HALs (the panel starts over when it changes).
    pub generation: u32,
    /// The shadow stack's bottom and size, when known (wasm32).
    stack: Option<(usize, usize)>,
}

impl WebPlatform {
    /// A platform in real time, its HAL clock at 0 now.
    pub fn new(hal_config: FakeConfig) -> WebPlatform {
        WebPlatform {
            mode: ClockMode::Real,
            offset: js::now() as i64,
            blocked: false,
            wake_at: None,
            skipped_us: 0,
            hal_config,
            script: None,
            generation: 0,
            stack: crate::stack_bounds(),
        }
    }

    /// A fresh HAL with this platform's configuration.
    pub fn fresh_hal(&self) -> FakeHal {
        FakeHal::with_config(self.hal_config.clone())
    }

    /// The HAL clock time the page's clock means now (not moved).
    fn target(&self) -> u64 {
        let t = js::now() as i64 - self.offset;
        t.max(0) as u64
    }

    /// In real time, moves the HAL clock up to the page's (at most
    /// [`CATCH_UP_US`] at once), firing its timers and scripted stimuli;
    /// does nothing in virtual time.
    pub fn peg(&mut self, hal: &mut FakeHal) {
        if self.mode != ClockMode::Real {
            return;
        }
        let now = hal.now_us();
        let mut target = self.target();
        if target > now + CATCH_UP_US {
            let skip = target - (now + CATCH_UP_US);
            self.offset += skip as i64;
            self.skipped_us += skip;
            target = now + CATCH_UP_US;
        }
        if target > now {
            hal.advance_to(target);
        }
    }

    /// Switches the clock; real time continues from the HAL's time.
    pub fn set_mode(&mut self, mode: ClockMode, hal: &FakeHal) {
        if mode == ClockMode::Real && self.mode != ClockMode::Real {
            self.offset = js::now() as i64 - hal.now_us() as i64;
        }
        self.mode = mode;
    }

    /// Starts a step: nothing has blocked yet.
    pub fn begin_step(&mut self) {
        self.blocked = false;
    }

    /// True when the last wait could not block (see [`wake_in_us`](Self::wake_in_us)).
    pub fn blocked(&self) -> bool {
        self.blocked
    }

    /// Microseconds of page time until a blocked board wakes by itself:
    /// 0 when it is not blocked (or the time has come), −1 when only
    /// input can wake it.
    pub fn wake_in_us(&self) -> f64 {
        if !self.blocked {
            return 0.0;
        }
        match (self.wake_at, self.mode) {
            (None, _) | (Some(_), ClockMode::Virtual) => -1.0,
            (Some(w), ClockMode::Real) => {
                let at = w as i64 + self.offset;
                ((at as f64) - js::now_us()).max(0.0)
            }
        }
    }

    /// Page time skipped so far because the Worker was starved (D4).
    pub fn skipped_us(&self) -> u64 {
        self.skipped_us
    }

    /// Sets the event script for the next program's HAL.
    pub fn set_script(&mut self, script: Script) {
        self.script = Some(script);
    }

    fn block(&mut self, at: Option<u64>) -> Wake {
        self.blocked = true;
        self.wake_at = at;
        // An early return: `Platform::wait` may return before its deadline.
        Wake::Deadline
    }
}

fn earliest(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

impl Platform for WebPlatform {
    type Hal = FakeHal;
    type Transport = WebTransport;
    type Flash = MemFlash;

    fn run_slice(vm: &mut Vm, hal: &mut RtHal<'_, Self>, budget: u32) -> Status {
        vm_core::run_loop(vm, hal, budget)
    }

    fn wait(
        &mut self,
        hal: &mut FakeHal,
        transport: &mut WebTransport,
        deadline: Option<u64>,
        wake_on_rx: bool,
    ) -> Wake {
        self.blocked = false;
        if wake_on_rx && transport.has_input() {
            return Wake::Event;
        }
        match self.mode {
            // As the host: the clock jumps; nothing can arrive inside a
            // step, so a wait nothing can end is a deadlock.
            ClockMode::Virtual => hal.wait_for_event(deadline),
            ClockMode::Real => {
                self.peg(hal);
                if hal.queued_events() > 0 {
                    return Wake::Event;
                }
                if deadline.is_some_and(|d| d <= hal.now_us()) {
                    return Wake::Deadline;
                }
                let at = earliest(deadline, hal.next_happening_us());
                self.block(at)
            }
        }
    }

    fn idle(&mut self, _hal: &mut FakeHal, transport: &mut WebTransport) {
        self.blocked = false;
        if !transport.has_input() {
            self.block(None);
        }
    }

    fn now_us(&self) -> u64 {
        js::now()
    }

    fn reset(&mut self) {}

    fn info(&self) -> BoardInfo {
        BoardInfo {
            name: "playground",
            firmware: env!("CARGO_PKG_VERSION"),
            identity: &PLAYGROUND,
        }
    }

    fn pause_clock(&self) -> Option<PauseClock> {
        Some(PauseClock::micros(js::now))
    }

    fn stack_free(&self) -> Option<usize> {
        let (bottom, _) = self.stack?;
        Some(crate::stack_here().saturating_sub(bottom))
    }

    fn stack_size(&self) -> Option<usize> {
        self.stack.map(|(_, size)| size)
    }

    fn program_start(&mut self, hal: &mut FakeHal) {
        *hal = self.fresh_hal();
        if let Some(s) = self.script.take() {
            // Checked when it was given (`Port::load_events`).
            let _ = hal.load_script(s);
        }
        self.generation = self.generation.wrapping_add(1);
        self.offset = js::now() as i64;
    }
}
