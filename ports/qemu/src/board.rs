//! The simulated board of tier 1: pins, timers and scripted stimuli,
//! driven by a real interrupt.
//!
//! QEMU's AN505 has no GPIO a program could toggle or that the outside
//! world could drive, so the pins are simulated here, with the semantics of
//! `hal-fake` (the host's HAL), since the host produced the expected output.
//! What is real is the path events take (docs/design.md, "react / whenever
//! and interrupts"; ADR 0005):
//!
//! - **Interrupts push, the scheduler drains.** One alarm interrupt
//!   ([`crate::alarm`], CMSDK TIMER1) fires at the next HAL timer firing or
//!   scripted stimulus. Its handler, [`on_alarm`], applies everything due:
//!   timers push `TimerFired`, stimuli move input pins and push
//!   `PinRising`/`PinFalling` for listened edges, all into [`EVENTS`], an
//!   `hal::EventRing` that the VM drains through `Events::poll_event`. The
//!   handler never allocates and never runs Raku code.
//! - **Race-free sleep.** [`wait`] checks the ring and executes WFI inside
//!   one critical section (ADR 0005, "Race-free sleep on boards"): an alarm
//!   that fires between the check and the WFI stays pending and wakes it.
//! - **Scripted stimuli.** The program's event script (the same text format
//!   as `hal-fake`'s, compiled into the suite at build time:
//!   `port_common::timeline::Stimulus`) is played back by the alarm at the
//!   scripted times, so pin edges cross the ISR -> ring -> scheduler path
//!   too. Edges carry their scripted time as timestamp, like an edge an ISR
//!   timestamps on entry.
//! - **Time** is the TIMER0 clock ([`crate::cycles`]) re-based at the
//!   program's start ([`start`]): the host's virtual clock starts at 0 with
//!   the program, and event scripts count from there.
//! - **Punctuality.** The alarm handler records how late it applies the
//!   earliest due timer firing or stimulus, and [`wait`] how late a sleep
//!   toward the scheduler's deadline ends
//!   (`port_common::timeline::Punctuality`); the suite fails a program
//!   whose latest action exceeds the tier's tolerance ([`punctuality`]).
//!   A program may ask for a late alarm ([`start`]'s `alarm_skew_us`, the
//!   suite's `late-alarm` flag) so the runner's self-test can prove that
//!   check fails.
//!
//! Semantics follow `hal-fake` (`crates/hal-fake/src/fake.rs`): 30 pins as
//! on the Pico 2, 16 timer ids, a 32-event queue whose usable capacity the
//! program can lower (`--event-queue N`); at equal times, stimuli (in
//! script order) come before timers (in id order); periodic timers keep an
//! absolute schedule; reconfiguring a source removes its stale events.
//!
//! All state lives in one `critical_section::Mutex` shared by the main code
//! and the interrupt; nothing here uses atomics or allocates.

use core::cell::RefCell;

use critical_section::{CriticalSection, Mutex};
use hal::{
    Edges, Event, EventKind, EventRing, HalError, PinId, PinMode, Pull, SourceId, TimerId, Wake,
};
use port_common::timeline::{Action, Due, Punctuality, Table};

use crate::alarm;
use crate::cycles::{self, COUNTS_PER_US, NS_PER_COUNT};
use crate::mmio::{self, Reg};

/// GPIOs, as on the Pico 2 (RP2350A) and in `hal-fake`.
pub const PIN_COUNT: PinId = 30;

/// HAL timer ids, as in `hal-fake`.
pub const TIMER_SLOTS: TimerId = 16;

/// Storage of the event queue; a program may lower the usable capacity
/// (`--event-queue N`, [`start`]).
pub const QUEUE_CAPACITY: usize = 32;

/// The event queue: the alarm interrupt pushes, the VM pops.
pub static EVENTS: EventRing<QUEUE_CAPACITY> = EventRing::new();

static BOARD: Mutex<RefCell<Board>> = Mutex::new(RefCell::new(Board::IDLE));

#[derive(Clone, Copy)]
struct SoftTimer {
    /// Next firing, microseconds since the program started.
    next_us: u64,
    /// 0: one-shot.
    period_us: u64,
}

/// Pins (one bit per pin), timers, the stimulus script and the clock base.
struct Board {
    /// TIMER0 count at the program's start.
    epoch: u64,
    /// Pins configured at all, and the outputs among them.
    configured: u32,
    outputs: u32,
    /// Level driven from outside (script, pull resistor).
    input: u32,
    /// Output latch.
    latch: u32,
    /// Listened edges.
    rising: u32,
    falling: u32,
    timers: [Option<SoftTimer>; TIMER_SLOTS as usize],
    script: Table<'static>,
    /// Next stimulus to apply.
    cursor: usize,
    /// Counts spent sleeping in WFI since the program started.
    idle_counts: u64,
    /// The last sleep: when WFI started and when it returned (counts since
    /// the program started).
    last_sleep: (u64, u64),
    /// How late timers, stimuli and deadlines were acted on.
    punctuality: Punctuality,
    /// Counts added to every alarm (0 except in the runner's self-test).
    alarm_skew: u64,
    /// `PADS_BANK0` `GPIOn` and `IO_BANK0` `GPIOn_CTRL` ([`crate::mmio`]).
    pads: [u32; mmio::BANK0_PINS],
    ctrl: [u32; mmio::BANK0_PINS],
}

impl Board {
    const IDLE: Board = Board {
        epoch: 0,
        configured: 0,
        outputs: 0,
        input: 0,
        latch: 0,
        rising: 0,
        falling: 0,
        timers: [None; TIMER_SLOTS as usize],
        script: Table::EMPTY,
        cursor: 0,
        idle_counts: 0,
        last_sleep: (u64::MAX, 0),
        punctuality: Punctuality::NEW,
        alarm_skew: 0,
        pads: [mmio::PAD_RESET; mmio::BANK0_PINS],
        ctrl: [mmio::FUNCSEL_NULL; mmio::BANK0_PINS],
    };

    fn now_counts(&self) -> u64 {
        cycles::now().saturating_sub(self.epoch)
    }

    fn now_us(&self) -> u64 {
        self.now_counts() / COUNTS_PER_US
    }

    /// The next stimulus or timer firing and its time; a stimulus first at
    /// equal times.
    fn next_due(&self) -> Option<(Due, u64)> {
        let script = self.script.stimulus(self.cursor).map(|s| s.at_us);
        let timer = self.timers.iter().flatten().map(|t| t.next_us).min();
        match (script, timer) {
            (Some(a), Some(b)) if b < a => Some((Due::Timer, b)),
            (Some(a), _) => Some((Due::Stimulus, a)),
            (None, b) => b.map(|b| (Due::Timer, b)),
        }
    }

    /// The time of the next stimulus or timer firing.
    fn next_happening(&self) -> Option<u64> {
        self.next_due().map(|(_, at)| at)
    }

    /// Records how late the board acts on `due`, due at `at_us`, if it is
    /// due at `now_counts`.
    fn note_late(&mut self, due: Due, at_us: u64, now_counts: u64) {
        let due_counts = at_us.saturating_mul(COUNTS_PER_US);
        if let Some(late) = now_counts.checked_sub(due_counts) {
            self.punctuality
                .record(due, at_us, late.saturating_mul(NS_PER_COUNT));
        }
    }

    /// Arms the alarm for the next happening, or `deadline_us` if earlier;
    /// disarms it when there is neither.
    fn rearm(&self, deadline_us: Option<u64>) {
        let at = match (self.next_happening(), deadline_us) {
            (Some(a), Some(b)) => a.min(b),
            (None, None) => return alarm::disarm(),
            (a, b) => a.or(b).unwrap_or(0),
        };
        let target = self.epoch.saturating_add(at.saturating_mul(COUNTS_PER_US));
        alarm::arm(target.saturating_sub(cycles::now()) + self.alarm_skew);
    }

    /// Applies every stimulus and timer firing due at `now_counts`, in time
    /// order (as `hal-fake`'s `run_due`), and records how late the earliest
    /// of them is applied.
    fn run_due(&mut self, cs: CriticalSection<'_>, now_counts: u64) {
        let now_us = now_counts / COUNTS_PER_US;
        let mut first = true;
        while let Some((due, t)) = self.next_due().filter(|&(_, t)| t <= now_us) {
            if first {
                self.note_late(due, t, now_counts);
                first = false;
            }
            while let Some(s) = self.script.stimulus(self.cursor).filter(|s| s.at_us <= t) {
                self.cursor += 1;
                self.apply(cs, s.action, s.at_us);
            }
            for id in 0..TIMER_SLOTS {
                let Some(mut tm) = self.timers[usize::from(id)].filter(|tm| tm.next_us <= t) else {
                    continue;
                };
                EVENTS.push_in(
                    cs,
                    Event::new(SourceId::timer(id), EventKind::TimerFired, tm.next_us),
                );
                // A one-shot timer, or a periodic one whose next firing would
                // pass the end of time, stops.
                self.timers[usize::from(id)] = match tm.next_us.checked_add(tm.period_us) {
                    Some(next) if tm.period_us != 0 => {
                        tm.next_us = next;
                        Some(tm)
                    }
                    _ => None,
                };
            }
        }
    }

    fn apply(&mut self, cs: CriticalSection<'_>, action: Action, at_us: u64) {
        match action {
            // The suite builder rejects scripts naming other pins.
            Action::PinEdge { pin, .. } | Action::PinLevel { pin, .. } if pin >= PIN_COUNT => {}
            Action::PinEdge { pin, rising } => {
                // Move silently to the opposite level so exactly one edge
                // follows.
                self.set_input(pin, !rising);
                self.drive_input(cs, pin, rising, at_us);
            }
            Action::PinLevel { pin, high } => self.drive_input(cs, pin, high, at_us),
            Action::Custom { index, data } => {
                EVENTS.push_in(
                    cs,
                    Event::new(SourceId::custom(index), EventKind::Custom(data), at_us),
                );
            }
        }
    }

    fn set_input(&mut self, pin: PinId, high: bool) {
        let bit = 1 << pin;
        if high {
            self.input |= bit;
        } else {
            self.input &= !bit;
        }
    }

    /// The outside world drives an input level: an edge event if the level
    /// changes and the pin is an input listening for that edge.
    fn drive_input(&mut self, cs: CriticalSection<'_>, pin: PinId, high: bool, at_us: u64) {
        let bit = 1 << pin;
        let changed = (self.input & bit != 0) != high;
        self.set_input(pin, high);
        let is_input = self.configured & !self.outputs & bit != 0;
        let (listened, kind) = if high {
            (self.rising, EventKind::PinRising)
        } else {
            (self.falling, EventKind::PinFalling)
        };
        if changed && is_input && listened & bit != 0 {
            EVENTS.push_in(cs, Event::new(SourceId::pin(pin), kind, at_us));
        }
    }

    fn pin_bit(pin: PinId) -> Result<u32, HalError> {
        if pin < PIN_COUNT {
            Ok(1 << pin)
        } else {
            Err(HalError::InvalidPin)
        }
    }

    fn output_bit(&self, pin: PinId) -> Result<u32, HalError> {
        let bit = Self::pin_bit(pin)?;
        if self.configured & self.outputs & bit == 0 {
            return Err(HalError::WrongMode);
        }
        Ok(bit)
    }

    fn write_latch(&mut self, bit: u32, high: bool) {
        if high {
            self.latch |= bit;
        } else {
            self.latch &= !bit;
        }
    }
}

/// Runs `f` on the board inside a critical section.
fn with<R>(f: impl FnOnce(CriticalSection<'_>, &mut Board) -> R) -> R {
    critical_section::with(|cs| f(cs, &mut BOARD.borrow_ref_mut(cs)))
}

/// Interrupt 4 (TIMER1, [`crate::alarm`]): applies what is due, recording
/// how late the earliest of it is, and arms the alarm for what comes next.
pub fn on_alarm() {
    with(|cs, b| {
        alarm::disarm();
        let now = b.now_counts();
        b.run_due(cs, now);
        b.rearm(None);
    });
}

/// Unmasks the alarm interrupt; call once at boot.
pub fn init() {
    alarm::init();
}

/// Starts a program: clock 0 is now, every pin unconfigured, no timer
/// running, the queue empty with `queue` usable slots (0: all of them),
/// and `script` (stimuli in time order) to play. Every alarm fires
/// `alarm_skew_us` late: 0 except in the runner's self-test of
/// [`punctuality`].
pub fn start(script: Table<'static>, queue: u32, alarm_skew_us: u64) {
    let epoch = cycles::now();
    with(|_, b| {
        *b = Board {
            epoch,
            script,
            alarm_skew: alarm_skew_us.saturating_mul(COUNTS_PER_US),
            ..Board::IDLE
        };
        EVENTS.clear();
        EVENTS.reset_dropped();
        EVENTS.set_limit(match queue {
            0 => QUEUE_CAPACITY,
            n => n as usize,
        });
        b.rearm(None);
    });
}

/// Ends a program: no timer or stimulus fires any more, so nothing
/// interrupts the next program (whose instruction count must not depend on
/// this one).
pub fn stop() {
    with(|_, b| {
        *b = Board::IDLE;
        alarm::disarm();
        EVENTS.clear();
    });
}

/// Microseconds since the program started.
pub fn now_us() -> u64 {
    with(|_, b| b.now_us())
}

/// Timer counts since the program started.
pub fn now_counts() -> u64 {
    with(|_, b| b.now_counts())
}

/// Timer counts the program spent sleeping in WFI so far.
pub fn idle_counts() -> u64 {
    with(|_, b| b.idle_counts)
}

/// When the last sleep in WFI started and ended (counts since the program
/// started; an empty range before the first).
pub fn last_sleep() -> (u64, u64) {
    with(|_, b| b.last_sleep)
}

/// How late the program's timers, stimuli and deadlines were acted on so
/// far: by the alarm handler for timers and stimuli (interrupt entry and
/// the handler's own work), by [`wait`] for a deadline it slept toward
/// (the wake-up and the return from the sleep). Read it before the
/// program's HAL is dropped ([`stop`] clears it).
pub fn punctuality() -> Punctuality {
    with(|_, b| b.punctuality)
}

/// `Events::wait_for_event`: sleeps until an event is queued or the
/// deadline (microseconds since the program started) has passed.
/// [`Wake::Exhausted`] when there is no deadline and no timer or stimulus
/// is left that could ever queue one.
///
/// A deadline that passes while it sleeps is recorded in [`punctuality`]
/// (one that had passed before the call is the program's lateness, not the
/// board's, and is not).
pub fn wait(deadline_us: Option<u64>) -> Wake {
    let mut slept = false;
    loop {
        let woke = with(|cs, b| {
            if !EVENTS.is_empty_in(cs) {
                return Some(Wake::Event);
            }
            if let Some(d) = deadline_us {
                let now = b.now_counts();
                if now >= d.saturating_mul(COUNTS_PER_US) {
                    if slept {
                        b.note_late(Due::Deadline, d, now);
                    }
                    return Some(Wake::Deadline);
                }
            }
            if deadline_us.is_none() && b.next_happening().is_none() {
                return Some(Wake::Exhausted);
            }
            // Check and sleep in one critical section: WFI wakes on the
            // pending alarm even with interrupts masked, and the handler runs
            // when the section ends.
            b.rearm(deadline_us);
            slept = true;
            let before = cycles::now();
            cortex_m::asm::wfi();
            let after = cycles::now();
            b.idle_counts += after.saturating_sub(before);
            b.last_sleep = (
                before.saturating_sub(b.epoch),
                after.saturating_sub(b.epoch),
            );
            None
        });
        // The alarm's handler ran here; it may have queued an event.
        if let Some(wake) = woke {
            return wake;
        }
    }
}

// ---- the live board of the tether firmware (`src/tether`) -------------------

/// The tether firmware's sleep (`board_runtime::Platform::wait`): like
/// [`wait`], and it also returns [`Wake::Event`] as soon as `input(cs)`
/// is true (the host link has bytes to read: the UART's receive
/// interrupt wakes the WFI). [`Wake::Exhausted`] when there is no input,
/// no deadline, and no timer that could ever queue an event: on this
/// board nothing outside a program moves its pins (there is no event
/// script), so the program waits for something that cannot happen, as
/// the host's `hal-fake` reports it.
///
/// Check and WFI share one critical section (ADR 0005), so a byte or an
/// alarm arriving between them still wakes the sleep. Nothing is
/// measured: the tether firmware runs in real time, not under the
/// suite's deterministic `-icount`.
#[allow(dead_code)] // the tether firmware's; the suite firmware uses `wait`
pub fn wait_live(deadline_us: Option<u64>, input: impl Fn(CriticalSection<'_>) -> bool) -> Wake {
    loop {
        let woke = with(|cs, b| {
            if !EVENTS.is_empty_in(cs) || input(cs) {
                return Some(Wake::Event);
            }
            if let Some(d) = deadline_us {
                if b.now_counts() >= d.saturating_mul(COUNTS_PER_US) {
                    return Some(Wake::Deadline);
                }
            }
            if deadline_us.is_none() && b.next_happening().is_none() {
                return Some(Wake::Exhausted);
            }
            b.rearm(deadline_us);
            cortex_m::asm::wfi();
            None
        });
        // An interrupt handler ran here (the alarm, or the UART's).
        if let Some(wake) = woke {
            return wake;
        }
    }
}

/// The tether firmware's idle sleep (`board_runtime::Platform::idle`): one
/// WFI unless `input(cs)` or an event is already there. The alarm is
/// armed for the next timer firing or, when none is running, for the
/// longest wait ([`alarm::MAX_COUNTS`]), so the polled clock
/// ([`crate::cycles`]) is read at least once per wrap however long the
/// board waits for its host. Spurious returns are fine: the caller loops.
#[allow(dead_code)] // the tether firmware's
pub fn idle(input: impl Fn(CriticalSection<'_>) -> bool) {
    with(|cs, b| {
        if !EVENTS.is_empty_in(cs) || input(cs) {
            return;
        }
        if b.next_happening().is_some() {
            b.rearm(None);
        } else {
            alarm::arm(alarm::MAX_COUNTS);
        }
        cortex_m::asm::wfi();
    });
}

/// The tether firmware's end of a job (`board_runtime::Platform::quiesce`):
/// no timer runs, no pin edge is listened to, nothing is queued. Pins
/// keep their mode and level, as on a real board (an LED a program left on
/// stays on), and the clock keeps its base until the next program starts
/// ([`start`]).
#[allow(dead_code)] // the tether firmware's
pub fn quiesce() {
    with(|_, b| {
        b.timers = [None; TIMER_SLOTS as usize];
        b.rising = 0;
        b.falling = 0;
        b.script = Table::EMPTY;
        b.cursor = 0;
        EVENTS.clear();
        b.rearm(None);
    });
}

// ---- pins and timers (the `hal` traits of `QemuHal` forward here) ---------------------

/// `Pins::pin_configure`.
pub fn pin_configure(pin: PinId, mode: PinMode, pull: Pull) -> Result<(), HalError> {
    let bit = Board::pin_bit(pin)?;
    with(|cs, b| {
        b.configured |= bit;
        b.rising &= !bit;
        b.falling &= !bit;
        match mode {
            PinMode::Output => {
                b.outputs |= bit;
                b.latch &= !bit;
            }
            PinMode::Input => {
                b.outputs &= !bit;
                match pull {
                    Pull::Up => b.set_input(pin, true),
                    Pull::Down => b.set_input(pin, false),
                    Pull::None => {}
                }
            }
        }
        // As the board's HAL (and hal-fake): SIO's pin, input enabled,
        // the pulls asked for.
        let n = usize::from(pin);
        b.ctrl[n] = (b.ctrl[n] & !0x1F) | mmio::FUNCSEL_SIO;
        let pulls = match pull {
            Pull::Up => mmio::PAD_PUE,
            Pull::Down => mmio::PAD_PDE,
            Pull::None => 0,
        };
        let keep = !(mmio::PAD_PUE | mmio::PAD_PDE | mmio::PAD_OD | mmio::PAD_ISO);
        b.pads[n] = (b.pads[n] & keep) | mmio::PAD_IE | pulls;
        EVENTS.purge_in(cs, SourceId::pin(pin));
    });
    Ok(())
}

/// `Pins::pin_pull`: a floating input follows its pull (as on `hal-fake`),
/// an edge event if that changes its level while it listens.
pub fn pin_pull(pin: PinId, pull: Pull) -> Result<(), HalError> {
    let bit = Board::pin_bit(pin)?;
    with(|cs, b| {
        if b.configured & !b.outputs & bit == 0 {
            return Err(HalError::WrongMode);
        }
        let at = b.now_us();
        match pull {
            Pull::Up => b.drive_input(cs, pin, true, at),
            Pull::Down => b.drive_input(cs, pin, false, at),
            Pull::None => {}
        }
        // As on the board: the pad register shows the pulls.
        let pulls = match pull {
            Pull::Up => mmio::PAD_PUE,
            Pull::Down => mmio::PAD_PDE,
            Pull::None => 0,
        };
        let n = usize::from(pin);
        b.pads[n] = (b.pads[n] & !(mmio::PAD_PUE | mmio::PAD_PDE)) | pulls;
        Ok(())
    })
}

/// `Pins::pin_set`.
pub fn pin_set(pin: PinId, high: bool) -> Result<(), HalError> {
    with(|_, b| {
        let bit = b.output_bit(pin)?;
        b.write_latch(bit, high);
        Ok(())
    })
}

/// `Pins::pin_toggle`: the new level.
pub fn pin_toggle(pin: PinId) -> Result<bool, HalError> {
    with(|_, b| {
        let bit = b.output_bit(pin)?;
        let high = b.latch & bit == 0;
        b.write_latch(bit, high);
        Ok(high)
    })
}

/// `Pins::pin_read`: the latch of an output, the input level of an input.
pub fn pin_read(pin: PinId) -> Result<bool, HalError> {
    let bit = Board::pin_bit(pin)?;
    with(|_, b| {
        if b.configured & bit == 0 {
            return Err(HalError::WrongMode);
        }
        let level = if b.outputs & bit != 0 {
            b.latch
        } else {
            b.input
        };
        Ok(level & bit != 0)
    })
}

/// `Pins::pin_listen`: queued edges no longer listened to are removed.
pub fn pin_listen(pin: PinId, edges: Edges) -> Result<(), HalError> {
    let bit = Board::pin_bit(pin)?;
    let source = SourceId::pin(pin);
    with(|cs, b| {
        if b.configured & !b.outputs & bit == 0 {
            return Err(HalError::WrongMode);
        }
        let set = |mask: &mut u32, on: bool| {
            if on {
                *mask |= bit;
            } else {
                *mask &= !bit;
            }
        };
        set(&mut b.rising, edges.contains(Edges::RISING));
        set(&mut b.falling, edges.contains(Edges::FALLING));
        EVENTS.retain_in(cs, |e| {
            e.source != source
                || match e.kind {
                    EventKind::PinRising => edges.contains(Edges::RISING),
                    EventKind::PinFalling => edges.contains(Edges::FALLING),
                    _ => false,
                }
        });
        Ok(())
    })?;
    if !edges.is_empty() {
        // `$pin.dropped` stays exact however many other sources overflow.
        EVENTS.track(source);
    }
    Ok(())
}

// ---- MMIO (the RP2350 blocks of `crate::mmio`, as hal-fake simulates them) ----

/// `Mmio::mmio_read32`.
pub fn mmio_read32(addr: u32) -> Result<u32, HalError> {
    if !addr.is_multiple_of(4) {
        return Err(HalError::Misaligned);
    }
    let reg = mmio::decode(addr).ok_or(HalError::BadAddress)?;
    if !reg.readable() {
        return Err(HalError::AccessDenied);
    }
    with(|_, b| {
        let pad = (b.outputs & b.latch) | (!b.outputs & b.input);
        Ok(match reg {
            Reg::CpuId | Reg::In(1) => 0,
            Reg::In(_) => pad,
            Reg::Out(_) => b.latch,
            Reg::Oe(_) => b.outputs,
            Reg::IoStatus(n) => {
                // The SIO signals reach the pad only while SIO is selected.
                let sio = b.ctrl[n] & 0x1F == mmio::FUNCSEL_SIO;
                let bit =
                    |word: u32, on: bool, b: u32| if on && word >> n & 1 != 0 { b } else { 0 };
                bit(pad, true, mmio::STATUS_INFROMPAD)
                    | bit(b.latch, sio, mmio::STATUS_OUTTOPAD)
                    | bit(b.outputs, sio, mmio::STATUS_OETOPAD)
            }
            Reg::IoCtrl(n, _) => b.ctrl[n],
            Reg::Pad(n, _) => b.pads[n],
            Reg::TimerRaw(high) => {
                let us = b.now_us();
                if high {
                    (us >> 32) as u32
                } else {
                    us as u32
                }
            }
            Reg::IoIntr | Reg::PadsVoltage | Reg::Denied => 0,
        })
    })
}

/// `Mmio::mmio_write32`: the pin writes it causes (pins whose driven level
/// changed, and their new levels) as bit masks, for the HAL's pin log.
pub fn mmio_write32(addr: u32, value: u32) -> Result<(u32, u32), HalError> {
    if !addr.is_multiple_of(4) {
        return Err(HalError::Misaligned);
    }
    let reg = mmio::decode(addr).ok_or(HalError::BadAddress)?;
    if !reg.writable() || reg.value_denied(value) {
        return Err(HalError::AccessDenied);
    }
    let all = (1u32 << PIN_COUNT) - 1;
    with(|cs, b| {
        let mut wrote = 0;
        match reg {
            Reg::Out(op) => {
                let old = b.latch;
                b.latch = op.apply(old, value) & all;
                // A latch change shows on output pins only.
                wrote = (old ^ b.latch) & b.outputs;
            }
            Reg::Oe(op) => {
                let old = b.outputs;
                let new = op.apply(old, value) & all;
                let on = new & !old;
                let pad_before = !old & b.input;
                // Pins becoming outputs show their latch: a write if the
                // pad level changes (hal-fake logs it the same way).
                wrote = on & (b.latch ^ pad_before);
                b.configured |= old ^ new;
                b.outputs = new;
                b.rising &= !on;
                b.falling &= !on;
            }
            Reg::IoCtrl(n, op) => b.ctrl[n] = op.apply(b.ctrl[n], value),
            Reg::Pad(n, op) => {
                b.pads[n] = op.apply(b.pads[n], value);
                // An input follows its pull: PUE alone high, PDE alone low.
                let pin = n as PinId;
                if b.outputs & (1 << n) == 0 {
                    let pads = b.pads[n];
                    match (pads & mmio::PAD_PUE != 0, pads & mmio::PAD_PDE != 0) {
                        (true, false) => b.drive_input(cs, pin, true, b.now_us()),
                        (false, true) => b.drive_input(cs, pin, false, b.now_us()),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        Ok((wrote, b.latch))
    })
}

/// `Timers::timer_start`.
pub fn timer_start(id: TimerId, delay_us: u64, period_us: u64) -> Result<(), HalError> {
    if id >= TIMER_SLOTS {
        return Err(HalError::InvalidTimer);
    }
    with(|cs, b| {
        let next_us = b
            .now_us()
            .checked_add(delay_us)
            .ok_or(HalError::InvalidConfig)?;
        b.timers[usize::from(id)] = Some(SoftTimer { next_us, period_us });
        EVENTS.purge_in(cs, SourceId::timer(id));
        b.rearm(None);
        Ok(())
    })
}

/// `Timers::timer_cancel`: whether it was running.
pub fn timer_cancel(id: TimerId) -> Result<bool, HalError> {
    if id >= TIMER_SLOTS {
        return Err(HalError::InvalidTimer);
    }
    with(|cs, b| {
        let was_running = b.timers[usize::from(id)].take().is_some();
        EVENTS.purge_in(cs, SourceId::timer(id));
        b.rearm(None);
        Ok(was_running)
    })
}

/// The QEMU board as programs see it (ADR 0014 D6): `Board::name()` is
/// `qemu`, its chip the RP2350 whose registers `mmio.rs` simulates, and
/// its simulated pins are named as a Pico 2's (`LED` is GPIO 25, `TEST0`
/// and `TEST1` GPIO 2 and 3, `GP0` up to `GP28`). Both firmwares use it.
pub static IDENTITY: vm_core::BoardIdentity = vm_core::BoardIdentity {
    name: "qemu",
    chip: "rp2350",
    pin: pin_named,
};

fn pin_named(name: &str) -> Option<hal::PinId> {
    rp2_logic::boards::PICO2.pin(name).map(hal::PinId::from)
}
