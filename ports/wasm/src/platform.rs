//! The page as a `board_runtime::Platform` (ADR 0017 D1, D3, D4).
//!
//! | Runtime part | Here |
//! | --- | --- |
//! | HAL | `hal-fake` ([`FakeHal`]): tracing and the pin-write log off, its clock pegged to the page's or virtual ([`ClockMode`]) |
//! | Transport | [`WebTransport`]: an input queue the page fills between steps (at most [`INPUT_CAP`] bytes: the rest is dropped, as a board's receive buffer drops what does not fit), an output buffer the port drains after every slice; it accepts everything (D3: JS cannot drain mid-step, so the runtime must never wait for room), and hands what it holds to the page whenever it reaches [`OUT_HANDOFF`], so the Rust heap never holds more |
//! | `run_slice` | the slice in pieces of [`SUB_BUDGET`] instructions; it ends early once the slice has written [`STEP_OUTPUT`] bytes, so one `mr_step` hands the page a bounded amount of output (backpressure, D3) |
//! | Flash | [`MemFlash`] over a static region |
//! | `wait` | never blocks (D3): in real time it pegs the clock, answers what is due, else records the wake-up time and returns early, which `Platform`'s contract allows; in virtual time it jumps the clock as on the host; in fast-forward too, but a wait that nothing scheduled can end waits for input or a button instead of being a deadlock |
//! | `idle` | records "only input can wake it" |
//! | `program_start` | a fresh `hal-fake` HAL (as each `microraku FILE` has one: `now` counts from the program's start, pins unconfigured), with the event script `mr_load_events` gave |

use std::cell::Cell;
use std::collections::VecDeque;

use board_runtime::{BoardInfo, Platform, RtHal, Transport};
use hal::{Clock, Events, Wake};
use hal_fake::{FakeConfig, FakeHal, Script};
use vm_core::{PauseClock, Status, Vm};

use crate::flash::MemFlash;
use crate::js;

/// How far the HAL clock catches up with the page's in one go (D4): a
/// starved Worker (a background tab, a sleeping laptop) skips the rest.
/// It counts from when the board was due to run again, not from the HAL's
/// last time: a board that waited for a deadline (`sleep 4`) and woke at
/// it was not starved.
pub const CATCH_UP_US: u64 = 1_000_000;

/// Input bytes the transport queues; the rest of a larger paste is
/// dropped (the line editor's own limit is far smaller).
pub const INPUT_CAP: usize = 64 * 1024;

/// Output the transport holds before it hands it to the page at once
/// (`js_write`), even inside a slice or a compile: the Rust heap never
/// holds more than this of console output.
pub const OUT_HANDOFF: usize = 64 * 1024;

/// Output after which a slice, and `Port::step`, end early: one `mr_step`
/// hands the page about this much at most (plus what one [`SUB_BUDGET`]
/// writes), so the Worker's backpressure holds (D3).
pub const STEP_OUTPUT: u64 = 256 * 1024;

/// The instructions a slice runs between two looks at its output.
pub const SUB_BUDGET: u32 = 1_000;

/// Page time beyond which a wake-up is "never" (`sleep Inf`): 2^53 µs,
/// where an `f64` stops counting microseconds exactly (285 years).
pub const NEVER_US: f64 = 9_007_199_254_740_992.0;

thread_local! {
    /// Console bytes written so far; see [`output_total`].
    static WRITTEN: Cell<u64> = const { Cell::new(0) };
}

/// Console bytes the transport has accepted on this thread so far (a
/// counter that only grows; a slice and a step compare two readings).
pub fn output_total() -> u64 {
    WRITTEN.with(|w| w.get())
}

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
    /// deadline, and a wait nothing can end is a deadlock (`just
    /// test-wasm`'s spec run, so its output equals `microraku FILE`'s).
    Virtual,
    /// The page's fast-forward: virtual time, but a wait that nothing
    /// scheduled can end waits for the console or a panel button (the
    /// page can still give one) instead of ending as a deadlock.
    FastForward,
}

/// The host link of the page: the console's bytes.
#[derive(Default)]
pub struct WebTransport {
    input: VecDeque<u8>,
    output: Vec<u8>,
}

impl WebTransport {
    /// Queues bytes typed or pasted in the page, up to [`INPUT_CAP`]
    /// queued; returns how many it took (the rest is dropped).
    pub fn push_input(&mut self, bytes: &[u8]) -> usize {
        let n = bytes.len().min(INPUT_CAP.saturating_sub(self.input.len()));
        self.input.extend(bytes[..n].iter().copied());
        n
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
        WRITTEN.with(|w| w.set(w.get() + buf.len() as u64));
        if self.output.len() >= OUT_HANDOFF {
            // Handed over now (and the buffer freed): a slice or a
            // compile-time `say` loop must not fill the Rust heap.
            js::write(1, &self.take_output());
        }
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
    /// When the board last blocked: the HAL time until which it had
    /// nothing to do (its deadline, or the HAL's next timer or stimulus;
    /// `u64::MAX` when only input could wake it). The next
    /// [`peg`](Self::peg) moves the clock up to it with no catch-up work
    /// and nothing counted as skipped; the cap starts from there.
    quiet_until: Option<u64>,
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
            quiet_until: None,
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

    /// In real time, moves the HAL clock up to the page's, firing its
    /// timers and scripted stimuli; does nothing in virtual time. The
    /// clock goes at most [`CATCH_UP_US`] past the time the board was due
    /// to run again (D4): the HAL's time now or, when it last blocked, the
    /// time it blocked until. Nothing was due before then, so a `sleep 4`
    /// woken at 4 s or a prompt idle for a minute skips nothing; only a
    /// Worker that ran late (a hidden tab, a blocked thread) does.
    pub fn peg(&mut self, hal: &mut FakeHal) {
        if self.mode != ClockMode::Real {
            return;
        }
        let now = hal.now_us();
        let due = self.quiet_until.take().map_or(now, |q| q.max(now));
        let cap = due.saturating_add(CATCH_UP_US);
        let mut target = self.target();
        if target > cap {
            let skip = target - cap;
            self.offset += skip as i64;
            self.skipped_us += skip;
            target = cap;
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

    /// A fresh HAL's clock (at 0) starts now: from here on page time is
    /// HAL time, and nothing counts as skipped.
    pub fn restart_clock(&mut self) {
        self.offset = js::now() as i64;
        self.quiet_until = None;
    }

    /// Starts a step, or the board got work between steps (input, a Run):
    /// nothing has blocked yet.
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
            (Some(w), ClockMode::Real) => {
                // In f64: `sleep Inf` has the deadline u64::MAX, which
                // wraps as an i64 (and the Worker would poll without
                // pause).
                let at = w as f64 + self.offset as f64;
                if at >= NEVER_US {
                    -1.0
                } else {
                    (at - js::now_us()).max(0.0)
                }
            }
            _ => -1.0,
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
        self.quiet_until = Some(at.unwrap_or(u64::MAX));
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
        // In pieces, so a `say` loop cannot write megabytes in one slice
        // (D3: one step hands the page about STEP_OUTPUT at most). A slice
        // that ends early is one whose budget ran out, which every caller
        // handles.
        let start = output_total();
        let mut left = budget;
        loop {
            let b = left.min(SUB_BUDGET);
            let s = vm_core::run_loop(vm, hal, b);
            left -= b;
            if !matches!(s, Status::Yielded) || left == 0 || output_total() - start >= STEP_OUTPUT {
                return s;
            }
        }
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
            // The page's fast-forward: the clock jumps, but when nothing is
            // scheduled the board waits for the page (a key, a button).
            ClockMode::FastForward => match hal.wait_for_event(deadline) {
                Wake::Exhausted => self.block(None),
                w => w,
            },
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
            bootsel: BoardInfo::NO_BOOTLOADER,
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
        self.restart_clock();
    }
}
