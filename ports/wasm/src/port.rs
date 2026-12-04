//! [`Port`]: the board in a tab (ADR 0017 D1). Everything the exports do
//! goes through it, so the host tests drive the same code: the wasm module
//! has one, `crate::exports` (wasm32 only); a test builds its own.

use board_runtime::{heap, Config, Parts, Runtime, Step};
use hal::{Clock, PinMode};
use hal_fake::{Action, FakeConfig, Script};
use port_common::layout::SIM;

use crate::flash::MemFlash;
use crate::js;
use crate::panel::Panel;
use crate::platform::{self as plat, ClockMode, WebPlatform, WebTransport};

/// The GC heap: the Pico 2's (D7).
pub const GC_HEAP: usize = 320 * 1024;

/// What `mr_step` reports.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(i32)]
pub enum StepState {
    /// The budget ran out with more to do: call again soon.
    More = 0,
    /// Nothing to do until [`Port::wake_in_us`] passes or input arrives.
    Idle = 1,
    /// The board was reset (`:reset`): the runtime has been rebuilt from
    /// its parts with a fresh HAL; the page clears its panel.
    Reset = 2,
}

/// What a test may change before boot (`mr_config`).
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// The HAL's event queue (default 32, as on the boards).
    pub event_queue: usize,
    /// The GC heap in bytes; at most [`GC_HEAP`] (the static region).
    pub gc_heap: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            event_queue: 32,
            gc_heap: GC_HEAP,
        }
    }
}

/// The board in a tab.
pub struct Port {
    /// `None` only while a reset rebuilds it.
    rt: Option<Runtime<WebPlatform>>,
    panel: Panel,
    /// The platform's HAL generation the panel follows.
    generation: u32,
}

impl Port {
    /// Powers up: `gc_region` (at least `settings.gc_heap` bytes) and
    /// `flash` as given, a fresh `hal-fake` HAL with tracing and the
    /// pin-write log off, real time. With `autorun` the installed program
    /// starts (off after a power cycle: the page's safe boot, D5). The
    /// banner goes to the page.
    pub fn boot(
        gc_region: &'static mut [u8],
        flash: MemFlash,
        autorun: bool,
        settings: Settings,
    ) -> Port {
        let n = settings.gc_heap.min(gc_region.len());
        let (gc_region, _) = gc_region.split_at_mut(n);
        let platform = WebPlatform::new(FakeConfig {
            queue_capacity: settings.event_queue,
            trace: false,
            pin_log: false,
            ..FakeConfig::default()
        });
        let hal = platform.fresh_hal();
        let rt = Runtime::new(Parts {
            platform,
            hal,
            transport: WebTransport::default(),
            flash,
            gc_region,
            plan: SIM,
            config: Config {
                autorun,
                ..Config::DEFAULT
            },
        });
        let mut port = Port {
            rt: Some(rt),
            panel: Panel::new(js::now()),
            generation: 0,
        };
        port.flush();
        port
    }

    fn rt(&mut self) -> &mut Runtime<WebPlatform> {
        self.rt.as_mut().expect("the runtime exists between calls")
    }

    /// Hands the board's output to the page (`js_write(1, ..)`).
    fn flush(&mut self) {
        let out = self.rt().parts_mut().transport.take_output();
        js::write(1, &out);
    }

    /// Console bytes from the page (keys, a paste, Ctrl-C = 0x03); returns
    /// how many the board took (at most [`plat::INPUT_CAP`] wait at once:
    /// the rest is dropped).
    pub fn input(&mut self, bytes: &[u8]) -> usize {
        let p = self.rt().parts_mut();
        // The board has work: the next `wake_in_us` must not say "only
        // input wakes it" (the Worker would never step it).
        p.platform.begin_step();
        p.transport.push_input(bytes)
    }

    /// Runs [`Runtime::step`] until the board has nothing to do,
    /// `budget_us` of page time passed or about [`plat::STEP_OUTPUT`]
    /// bytes of output were written (D3), pegging the clock before each
    /// step (D4), feeding the panel and handing the output to the page
    /// after each.
    pub fn step(&mut self, budget_us: u64) -> StepState {
        let start = js::now();
        let written = plat::output_total();
        loop {
            {
                let p = self.rt().parts_mut();
                p.platform.peg(p.hal);
                p.platform.begin_step();
            }
            let t0 = js::now();
            let s = self.rt().step();
            let t1 = js::now();
            self.after_slice(t0, t1);
            self.flush();
            if s == Step::Reset {
                self.reboot();
                return StepState::Reset;
            }
            if self.rt().parts_mut().platform.blocked() {
                return StepState::Idle;
            }
            if js::now().saturating_sub(start) >= budget_us
                || plat::output_total() - written >= plat::STEP_OUTPUT
            {
                return StepState::More;
            }
        }
    }

    /// The panel's share of a slice (D6).
    fn after_slice(&mut self, t0: u64, t1: u64) {
        let mut gen = self.generation;
        let p = self.rt.as_mut().expect("runtime").parts_mut();
        if p.platform.generation != gen {
            // A fresh HAL (a program started): its pins start over.
            gen = p.platform.generation;
            self.panel.reset(t0);
        }
        let activity = p.hal.take_pin_activity();
        let hal = &*p.hal;
        self.panel.slice(t0, t1, &activity, |i| {
            let pin = i as hal::PinId;
            match hal.pin_mode(pin) {
                Some(PinMode::Output) => hal.pin_output(pin).unwrap_or(false),
                _ => false,
            }
        });
        self.generation = gen;
    }

    /// `:reset`: the runtime rebuilt from its parts with a fresh HAL,
    /// autorun on (D5).
    fn reboot(&mut self) {
        let rt = self.rt.take().expect("runtime");
        let mut parts = rt.into_parts();
        parts.hal = parts.platform.fresh_hal();
        // The fresh HAL's clock starts at 0 now, not at the old offset
        // (which would count the whole uptime as skipped, D4).
        parts.platform.restart_clock();
        parts.platform.generation = parts.platform.generation.wrapping_add(1);
        parts.config.autorun = true;
        self.rt = Some(Runtime::new(parts));
        self.panel.reset(js::now());
        self.flush();
    }

    /// Page-time microseconds until the board wakes by itself (0: it has
    /// more to do; −1: only input wakes it).
    pub fn wake_in_us(&mut self) -> f64 {
        self.rt().parts_mut().platform.wake_in_us()
    }

    /// A job or a REPL compile is in progress ([`Runtime::busy`]).
    pub fn busy(&mut self) -> bool {
        self.rt().busy()
    }

    /// `run_source` of the editor's text: 0 started, 1 did not compile or
    /// start (the console says why), 2 refused because the board is busy.
    pub fn run(&mut self, name: &str, src: &str) -> i32 {
        if self.busy() {
            return 2;
        }
        self.rt().parts_mut().platform.begin_step();
        let r = self.rt().run_source(name, src);
        self.flush();
        i32::from(r.is_err())
    }

    /// `install_source` of the editor's text, as [`run`](Self::run).
    pub fn install(&mut self, name: &str, src: &str) -> i32 {
        if self.busy() {
            return 2;
        }
        self.rt().parts_mut().platform.begin_step();
        let r = self.rt().install_source(name, src);
        self.flush();
        i32::from(r.is_err())
    }

    /// The last finished program's exit status and outcome, packed as
    /// `exit << 8 | outcome` (`port_common::proto::outcome`); −1: none
    /// since the last call.
    pub fn outcome(&mut self) -> i32 {
        match self.rt().take_outcome() {
            Some((exit, out)) => i32::from(exit) << 8 | i32::from(out),
            None => -1,
        }
    }

    /// The panel snapshot (`panel::Panel::snapshot`'s records) into
    /// `out`; starts a new frame. Returns the number of records.
    pub fn pins(&mut self, out: &mut [u8]) -> usize {
        let now = js::now();
        let p = self.rt.as_mut().expect("runtime").parts_mut();
        self.panel.snapshot(now, p.hal, out)
    }

    /// A panel button: drives input `pin` to `high` at the current time,
    /// as an event script's `pin` line would (`hal-fake`'s rules for
    /// edges, the queue and `.dropped`). 0 done, 1 no such pin.
    pub fn pin_input(&mut self, pin: u32, high: bool) -> i32 {
        let p = self.rt().parts_mut();
        p.platform.peg(p.hal);
        let Ok(pin) = hal::PinId::try_from(pin) else {
            return 1;
        };
        match p.hal.inject(Action::PinLevel { pin, high }) {
            Ok(()) => 0,
            Err(_) => 1,
        }
    }

    /// The clock: real time or virtual (D4).
    pub fn set_clock(&mut self, mode: ClockMode) {
        let p = self.rt().parts_mut();
        p.platform.set_mode(mode, p.hal);
    }

    /// The flash sectors written since the last call, for the page's
    /// mirror (`MemFlash::take_log`).
    pub fn flash_log(&mut self, out: &mut [u8]) -> usize {
        self.rt().parts_mut().flash.take_log(out)
    }

    /// An event script (`hal-fake`'s format) for the next program's HAL
    /// (test export `mr_load_events`): checked now against the board's
    /// pins and UARTs, applied when the program starts.
    pub fn load_events(&mut self, text: &str) -> Result<(), String> {
        let p = self.rt().parts_mut();
        let script = Script::parse(text).map_err(|e| e.to_string())?;
        p.platform
            .fresh_hal()
            .load_script(script.clone())
            .map_err(|e| e.to_string())?;
        p.platform.set_script(script);
        Ok(())
    }

    /// The HAL clock now (tests).
    pub fn hal_now_us(&mut self) -> u64 {
        self.rt().parts_mut().hal.now_us()
    }

    /// Page time skipped because the Worker was starved (D4).
    pub fn skipped_us(&mut self) -> u64 {
        self.rt().parts_mut().platform.skipped_us()
    }

    /// The runtime (tests).
    pub fn runtime(&mut self) -> &mut Runtime<WebPlatform> {
        self.rt()
    }
}

/// The guarded Rust heap's bytes in use and peak since the last
/// [`take_rust_heap_peak`] (0 on the host, where no guarded heap is
/// installed).
pub fn rust_heap_used() -> usize {
    heap::usage().used
}

/// The guarded Rust heap's peak since the last call (or boot), then a new
/// peak starts (`board_runtime::heap::reset_peak`).
pub fn take_rust_heap_peak() -> usize {
    let p = heap::usage().peak;
    heap::reset_peak();
    p
}
