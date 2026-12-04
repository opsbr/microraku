//! [`FakeHal`]: the host HAL with a virtual clock.

use std::collections::{BTreeMap, VecDeque};
use std::io::Write as _;

use hal::{
    Clock, Console, Edges, Event, EventKind, Events, HalError, Mmio, PinId, PinMode, Pins, Pull,
    SourceId, TimerId, Timers, Uart, UartId, Wake,
};

use crate::mmio::{decode, io_bank0, pads_bank0, MmioMap, Reg};
use crate::script::{Action, Script, ScriptEntry, ScriptError};
use crate::trace::{self, TraceEntry, TraceOp};

/// Where console output goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConsoleMode {
    /// Into a buffer only (read with [`FakeHal::console_output`]). The default.
    #[default]
    Capture,
    /// To the process's stdout only.
    Stdout,
    /// Both.
    Tee,
}

/// Sizes and switches for a [`FakeHal`].
#[derive(Clone, Debug)]
pub struct FakeConfig {
    /// Number of GPIO pins (default 30, as on the Pico 2). At most 48 are
    /// visible through SIO.
    pub pins: u16,
    /// Number of timer ids (default 16). `pins`, `timers` and `uarts` are at
    /// most 4096 (`SourceId::MAX_INDEX + 1`).
    pub timers: u16,
    /// Number of UARTs (default 2).
    pub uarts: u16,
    /// Event queue capacity (default 32, like the board ports).
    pub queue_capacity: usize,
    /// Console output destination (default [`ConsoleMode::Capture`]).
    pub console: ConsoleMode,
    /// Simulate the SIO block at `0xD000_0000` (default on).
    pub sio: bool,
    /// Record the trace log (default on).
    pub trace: bool,
    /// Keep the pin-write log ([`FakeHal::pin_writes`], 16 bytes per
    /// write; default on: the host's `--trace-pins` reads it). Off, writes
    /// are only counted ([`FakeHal::take_pin_activity`]): a page that
    /// toggles a pin millions of times a second (ADR 0017 D6) allocates
    /// nothing per write.
    pub pin_log: bool,
}

impl Default for FakeConfig {
    fn default() -> Self {
        FakeConfig {
            pins: 30,
            timers: 16,
            uarts: 2,
            queue_capacity: 32,
            console: ConsoleMode::Capture,
            sio: true,
            trace: true,
            pin_log: true,
        }
    }
}

/// Output writes to one pin since the last
/// [`FakeHal::take_pin_activity`] (ADR 0017 D6): what a panel needs to show a
/// pin's duty without a log. Kept whether or not the log is on; the counts
/// saturate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PinActivity {
    /// Writes of either level (a write of the level the pin already has
    /// counts too).
    pub writes: u32,
    /// Of those, writes of the high level.
    pub high_writes: u32,
}

/// One entry of the pin-write log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinWrite {
    /// Virtual time of the write.
    pub t_us: u64,
    /// The pin.
    pub pin: PinId,
    /// The level written.
    pub high: bool,
}

#[derive(Clone, Copy, Debug)]
struct SimPin {
    mode: Option<PinMode>,
    /// Level driven from outside (script, pull resistor).
    input: bool,
    /// Output latch.
    output: bool,
    edges: Edges,
}

impl SimPin {
    /// The pad level as SIO `GPIO_IN` would see it.
    fn pad(&self) -> bool {
        match self.mode {
            Some(PinMode::Output) => self.output,
            _ => self.input,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct SimTimer {
    next_us: u64,
    period_us: u64,
}

#[derive(Clone, Debug, Default)]
struct SimUart {
    tx: Vec<u8>,
    rx: VecDeque<u8>,
    listening: bool,
}

/// A host HAL with a virtual clock and deterministic event scripts.
///
/// * **Time** never passes on its own and never sleeps for real: it advances
///   only in [`wait_for_event`](Events::wait_for_event) (to the next scripted
///   stimulus or timer, or to the deadline) and in
///   [`advance_to`](Self::advance_to) / [`advance_by`](Self::advance_by).
/// * **Order** is deterministic: happenings are processed in time order; at
///   equal times, script entries (in script order) come before timers (in id
///   order).
/// * **Event queue** has the same semantics as [`hal::EventRing`]: when full,
///   the new event is dropped and counted per source. Reconfiguring a source
///   purges its stale events, as the [`hal::Events`] contract requires.
/// * **Console** input from the script lands in the input buffer; while
///   [`console_listen`](Console::console_listen) is on it also queues a
///   `ConsoleRx` event, which wakes `wait_for_event`.
/// * **Pins** are simulated; every output write is logged with its time
///   ([`pin_writes`](Self::pin_writes))
///   unless [`FakeConfig::pin_log`] is off, and counted per pin
///   ([`take_pin_activity`](Self::take_pin_activity)).
/// * **MMIO** is a [`MmioMap`] plus the simulated SIO block ([`sio`]).
/// * **Trace**: every call and stimulus is recorded ([`trace_text`](Self::trace_text),
///   [`trace_jsonl`](Self::trace_jsonl)).
///
/// ```
/// use hal::{Events, EventKind, Hal, PinMode, Pins, Pull, SourceId, Timers, Wake};
/// use hal_fake::FakeHal;
///
/// let mut fake = FakeHal::from_script("at 1.2s pin 15 falling").unwrap();
/// {
///     let hal: &mut dyn Hal = &mut fake;
///     hal.pin_configure(25, PinMode::Output, Pull::None).unwrap();
///     hal.pin_configure(15, PinMode::Input, Pull::Up).unwrap();
///     hal.pin_listen(15, hal::Edges::FALLING).unwrap();
///     hal.timer_start(0, 500_000, 500_000).unwrap(); // blink every 500 ms
///
///     // A tiny react loop.
///     loop {
///         match hal.wait_for_event(Some(2_000_000)) {
///             Wake::Event => match hal.poll_event().unwrap() {
///                 e if e.source == SourceId::timer(0) => { hal.pin_toggle(25).unwrap(); }
///                 e => assert_eq!((e.source, e.kind, e.timestamp_us),
///                                 (SourceId::pin(15), EventKind::PinFalling, 1_200_000)),
///             },
///             _ => break,
///         }
///     }
/// }
/// let times: Vec<u64> = fake.pin_history(25).iter().map(|w| w.0).collect();
/// assert_eq!(times, [500_000, 1_000_000, 1_500_000, 2_000_000]);
/// ```
pub struct FakeHal {
    config: FakeConfig,
    now_us: u64,
    pins: Vec<SimPin>,
    pin_writes: Vec<PinWrite>,
    /// Per-pin output writes since the last `take_pin_activity`.
    activity: Vec<PinActivity>,
    timers: Vec<Option<SimTimer>>,
    uarts: Vec<SimUart>,
    /// `PADS_BANK0` `GPIOn` of the bank-0 pins.
    pads: Vec<u32>,
    /// `IO_BANK0` `GPIOn_CTRL` of the bank-0 pins.
    ctrl: Vec<u32>,
    mmio: MmioMap,
    /// MMIO answers `Unsupported` while off (compile-time code).
    mmio_enabled: bool,
    console_out: Vec<u8>,
    console_in: VecDeque<u8>,
    console_listening: bool,
    queue: VecDeque<Event>,
    dropped: BTreeMap<SourceId, u32>,
    pending: VecDeque<ScriptEntry>,
    trace: Vec<TraceEntry>,
}

impl Default for FakeHal {
    fn default() -> Self {
        FakeHal::new()
    }
}

impl FakeHal {
    /// A fake with the default [`FakeConfig`], at virtual time 0.
    pub fn new() -> Self {
        FakeHal::with_config(FakeConfig::default())
    }

    /// A fake with the given configuration.
    ///
    /// # Panics
    ///
    /// If `pins`, `timers` or `uarts` exceeds `SourceId::MAX_INDEX + 1`
    /// (4096): larger indices would alias in [`SourceId`].
    pub fn with_config(config: FakeConfig) -> Self {
        const LIMIT: u16 = SourceId::MAX_INDEX + 1;
        for (what, n) in [
            ("pins", config.pins),
            ("timers", config.timers),
            ("uarts", config.uarts),
        ] {
            assert!(n <= LIMIT, "FakeConfig::{what} = {n} exceeds {LIMIT}");
        }
        let idle = SimPin {
            mode: None,
            input: false,
            output: false,
            edges: Edges::NONE,
        };
        let bank0 = usize::from(config.pins).min(crate::mmio::BANK0_PINS);
        FakeHal {
            pins: vec![idle; config.pins.into()],
            activity: vec![PinActivity::default(); config.pins.into()],
            timers: vec![None; config.timers.into()],
            uarts: vec![SimUart::default(); config.uarts.into()],
            config,
            now_us: 0,
            pin_writes: Vec::new(),
            pads: vec![pads_bank0::RESET; bank0],
            ctrl: vec![io_bank0::FUNCSEL_NULL; bank0],
            mmio: MmioMap::new(),
            mmio_enabled: true,
            console_out: Vec::new(),
            console_in: VecDeque::new(),
            console_listening: false,
            queue: VecDeque::new(),
            dropped: BTreeMap::new(),
            pending: VecDeque::new(),
            trace: Vec::new(),
        }
    }

    /// A default fake with `src` parsed and loaded as its event script.
    pub fn from_script(src: &str) -> Result<Self, ScriptError> {
        let mut fake = FakeHal::new();
        fake.load_script(Script::parse(src)?)?;
        Ok(fake)
    }

    /// The configuration in use.
    pub fn config(&self) -> &FakeConfig {
        &self.config
    }

    // ---- script and stimuli -------------------------------------------------

    /// Adds a script's entries to the pending stimuli (times are absolute;
    /// entries already in the past happen at the next opportunity).
    ///
    /// Fails, loading nothing, if an entry names a pin or UART this fake does
    /// not have or writes the simulated SIO block.
    pub fn load_script(&mut self, script: Script) -> Result<(), ScriptError> {
        let entries = script.into_entries();
        for e in &entries {
            self.validate(&e.action)
                .map_err(|m| ScriptError::new(e.line, m))?;
        }
        let mut all: Vec<ScriptEntry> = self.pending.drain(..).chain(entries).collect();
        all.sort_by_key(|e| e.at_us); // stable: earlier-loaded entries first
        self.pending = all.into();
        Ok(())
    }

    /// Parses and loads a script file.
    pub fn load_script_file(
        &mut self,
        path: impl AsRef<std::path::Path>,
    ) -> Result<(), ScriptError> {
        self.load_script(Script::from_file(path)?)
    }

    /// Schedules one stimulus at absolute virtual time `at_us`.
    pub fn schedule(&mut self, at_us: u64, action: Action) -> Result<(), ScriptError> {
        let mut s = Script::new();
        s.push(at_us, action);
        self.load_script(s)
    }

    /// Applies a stimulus immediately, at the current virtual time.
    pub fn inject(&mut self, action: Action) -> Result<(), ScriptError> {
        self.validate(&action).map_err(|m| ScriptError::new(0, m))?;
        self.apply(action);
        Ok(())
    }

    /// Number of script entries not yet applied.
    pub fn pending_stimuli(&self) -> usize {
        self.pending.len()
    }

    /// Time of the next scripted stimulus or timer firing, if any.
    pub fn next_happening_us(&self) -> Option<u64> {
        let script = self.pending.front().map(|e| e.at_us);
        let timer = self.timers.iter().flatten().map(|t| t.next_us).min();
        match (script, timer) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn validate(&self, action: &Action) -> Result<(), String> {
        match action {
            Action::PinEdge { pin, .. } | Action::PinLevel { pin, .. }
                if self.pin(*pin).is_err() =>
            {
                Err(format!(
                    "pin {pin} does not exist (this fake has {})",
                    self.pins.len()
                ))
            }
            Action::UartRx { uart, .. } if usize::from(*uart) >= self.uarts.len() => Err(format!(
                "uart{uart} does not exist (this fake has {})",
                self.uarts.len()
            )),
            Action::MmioSet { addr, .. } if !addr.is_multiple_of(4) => {
                Err(format!("mmio address {addr:#x} is not aligned"))
            }
            Action::MmioSet { addr, .. } | Action::MmioMap { addr, .. }
                if self.config.sio && decode(*addr, self.pins.len()).is_some() =>
            {
                Err(format!(
                    "mmio {addr:#x} is in the simulated RP2350 blocks; drive pins with `pin` lines instead"
                ))
            }
            Action::Custom { index, .. } if *index > SourceId::MAX_INDEX => {
                Err(format!("custom index {index} too large"))
            }
            _ => Ok(()),
        }
    }

    // ---- virtual time ------------------------------------------------------

    /// Advances virtual time to `t_us`, applying every stimulus and timer
    /// firing up to and including `t_us` in order. Events queue up (or drop);
    /// nothing is polled. Never moves time backwards.
    pub fn advance_to(&mut self, t_us: u64) {
        self.run_due(t_us);
        self.now_us = self.now_us.max(t_us);
    }

    /// [`advance_to`](Self::advance_to) `now + d_us`.
    pub fn advance_by(&mut self, d_us: u64) {
        self.advance_to(self.now_us.saturating_add(d_us));
    }

    /// Applies everything due at or before `limit`, stepping the clock to
    /// each happening's time.
    fn run_due(&mut self, limit: u64) {
        while let Some(t) = self.next_happening_us().filter(|&t| t <= limit) {
            self.now_us = self.now_us.max(t);
            while self.pending.front().is_some_and(|e| e.at_us <= self.now_us) {
                let e = self.pending.pop_front().expect("front exists");
                self.apply(e.action);
            }
            for id in 0..self.timers.len() {
                let Some(mut tm) = self.timers[id].filter(|tm| tm.next_us <= self.now_us) else {
                    continue;
                };
                let id16 = TimerId::try_from(id).expect("timer count fits in u16");
                self.enqueue(Event::new(
                    SourceId::timer(id16),
                    EventKind::TimerFired,
                    tm.next_us,
                ));
                // A one-shot timer, or a periodic one whose next firing would
                // pass the end of time, stops (saturating would refire it
                // at `u64::MAX` forever).
                self.timers[id] = match tm.next_us.checked_add(tm.period_us) {
                    Some(next) if tm.period_us != 0 => {
                        tm.next_us = next;
                        Some(tm)
                    }
                    _ => None,
                };
            }
        }
    }

    fn apply(&mut self, action: Action) {
        match action {
            Action::PinEdge { pin, rising } => {
                let idx = usize::from(pin);
                // Move silently to the opposite level so exactly one edge follows.
                self.pins[idx].input = !rising;
                self.drive_input(pin, rising);
            }
            Action::PinLevel { pin, high } => self.drive_input(pin, high),
            Action::UartRx { uart, bytes } => {
                self.record(TraceOp::UartRx {
                    uart,
                    bytes: bytes.clone(),
                });
                let idx = usize::from(uart);
                if self.uarts[idx].listening {
                    for b in bytes {
                        self.enqueue(Event::new(
                            SourceId::uart(uart),
                            EventKind::UartRx(b),
                            self.now_us,
                        ));
                    }
                } else {
                    self.uarts[idx].rx.extend(bytes);
                }
            }
            Action::ConsoleInput(bytes) => {
                self.record(TraceOp::ConsoleInput {
                    bytes: bytes.clone(),
                });
                if bytes.is_empty() {
                    return;
                }
                self.console_in.extend(bytes);
                if self.console_listening {
                    self.enqueue(Event::new(
                        SourceId::console(),
                        EventKind::ConsoleRx,
                        self.now_us,
                    ));
                }
            }
            Action::MmioSet { addr, value } => {
                self.record(TraceOp::MmioSet { addr, value });
                self.mmio.poke(addr, value);
            }
            Action::MmioMap {
                addr,
                access,
                value,
            } => {
                self.record(TraceOp::MmioSet { addr, value });
                self.mmio.define(addr, access, value);
            }
            Action::Custom { index, data } => {
                self.enqueue(Event::new(
                    SourceId::custom(index),
                    EventKind::Custom(data),
                    self.now_us,
                ));
            }
        }
    }

    /// The outside world drives an input level; queues an edge event if the
    /// level changes and the pin listens for that edge.
    fn drive_input(&mut self, pin: PinId, high: bool) {
        let p = &mut self.pins[usize::from(pin)];
        let changed = p.input != high;
        p.input = high;
        let listening = p.mode == Some(PinMode::Input) && changed;
        let (edge, kind) = if high {
            (Edges::RISING, EventKind::PinRising)
        } else {
            (Edges::FALLING, EventKind::PinFalling)
        };
        let fire = listening && p.edges.contains(edge);
        self.record(TraceOp::PinInput { pin, high });
        if fire {
            self.enqueue(Event::new(SourceId::pin(pin), kind, self.now_us));
        }
    }

    fn enqueue(&mut self, event: Event) {
        if self.queue.len() < self.config.queue_capacity {
            self.queue.push_back(event);
            self.record(TraceOp::EventQueued { event });
        } else {
            let n = self.dropped.entry(event.source).or_insert(0);
            *n = n.saturating_add(1);
            self.record(TraceOp::EventDropped { event });
        }
    }

    /// Removes queued events of `source` unless `keep` says otherwise (the
    /// "Stale events" contract of [`hal::Events`]).
    fn purge(&mut self, source: SourceId, keep: impl Fn(&Event) -> bool) {
        let before = self.queue.len();
        self.queue.retain(|e| e.source != source || keep(e));
        let count = before - self.queue.len();
        if count > 0 {
            self.record(TraceOp::EventsPurged { source, count });
        }
    }

    fn record(&mut self, op: TraceOp) {
        if self.config.trace {
            self.trace.push(TraceEntry {
                t_us: self.now_us,
                op,
            });
        }
    }

    // ---- inspection --------------------------------------------------------

    /// Number of events waiting in the queue.
    pub fn queued_events(&self) -> usize {
        self.queue.len()
    }

    /// Every output-pin write so far, in order (empty while
    /// [`FakeConfig::pin_log`] is off).
    pub fn pin_writes(&self) -> &[PinWrite] {
        &self.pin_writes
    }

    /// The output writes per pin (indexed by pin number) since the last
    /// call, and the counts start again from zero. O(pins): a panel reads
    /// it after every slice instead of a log (ADR 0017 D6).
    pub fn take_pin_activity(&mut self) -> Vec<PinActivity> {
        let fresh = vec![PinActivity::default(); self.activity.len()];
        std::mem::replace(&mut self.activity, fresh)
    }

    /// `(time, level)` of every write to `pin`.
    pub fn pin_history(&self, pin: PinId) -> Vec<(u64, bool)> {
        self.pin_writes
            .iter()
            .filter(|w| w.pin == pin)
            .map(|w| (w.t_us, w.high))
            .collect()
    }

    /// The driven level of an output pin (`None` if not an output).
    pub fn pin_output(&self, pin: PinId) -> Option<bool> {
        let p = self.pins.get(usize::from(pin))?;
        (p.mode == Some(PinMode::Output)).then_some(p.output)
    }

    /// The externally driven input level of `pin` (`None` if out of range).
    pub fn pin_input(&self, pin: PinId) -> Option<bool> {
        self.pins.get(usize::from(pin)).map(|p| p.input)
    }

    /// The configured mode of `pin` (`None` if unconfigured or out of range).
    pub fn pin_mode(&self, pin: PinId) -> Option<PinMode> {
        self.pins.get(usize::from(pin)).and_then(|p| p.mode)
    }

    /// The pull resistor `pin` has, from its pad register (`PADS_BANK0`
    /// `PUE`/`PDE`, set by `pin_configure`, `pin_pull` or a program's MMIO
    /// store): `Up` or `Down` when exactly one is on, else `None`; `None`
    /// also for a pin outside bank 0. A panel shows it (ADR 0017 D6).
    pub fn pin_pull_of(&self, pin: PinId) -> Pull {
        let pad = self.pads.get(usize::from(pin)).copied().unwrap_or(0);
        match (pad & pads_bank0::PUE != 0, pad & pads_bank0::PDE != 0) {
            (true, false) => Pull::Up,
            (false, true) => Pull::Down,
            _ => Pull::None,
        }
    }

    /// The edges `pin` listens for.
    pub fn pin_edges(&self, pin: PinId) -> Edges {
        self.pins
            .get(usize::from(pin))
            .map_or(Edges::NONE, |p| p.edges)
    }

    /// Next firing time of timer `id`, if it is running.
    pub fn timer_deadline(&self, id: TimerId) -> Option<u64> {
        self.timers
            .get(usize::from(id))
            .copied()
            .flatten()
            .map(|t| t.next_us)
    }

    /// Bytes written to UART `uart` so far (empty if it does not exist).
    pub fn uart_tx(&self, uart: UartId) -> &[u8] {
        self.uarts.get(usize::from(uart)).map_or(&[], |u| &u.tx)
    }

    /// Takes (and clears) the bytes written to UART `uart`.
    pub fn take_uart_tx(&mut self, uart: UartId) -> Vec<u8> {
        self.uarts
            .get_mut(usize::from(uart))
            .map(|u| std::mem::take(&mut u.tx))
            .unwrap_or_default()
    }

    /// Captured console output (empty in [`ConsoleMode::Stdout`]).
    pub fn console_output(&self) -> &[u8] {
        &self.console_out
    }

    /// Captured console output as text (lossy UTF-8).
    pub fn console_text(&self) -> String {
        String::from_utf8_lossy(&self.console_out).into_owned()
    }

    /// Takes (and clears) the captured console output.
    pub fn take_console_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.console_out)
    }

    /// Makes `bytes` available to `console_read` immediately (and queues a
    /// `ConsoleRx` event if the console is listened to).
    pub fn push_console_input(&mut self, bytes: &[u8]) {
        self.apply(Action::ConsoleInput(bytes.to_vec()));
    }

    /// Turns MMIO off (every access answers `Unsupported`) or on again.
    /// The host turns it off while it runs compile-time code (`constant`,
    /// `BEGIN`), so no simulated register value is baked into a program
    /// (ADR 0011).
    pub fn set_mmio_enabled(&mut self, on: bool) {
        self.mmio_enabled = on;
    }

    /// The simulated register map.
    pub fn mmio(&self) -> &MmioMap {
        &self.mmio
    }

    /// The simulated register map, for defining registers.
    pub fn mmio_mut(&mut self) -> &mut MmioMap {
        &mut self.mmio
    }

    /// The trace log.
    pub fn trace(&self) -> &[TraceEntry] {
        &self.trace
    }

    /// The trace log as text, one entry per line.
    pub fn trace_text(&self) -> String {
        trace::render_text(&self.trace)
    }

    /// The trace log as JSON lines.
    pub fn trace_jsonl(&self) -> String {
        trace::render_jsonl(&self.trace)
    }

    /// Empties the trace log.
    pub fn clear_trace(&mut self) {
        self.trace.clear();
    }

    /// Turns trace recording on or off.
    pub fn set_tracing(&mut self, on: bool) {
        self.config.trace = on;
    }

    // ---- helpers -------------------------------------------------------------

    fn pin(&self, pin: PinId) -> Result<usize, HalError> {
        let idx = usize::from(pin);
        if idx < self.pins.len() {
            Ok(idx)
        } else {
            Err(HalError::InvalidPin)
        }
    }

    fn output_pin(&self, pin: PinId) -> Result<usize, HalError> {
        let idx = self.pin(pin)?;
        match self.pins[idx].mode {
            Some(PinMode::Output) => Ok(idx),
            _ => Err(HalError::WrongMode),
        }
    }

    fn uart(&self, uart: UartId) -> Result<usize, HalError> {
        let idx = usize::from(uart);
        if idx < self.uarts.len() {
            Ok(idx)
        } else {
            Err(HalError::InvalidUart)
        }
    }

    fn timer(&self, id: TimerId) -> Result<usize, HalError> {
        let idx = usize::from(id);
        if idx < self.timers.len() {
            Ok(idx)
        } else {
            Err(HalError::InvalidTimer)
        }
    }

    fn write_output(&mut self, idx: usize, high: bool) {
        self.pins[idx].output = high;
        let pin = PinId::try_from(idx).expect("pin count fits in u16");
        let a = &mut self.activity[idx];
        a.writes = a.writes.saturating_add(1);
        a.high_writes = a.high_writes.saturating_add(u32::from(high));
        if self.config.pin_log {
            self.pin_writes.push(PinWrite {
                t_us: self.now_us,
                pin,
                high,
            });
        }
        self.record(TraceOp::PinSet { pin, high });
    }

    /// Bit mask of SIO bank `bank` (32 pins per bank; bank 1 has 16).
    fn bank_pins(&self, bank: u16) -> std::ops::Range<usize> {
        let (start, width) = if bank == 0 { (0, 32) } else { (32, 16) };
        start.min(self.pins.len())..(start + width).min(self.pins.len())
    }

    /// A read of a simulated RP2350 register (access already checked).
    fn rp_read(&self, reg: Reg) -> u32 {
        let bits = |bank: u16, f: fn(&SimPin) -> bool| {
            let range = self.bank_pins(bank);
            let base = range.start;
            range.fold(0u32, |acc, i| {
                acc | (u32::from(f(&self.pins[i])) << (i - base))
            })
        };
        match reg {
            Reg::CpuId => 0,
            Reg::In(bank) => bits(bank, SimPin::pad),
            Reg::Out(bank, _) => bits(bank, |p| p.output),
            Reg::Oe(_) => bits(0, |p| p.mode == Some(PinMode::Output)),
            Reg::IoStatus(n) => {
                let Some(p) = self.pins.get(n) else { return 0 };
                // The SIO signals reach the pad only while SIO is selected.
                let sio = self
                    .ctrl
                    .get(n)
                    .is_some_and(|c| c & 0x1F == io_bank0::FUNCSEL_SIO);
                let bit = |on: bool, b: u32| if on { b } else { 0 };
                bit(p.pad(), io_bank0::STATUS_INFROMPAD)
                    | bit(sio && p.output, io_bank0::STATUS_OUTTOPAD)
                    | bit(
                        sio && p.mode == Some(PinMode::Output),
                        io_bank0::STATUS_OETOPAD,
                    )
            }
            Reg::IoCtrl(n, _) => self.ctrl.get(n).copied().unwrap_or(0),
            Reg::Pad(n, _) => self.pads.get(n).copied().unwrap_or(0),
            Reg::IoIntr | Reg::PadsVoltage | Reg::Denied => 0,
            Reg::TimerRaw(high) => {
                if high {
                    (self.now_us >> 32) as u32
                } else {
                    self.now_us as u32
                }
            }
        }
    }

    /// A write of a simulated RP2350 register (access already checked).
    fn rp_write(&mut self, reg: Reg, value: u32) {
        match reg {
            Reg::Out(bank, op) => {
                let range = self.bank_pins(bank);
                let base = range.start;
                for i in range {
                    let bit = value >> (i - base) & 1;
                    let old = self.pins[i].output;
                    let new = op.apply(u32::from(old), bit) & 1 == 1;
                    if new == old {
                        continue;
                    }
                    if self.pins[i].mode == Some(PinMode::Output) {
                        self.write_output(i, new);
                    } else {
                        self.pins[i].output = new;
                    }
                }
            }
            Reg::Oe(op) => {
                for i in self.bank_pins(0) {
                    let old = self.pins[i].mode == Some(PinMode::Output);
                    let new = op.apply(u32::from(old), value >> i & 1) & 1 == 1;
                    if new == old {
                        continue;
                    }
                    if new {
                        // The pad now shows the output latch.
                        let latch = self.pins[i].output;
                        let was = self.pins[i].pad();
                        self.pins[i].mode = Some(PinMode::Output);
                        self.pins[i].edges = Edges::NONE;
                        if latch != was {
                            self.write_output(i, latch);
                        }
                    } else {
                        self.pins[i].mode = Some(PinMode::Input);
                    }
                }
            }
            Reg::IoCtrl(n, op) => {
                if let Some(c) = self.ctrl.get_mut(n) {
                    *c = op.apply(*c, value);
                }
            }
            Reg::Pad(n, op) => {
                if let Some(p) = self.pads.get_mut(n) {
                    *p = op.apply(*p, value);
                    self.apply_pulls(n);
                }
            }
            _ => {}
        }
    }

    /// An input pin follows its pad's pull: `PUE` alone pulls it high,
    /// `PDE` alone low (a listened pin sees the edge); both or neither keep
    /// its level.
    fn apply_pulls(&mut self, n: usize) {
        let Some(&pad) = self.pads.get(n) else {
            return;
        };
        if self
            .pins
            .get(n)
            .is_none_or(|p| p.mode == Some(PinMode::Output))
        {
            return;
        }
        let level = match (pad & pads_bank0::PUE != 0, pad & pads_bank0::PDE != 0) {
            (true, false) => true,
            (false, true) => false,
            _ => return,
        };
        let pin = PinId::try_from(n).expect("pin count fits in u16");
        self.drive_input(pin, level);
    }
}

impl Clock for FakeHal {
    fn now_us(&self) -> u64 {
        self.now_us
    }
}

impl Pins for FakeHal {
    fn pin_configure(&mut self, pin: PinId, mode: PinMode, pull: Pull) -> Result<(), HalError> {
        let idx = self.pin(pin)?;
        let p = &mut self.pins[idx];
        p.mode = Some(mode);
        p.edges = Edges::NONE;
        match mode {
            PinMode::Output => p.output = false,
            PinMode::Input => match pull {
                Pull::Up => p.input = true,
                Pull::Down => p.input = false,
                Pull::None => {}
            },
        }
        // As the board's HAL: the pin is SIO's, with its input enabled and
        // the pulls asked for.
        if let Some(c) = self.ctrl.get_mut(idx) {
            *c = (*c & !0x1F) | io_bank0::FUNCSEL_SIO;
        }
        if let Some(pad) = self.pads.get_mut(idx) {
            let pulls = match pull {
                Pull::Up => pads_bank0::PUE,
                Pull::Down => pads_bank0::PDE,
                Pull::None => 0,
            };
            let keep = !(pads_bank0::PUE | pads_bank0::PDE | pads_bank0::OD | pads_bank0::ISO);
            *pad = (*pad & keep) | pads_bank0::IE | pulls;
        }
        self.record(TraceOp::PinConfigure { pin, mode, pull });
        self.purge(SourceId::pin(pin), |_| false);
        Ok(())
    }

    fn pin_set(&mut self, pin: PinId, high: bool) -> Result<(), HalError> {
        let idx = self.output_pin(pin)?;
        self.write_output(idx, high);
        Ok(())
    }

    fn pin_read(&mut self, pin: PinId) -> Result<bool, HalError> {
        let idx = self.pin(pin)?;
        let p = &self.pins[idx];
        match p.mode {
            Some(_) => Ok(p.pad()),
            None => Err(HalError::WrongMode),
        }
    }

    fn pin_toggle(&mut self, pin: PinId) -> Result<bool, HalError> {
        let idx = self.output_pin(pin)?;
        let high = !self.pins[idx].output;
        self.write_output(idx, high);
        Ok(high)
    }

    /// The pull sets the simulated input level (up: high, down: low, none:
    /// unchanged), as on a floating pin; a change is an edge like a
    /// scripted one.
    fn pin_pull(&mut self, pin: PinId, pull: Pull) -> Result<(), HalError> {
        let idx = self.pin(pin)?;
        if self.pins[idx].mode != Some(PinMode::Input) {
            return Err(HalError::WrongMode);
        }
        self.record(TraceOp::PinPull { pin, pull });
        // As on the board: the pad register shows the pulls.
        if let Some(pad) = self.pads.get_mut(idx) {
            let pulls = match pull {
                Pull::Up => pads_bank0::PUE,
                Pull::Down => pads_bank0::PDE,
                Pull::None => 0,
            };
            *pad = (*pad & !(pads_bank0::PUE | pads_bank0::PDE)) | pulls;
        }
        match pull {
            Pull::Up => self.drive_input(pin, true),
            Pull::Down => self.drive_input(pin, false),
            Pull::None => {}
        }
        Ok(())
    }

    fn pin_listen(&mut self, pin: PinId, edges: Edges) -> Result<(), HalError> {
        let idx = self.pin(pin)?;
        if self.pins[idx].mode != Some(PinMode::Input) {
            return Err(HalError::WrongMode);
        }
        self.pins[idx].edges = edges;
        self.record(TraceOp::PinListen { pin, edges });
        self.purge(SourceId::pin(pin), |e| match e.kind {
            EventKind::PinRising => edges.contains(Edges::RISING),
            EventKind::PinFalling => edges.contains(Edges::FALLING),
            _ => false,
        });
        Ok(())
    }
}

impl Timers for FakeHal {
    fn timer_slots(&self) -> u16 {
        self.config.timers
    }

    fn timer_start(&mut self, id: TimerId, delay_us: u64, period_us: u64) -> Result<(), HalError> {
        let idx = self.timer(id)?;
        let next_us = self
            .now_us
            .checked_add(delay_us)
            .ok_or(HalError::InvalidConfig)?;
        self.timers[idx] = Some(SimTimer { next_us, period_us });
        self.record(TraceOp::TimerStart {
            id,
            delay_us,
            period_us,
        });
        self.purge(SourceId::timer(id), |_| false);
        Ok(())
    }

    fn timer_cancel(&mut self, id: TimerId) -> Result<bool, HalError> {
        let idx = self.timer(id)?;
        let was_running = self.timers[idx].take().is_some();
        self.record(TraceOp::TimerCancel { id, was_running });
        self.purge(SourceId::timer(id), |_| false);
        Ok(was_running)
    }
}

impl Uart for FakeHal {
    fn uart_configure(&mut self, uart: UartId, baud: u32) -> Result<(), HalError> {
        self.uart(uart)?;
        if baud == 0 {
            return Err(HalError::InvalidConfig);
        }
        self.record(TraceOp::UartConfigure { uart, baud });
        Ok(())
    }

    fn uart_write(&mut self, uart: UartId, bytes: &[u8]) -> Result<usize, HalError> {
        let idx = self.uart(uart)?;
        self.uarts[idx].tx.extend_from_slice(bytes);
        self.record(TraceOp::UartWrite {
            uart,
            bytes: bytes.to_vec(),
        });
        Ok(bytes.len())
    }

    fn uart_read(&mut self, uart: UartId, buf: &mut [u8]) -> Result<usize, HalError> {
        let idx = self.uart(uart)?;
        let rx = &mut self.uarts[idx].rx;
        let n = buf.len().min(rx.len());
        for (dst, src) in buf.iter_mut().zip(rx.drain(..n)) {
            *dst = src;
        }
        Ok(n)
    }

    fn uart_listen(&mut self, uart: UartId, enable: bool) -> Result<(), HalError> {
        let idx = self.uart(uart)?;
        self.uarts[idx].listening = enable;
        self.record(TraceOp::UartListen { uart, enable });
        if !enable {
            self.purge(SourceId::uart(uart), |_| false);
        }
        Ok(())
    }
}

impl Mmio for FakeHal {
    fn mmio_read32(&mut self, addr: u32) -> Result<u32, HalError> {
        if !self.mmio_enabled {
            return Err(HalError::Unsupported);
        }
        if !addr.is_multiple_of(4) {
            return Err(HalError::Misaligned);
        }
        let value = match decode(addr, self.pins.len()).filter(|_| self.config.sio) {
            Some(reg) if reg.readable() => self.rp_read(reg),
            Some(_) => return Err(HalError::AccessDenied),
            None => self.mmio.read(addr)?,
        };
        self.record(TraceOp::MmioRead { addr, value });
        Ok(value)
    }

    fn mmio_write32(&mut self, addr: u32, value: u32) -> Result<(), HalError> {
        if !self.mmio_enabled {
            return Err(HalError::Unsupported);
        }
        if !addr.is_multiple_of(4) {
            return Err(HalError::Misaligned);
        }
        match decode(addr, self.pins.len()).filter(|_| self.config.sio) {
            None => {
                // Validate before tracing so failed writes leave no record.
                self.mmio.write(addr, value)?;
                self.record(TraceOp::MmioWrite { addr, value });
            }
            Some(reg) if reg.writable() && !reg.value_denied(value) => {
                // Recorded first so the pin writes it causes follow it.
                self.record(TraceOp::MmioWrite { addr, value });
                self.rp_write(reg, value);
            }
            Some(_) => return Err(HalError::AccessDenied),
        }
        Ok(())
    }
}

impl Console for FakeHal {
    fn console_write(&mut self, bytes: &[u8]) {
        if self.config.console != ConsoleMode::Stdout {
            self.console_out.extend_from_slice(bytes);
        }
        if self.config.console != ConsoleMode::Capture {
            // Best effort: a closed stdout must not crash the VM under test.
            let _ = std::io::stdout().write_all(bytes);
        }
        self.record(TraceOp::ConsoleWrite {
            bytes: bytes.to_vec(),
        });
    }

    fn console_flush(&mut self) {
        if self.config.console != ConsoleMode::Capture {
            let _ = std::io::stdout().flush();
        }
    }

    fn console_read(&mut self, buf: &mut [u8]) -> usize {
        let n = buf.len().min(self.console_in.len());
        for (dst, src) in buf.iter_mut().zip(self.console_in.drain(..n)) {
            *dst = src;
        }
        n
    }

    /// Supported. While listening, each console input (a script `console`
    /// line, [`push_console_input`](FakeHal::push_console_input) or
    /// [`inject`](FakeHal::inject)) queues one `ConsoleRx` event, so
    /// `wait_for_event` wakes at that virtual time. Input that arrived before
    /// listening started stays readable but produces no event.
    fn console_listen(&mut self, enable: bool) -> Result<(), HalError> {
        self.console_listening = enable;
        self.record(TraceOp::ConsoleListen { enable });
        if !enable {
            self.purge(SourceId::console(), |_| false);
        }
        Ok(())
    }
}

impl Events for FakeHal {
    /// Applies everything due at the current time, then pops the oldest event.
    fn poll_event(&mut self) -> Option<Event> {
        self.run_due(self.now_us);
        let event = self.queue.pop_front()?;
        self.record(TraceOp::EventPolled { event });
        Some(event)
    }

    /// Advances the virtual clock to the next happening (never past
    /// `deadline_us`) until an event is queued. Returns
    /// [`Wake::Exhausted`] when there is no deadline and nothing left to
    /// happen.
    fn wait_for_event(&mut self, deadline_us: Option<u64>) -> Wake {
        let wake = loop {
            self.run_due(self.now_us);
            if !self.queue.is_empty() {
                break Wake::Event;
            }
            if deadline_us.is_some_and(|d| d <= self.now_us) {
                break Wake::Deadline;
            }
            match (self.next_happening_us(), deadline_us) {
                (Some(t), d) if d.is_none_or(|d| t <= d) => self.now_us = t,
                (_, Some(d)) => {
                    self.now_us = d;
                    break Wake::Deadline;
                }
                (_, None) => break Wake::Exhausted,
            }
        };
        self.record(TraceOp::Wait { deadline_us, wake });
        wake
    }

    fn events_dropped(&self, source: SourceId) -> u32 {
        self.dropped.get(&source).copied().unwrap_or(0)
    }
}
