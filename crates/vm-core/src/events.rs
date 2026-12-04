//! HAL event subscriptions: how events from the HAL's queue reach Raku
//! (`docs/adr/0009-supplies-react-and-hal-events.md`).
//!
//! ISRs only push into the HAL's fixed-size ring (ADR 0005). The scheduler
//! drains it ([`Vm::poll_hal`], each time it picks the next coroutine) and
//! hands every event to the open **subscriptions** of its source: a pin's
//! edges (`$pin.falling`) or a HAL timer (`Supply.interval`). A
//! subscription buffers a few events and wakes the coroutine waiting in
//! [`Vm::next_event`] — the "pump" of a Supply tap, written in the prelude,
//! which emits each event to the tap. Nothing here allocates: draining,
//! buffering and waking only write words of existing objects.
//!
//! **Subscription** (`kind::EVSUB`, scan 3):
//!
//! | Word | Field |
//! | --- | --- |
//! | 0 `NEXT` | next open subscription (the VM's list, a GC root) |
//! | 1 `WAITER` | coroutine parked in [`Vm::next_event`] (EMPTY: none) |
//! | 2 `CONSUMER` | the coroutine that reads it (to know whether it will drain the buffer) |
//! | 3 `INFO` | raw: source (`SourceId::raw`, bits 0–15), edges (bits 16–17), [`SF_CLOSED`] |
//! | 4 `HEAD`, 5 `LEN` | raw: the event buffer's first slot and length |
//! | 6 `DROPPED` | raw: events dropped because the buffer was full |
//! | 7 `LAST` | raw: the code of the event [`Vm::next_event`] returned last ([`EV_TIMER`] before any) |
//! | 8.. | raw: [`QUEUE`] slots of `[timestamp lo, timestamp hi, code]` |
//! | 32 `DUE`, 33 | raw: a timer's next due time (µs, lo and hi; all ones: none) |
//! | 34 `PERIOD` | raw: a timer's period (µs, saturated at `u32::MAX`; 0: once) |
//!
//! `DUE` and `PERIOD` let the idle-time collector see the HAL timers
//! (`Supply.interval`), which the scheduler's own timer list does not
//! ([`Vm::next_hal_due`], ADR 0015 D5). They are set at subscribe time and
//! advanced per event; a pin subscription leaves them at "none".
//!
//! `LAST` exists because the slot an event was read from cannot be read
//! again: once a full buffer is popped, the next drain writes at
//! `(HEAD + LEN) % QUEUE`, the slot just returned. So the prelude's pump
//! reads the timestamp (`&__event-next`, an `Instant`) and then the edge
//! (`&__event-edge`, from `LAST`) without the VM building a List for the
//! pair (ADR 0015 D3).
//!
//! **Back-pressure.** The HAL ring is where overflow is meant to happen
//! (it counts drops per source for `$pin.dropped`). So the drain stops
//! while some subscription's buffer is full and its consumer is about to
//! run (READY): the remaining events wait in the ring, and its own
//! overflow accounting applies. Only a consumer that is parked on
//! something else (a whenever body sleeping) loses events in the VM; they
//! are counted in its `DROPPED` and included in `$pin.dropped` too, so the
//! drain never blocks other sources behind a stalled one.

use hal::{Edges, Event, EventKind, Hal, HalError, PinId, SourceId, SourceKind};

use crate::coro::state;
use crate::native::Ctl;
use crate::object::kind;
use crate::value::Value;
use crate::vm::{Vm, VmResult};

/// Subscription word indices.
pub mod sw {
    #![allow(missing_docs)]
    pub const NEXT: usize = 0;
    pub const WAITER: usize = 1;
    pub const CONSUMER: usize = 2;
    pub const INFO: usize = 3;
    pub const HEAD: usize = 4;
    pub const LEN: usize = 5;
    pub const DROPPED: usize = 6;
    pub const LAST: usize = 7;
    pub const RING: usize = 8;
    pub const DUE: usize = RING + 3 * super::QUEUE;
    pub const PERIOD: usize = DUE + 2;
    /// Traced words (`NEXT`, `WAITER`, `CONSUMER`).
    pub const SCAN: u16 = 3;
}

/// Events a subscription buffers between two reads by its consumer.
pub const QUEUE: usize = 8;
const WORDS: usize = sw::PERIOD + 1;

/// `INFO` flag: closed (no longer in the VM's list).
pub const SF_CLOSED: u32 = 1 << 24;

/// Event code of a timer firing (see [`Vm::next_event`]).
pub const EV_TIMER: u32 = 0;
/// Event code of a rising edge.
pub const EV_RISING: u32 = 1;
/// Event code of a falling edge.
pub const EV_FALLING: u32 = 2;

/// HAL timer ids the VM hands out to subscriptions (one `u32` bitmap).
const MAX_TIMERS: u16 = 32;

impl Vm {
    // ---- subscription words ----------------------------------------------------

    fn sub_word(&self, s: Value, i: usize) -> u32 {
        self.heap.word(s.heap_ref(), i)
    }

    fn set_sub_word(&mut self, s: Value, i: usize, w: u32) {
        self.heap.set_word(s.heap_ref(), i, w)
    }

    fn sub_source(&self, s: Value) -> SourceId {
        SourceId::from_raw(self.sub_word(s, sw::INFO) as u16)
    }

    fn sub_edges(&self, s: Value) -> u32 {
        (self.sub_word(s, sw::INFO) >> 16) & 3
    }

    /// True for a subscription object.
    pub fn is_subscription(&self, v: Value) -> bool {
        self.heap_kind(v) == kind::EVSUB
    }

    /// True once [`Vm::unsubscribe`] closed `s`.
    pub fn subscription_closed(&self, s: Value) -> bool {
        self.sub_word(s, sw::INFO) & SF_CLOSED != 0
    }

    /// The exception for a failed HAL call: `"<what>: <reason>"`.
    pub fn hal_error(&mut self, what: &str, e: HalError) -> Ctl {
        let mut m = alloc::string::String::from(what);
        m.push_str(": ");
        m.push_str(e.as_str());
        self.die_str(&m)
    }

    fn new_subscription(&mut self, source: SourceId, edges: u32) -> VmResult<Value> {
        let r = self.alloc(gc::Header::new(kind::EVSUB, 0, sw::SCAN), WORDS * 4)?;
        let s = Value::from_ref(r);
        for i in 0..WORDS {
            self.set_sub_word(s, i, 0);
        }
        self.set_sub_word(s, sw::DUE, u32::MAX);
        self.set_sub_word(s, sw::DUE + 1, u32::MAX);
        self.set_sub_word(s, sw::INFO, source.raw() as u32 | edges << 16);
        Ok(s)
    }

    fn link_subscription(&mut self, s: Value) {
        self.set_field(s, sw::NEXT, self.subs);
        self.subs = s;
    }

    // ---- opening and closing ---------------------------------------------------------

    /// Subscribes to the edges of input pin `pin` (`$pin.rising`,
    /// `.falling`, `.edges`): the HAL listens to the union of the edges of
    /// every open subscription of the pin.
    pub fn subscribe_pin(
        &mut self,
        hal: &mut dyn Hal,
        pin: PinId,
        edges: Edges,
    ) -> VmResult<Value> {
        let Some(source) = SourceId::try_new(SourceKind::Pin, pin) else {
            return Err(self.hal_error("pin", HalError::InvalidPin));
        };
        let s = self.new_subscription(source, edges.bits() as u32)?;
        let want = self.pin_edges(source) | edges;
        if let Err(e) = hal.pin_listen(pin, want) {
            return Err(self.hal_error("cannot listen to pin", e));
        }
        self.link_subscription(s);
        Ok(s)
    }

    /// Subscribes to a HAL timer firing after `delay_us`, then every
    /// `period_us` (0: once). `Ok(None)` when the HAL has no free timer
    /// (the prelude then uses the scheduler's own timers).
    pub fn subscribe_timer(
        &mut self,
        hal: &mut dyn Hal,
        delay_us: u64,
        period_us: u64,
    ) -> VmResult<Option<Value>> {
        let slots = hal.timer_slots().min(MAX_TIMERS);
        let Some(id) = (0..slots).find(|&i| self.timer_ids & (1 << i) == 0) else {
            return Ok(None);
        };
        let s = self.new_subscription(SourceId::timer(id), 0)?;
        let due = hal.now_us().saturating_add(delay_us);
        match hal.timer_start(id, delay_us, period_us) {
            Ok(()) => {}
            Err(HalError::Unsupported) => return Ok(None),
            Err(e) => return Err(self.hal_error("cannot start timer", e)),
        }
        self.set_due(s, due);
        self.set_sub_word(s, sw::PERIOD, period_us.min(u64::from(u32::MAX)) as u32);
        self.timer_ids |= 1 << id;
        self.link_subscription(s);
        Ok(Some(s))
    }

    /// The union of the edges of the open subscriptions to `source`.
    fn pin_edges(&self, source: SourceId) -> Edges {
        let mut bits = 0;
        let mut s = self.subs;
        while !s.is_empty() {
            if self.sub_source(s) == source {
                bits |= self.sub_edges(s);
            }
            s = self.field(s, sw::NEXT);
        }
        Edges::from_bits(bits as u8)
    }

    /// Closes a subscription (a tap was closed, a `react` ended): stops the
    /// HAL timer or narrows the pin's listening, and wakes the waiting
    /// coroutine, whose [`Vm::next_event`] then reports the end. Closing
    /// twice does nothing.
    pub fn unsubscribe(&mut self, hal: &mut dyn Hal, s: Value) {
        if self.subscription_closed(s) {
            return;
        }
        // Unlink.
        let next = self.field(s, sw::NEXT);
        if self.subs.same(s) {
            self.subs = next;
        } else {
            let mut p = self.subs;
            while !p.is_empty() {
                let n = self.field(p, sw::NEXT);
                if n.same(s) {
                    self.set_field(p, sw::NEXT, next);
                    break;
                }
                p = n;
            }
        }
        self.set_field(s, sw::NEXT, Value::EMPTY);
        let w = self.field(s, sw::WAITER);
        self.close_sub(hal, s);
        if !w.is_empty() && self.coro_state(w) == state::PARKED {
            self.enqueue(w);
        }
    }

    /// Marks `s` closed and releases its HAL side (it is unlinked already).
    fn close_sub(&mut self, hal: &mut dyn Hal, s: Value) {
        let info = self.sub_word(s, sw::INFO);
        self.set_sub_word(s, sw::INFO, info | SF_CLOSED);
        // Its losses still count for `$pin.dropped`.
        let dropped = self.sub_word(s, sw::DROPPED);
        if dropped > 0 {
            let raw = info as u16;
            match self.sub_dropped.iter_mut().find(|e| e.0 == raw) {
                Some(e) => e.1 = e.1.saturating_add(dropped),
                None => self.sub_dropped.push((raw, dropped)),
            }
            self.set_sub_word(s, sw::DROPPED, 0);
        }
        self.set_field(s, sw::WAITER, Value::EMPTY);
        self.set_field(s, sw::CONSUMER, Value::EMPTY);
        self.set_sub_word(s, sw::LEN, 0);
        let source = self.sub_source(s);
        match source.kind() {
            SourceKind::Timer => {
                let id = source.index();
                let _ = hal.timer_cancel(id);
                if id < MAX_TIMERS {
                    self.timer_ids &= !(1 << id);
                }
            }
            SourceKind::Pin => {
                let want = self.pin_edges(source);
                let _ = hal.pin_listen(source.index(), want);
            }
            _ => {}
        }
    }

    /// Releases the HAL side of the subscriptions [`Vm::reset`] dropped (at
    /// the start of the next [`Vm::run`]).
    pub(crate) fn release_dead_subs(&mut self, hal: &mut dyn Hal) {
        while !self.dead_subs.is_empty() {
            let s = self.dead_subs;
            self.dead_subs = self.field(s, sw::NEXT);
            self.set_field(s, sw::NEXT, Value::EMPTY);
            self.close_sub(hal, s);
        }
    }

    /// Moves every open subscription to the dead list (REPL error
    /// recovery: their coroutines are gone).
    pub(crate) fn drop_subscriptions(&mut self) {
        while !self.subs.is_empty() {
            let s = self.subs;
            self.subs = self.field(s, sw::NEXT);
            self.set_field(s, sw::NEXT, self.dead_subs);
            self.dead_subs = s;
        }
    }

    // ---- timer due times (ADR 0015 D5) ----------------------------------------------------

    fn due(&self, s: Value) -> u64 {
        u64::from(self.sub_word(s, sw::DUE + 1)) << 32 | u64::from(self.sub_word(s, sw::DUE))
    }

    fn set_due(&mut self, s: Value, t: u64) {
        self.set_sub_word(s, sw::DUE, t as u32);
        self.set_sub_word(s, sw::DUE + 1, (t >> 32) as u32);
    }

    /// A timer of `s` fired at `at`: its next due time is one period on
    /// (past `at`, if events were lost), or none for a one-shot timer.
    fn advance_due(&mut self, s: Value, at: u64) {
        let period = u64::from(self.sub_word(s, sw::PERIOD));
        let mut due = self.due(s);
        if period == 0 || due == u64::MAX {
            due = u64::MAX;
        } else {
            due = due.saturating_add(period);
            if due <= at {
                // Behind: skip the periods already past.
                due = at + period - (at - due) % period;
            }
        }
        self.set_due(s, due);
    }

    /// The earliest due time of the open HAL timer subscriptions
    /// (`Supply.interval`), which [`Vm::next_deadline`] does not see.
    pub fn next_hal_due(&self) -> Option<u64> {
        let mut best = u64::MAX;
        let mut s = self.subs;
        while !s.is_empty() {
            if self.sub_source(s).kind() == SourceKind::Timer {
                best = best.min(self.due(s));
            }
            s = self.field(s, sw::NEXT);
        }
        (best != u64::MAX).then_some(best)
    }

    // ---- reading -----------------------------------------------------------------------

    /// The next event of subscription `s`: `(timestamp µs, code)` where the
    /// code is [`EV_TIMER`], [`EV_RISING`] or [`EV_FALLING`] (also kept in
    /// the subscription, [`Vm::last_event_code`]); `Ok(None)` once it is
    /// closed. With nothing buffered the current coroutine parks
    /// (`Err(Ctl::Block)`) until an event arrives or `s` is closed; the
    /// call is then retried.
    pub fn next_event(&mut self, s: Value) -> VmResult<Option<(u64, u32)>> {
        if self.subscription_closed(s) {
            return Ok(None);
        }
        let len = self.sub_word(s, sw::LEN) as usize;
        if len == 0 {
            let c = self.current_coro()?;
            self.set_field(s, sw::WAITER, c);
            self.set_field(s, sw::CONSUMER, c);
            return Err(Ctl::Block);
        }
        self.set_field(s, sw::CONSUMER, self.coro);
        let head = self.sub_word(s, sw::HEAD) as usize;
        let at = sw::RING + 3 * head;
        let lo = self.sub_word(s, at) as u64;
        let hi = self.sub_word(s, at + 1) as u64;
        let code = self.sub_word(s, at + 2);
        self.set_sub_word(s, sw::HEAD, ((head + 1) % QUEUE) as u32);
        self.set_sub_word(s, sw::LEN, (len - 1) as u32);
        self.set_sub_word(s, sw::LAST, code);
        Ok(Some((hi << 32 | lo, code)))
    }

    /// The code of the event [`Vm::next_event`] returned last for `s`
    /// ([`EV_TIMER`] before the first).
    pub fn last_event_code(&self, s: Value) -> u32 {
        self.sub_word(s, sw::LAST)
    }

    /// Events of `source` lost so far: dropped by the HAL's full ring, plus
    /// those dropped by subscriptions whose buffer was full (`$pin.dropped`).
    pub fn source_dropped(&self, hal: &dyn Hal, source: SourceId) -> u32 {
        let mut n = hal.events_dropped(source);
        if let Some(e) = self.sub_dropped.iter().find(|e| e.0 == source.raw()) {
            n = n.saturating_add(e.1);
        }
        let mut s = self.subs;
        while !s.is_empty() {
            if self.sub_source(s) == source {
                n = n.saturating_add(self.sub_word(s, sw::DROPPED));
            }
            s = self.field(s, sw::NEXT);
        }
        n
    }

    // ---- the scheduler's drain ------------------------------------------------------------

    /// Scheduler housekeeping before it picks the next coroutine: hands the
    /// HAL's queued events to their subscriptions and fires due timers.
    /// Events nobody subscribed to are dropped, so a port's
    /// `wait_for_event` does not keep waking for them. No allocation.
    pub(crate) fn poll_hal(&mut self, hal: &mut dyn Hal) {
        if self.subs.is_empty() {
            while hal.poll_event().is_some() {}
        } else {
            while !self.drain_blocked() {
                let Some(ev) = hal.poll_event() else {
                    break;
                };
                self.dispatch_event(ev);
            }
        }
        if !self.timers.is_empty() {
            let now = hal.now_us();
            self.fire_timers(now);
        }
    }

    /// True while some subscription's buffer is full and its consumer is
    /// in the run queue: it will make room, so the rest stays in the HAL
    /// ring for now.
    fn drain_blocked(&self) -> bool {
        let mut s = self.subs;
        while !s.is_empty() {
            if self.sub_word(s, sw::LEN) as usize == QUEUE {
                let c = self.field(s, sw::CONSUMER);
                if !c.is_empty() && self.coro_state(c) == state::READY {
                    return true;
                }
            }
            s = self.field(s, sw::NEXT);
        }
        false
    }

    /// Buffers `ev` in every open subscription to its source (and edge)
    /// and wakes their waiting coroutines.
    fn dispatch_event(&mut self, ev: Event) {
        let code = match ev.kind {
            EventKind::TimerFired => EV_TIMER,
            EventKind::PinRising => EV_RISING,
            EventKind::PinFalling => EV_FALLING,
            _ => return,
        };
        let mut s = self.subs;
        while !s.is_empty() {
            let next = self.field(s, sw::NEXT);
            if self.sub_source(s) == ev.source
                && (code == EV_TIMER || self.sub_edges(s) & code != 0)
            {
                if code == EV_TIMER {
                    self.advance_due(s, ev.timestamp_us);
                }
                self.sub_push(s, ev.timestamp_us, code);
            }
            s = next;
        }
    }

    fn sub_push(&mut self, s: Value, t_us: u64, code: u32) {
        let len = self.sub_word(s, sw::LEN) as usize;
        if len == QUEUE {
            let d = self.sub_word(s, sw::DROPPED);
            self.set_sub_word(s, sw::DROPPED, d.saturating_add(1));
            return;
        }
        let head = self.sub_word(s, sw::HEAD) as usize;
        let at = sw::RING + 3 * ((head + len) % QUEUE);
        self.set_sub_word(s, at, t_us as u32);
        self.set_sub_word(s, at + 1, (t_us >> 32) as u32);
        self.set_sub_word(s, at + 2, code);
        self.set_sub_word(s, sw::LEN, (len + 1) as u32);
        let w = self.field(s, sw::WAITER);
        if !w.is_empty() {
            self.set_field(s, sw::WAITER, Value::EMPTY);
            if self.coro_state(w) == state::PARKED {
                self.enqueue(w);
            }
        }
    }

    /// True while a subscription is open (something may still arrive from
    /// the HAL).
    pub fn has_subscriptions(&self) -> bool {
        !self.subs.is_empty()
    }
}
