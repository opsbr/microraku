//! [`Runtime`]: the board's main loop. Boot, the plain console, the tether
//! server, jobs (programs, REPL lines, the installed program) and installs.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use bytecode::image::{VERSION_MAJOR, VERSION_MINOR};
use bytecode::Image;
use hal::{Clock, Timers, Wake};
use port_common::crc32::crc32;
use port_common::flash::Flash;
use port_common::layout::FlashPlan;
use port_common::prelude::PreludeBlob;
use port_common::proto::{
    self, cmd, encode_info_page, outcome, prelude_state, status, stream, Hello, InfoValue, Reader,
    Writer, MAX_PAYLOAD, PROTOCOL_VERSION,
};
use port_common::store::{ProgramStore, StoreError};
use vm_core::{NameTable, Status, Value, Vm};

use crate::console::{Console, Input, JobState, Mode};
use crate::platform::{Platform, Transport as _};
use crate::rthal::RtHal;
use crate::session::{GcRegion, Session};

#[cfg(feature = "standalone-repl")]
#[path = "compile.rs"]
mod compile;
#[path = "repl.rs"]
mod repl;
#[cfg(feature = "standalone-repl")]
pub use compile::compile_abort;

/// The bytecode image format this VM runs, as `HELLO` reports it.
pub const IMAGE_VERSION: u32 = ((VERSION_MAJOR as u32) << 16) | VERSION_MINOR as u32;

/// What compiles on this board, as `HELLO` and `INFO` report it (ADR 0014
/// D3): built without `standalone-repl`, the board is tethered-only.
pub const REPL_KIND: u8 = if cfg!(feature = "standalone-repl") {
    proto::repl_kind::STANDALONE
} else {
    proto::repl_kind::TETHERED_ONLY
};

/// Exit status reported for an interrupted job (128 + SIGINT, as a shell
/// reports a program stopped with Ctrl-C).
pub const EXIT_INTERRUPTED: u8 = 130;

/// How a failed link names what this VM is part of (`LoadError::render_for`,
/// ADR 0014 D7).
const FIRMWARE: &str = "this firmware";

/// The message `microraku` prints for a deadlock.
const DEADLOCK: &str =
    "microraku: deadlock: every task is waiting and no timer or event can wake one\n";

/// Runtime settings.
#[derive(Clone, Copy)]
pub struct Config {
    /// Interpreter steps per slice: the transport is serviced (Ctrl-C,
    /// `POLL`) between slices, so this bounds how long the board is deaf.
    pub slice: u32,
    /// Run the installed program at boot. A port may clear it for a safe
    /// boot (a button held at reset, or a crash on the previous boot).
    pub autorun: bool,
    /// Largest program or REPL line accepted into RAM, in bytes.
    pub max_ram_image: usize,
    /// RAM all REPL lines of one session may use, in bytes (images live
    /// as long as the VM).
    pub repl_budget: usize,
    /// Rust heap (one contiguous block) that must remain free after an
    /// installed program is loaded into a booted VM, or the install is
    /// refused: a floor for what the program needs while it runs, so a
    /// program that only just loads is not committed to autorun.
    pub install_headroom: usize,
    /// The standalone REPL's nesting limit (`parser::ParseOptions::
    /// max_depth`): the board's (32 on the Pico 2, whose stack holds the
    /// parser's worst path at that depth with room to spare; ADR 0012,
    /// per board since ADR 0014; the host's is 48).
    pub max_depth: u32,
    /// Stack the standalone REPL's stack check keeps below its floor for
    /// what runs between two polls (one nesting level of the parser or
    /// the compiler and the leaf calls under it), bytes.
    pub stack_margin: usize,
    /// Stack that must be free when compile-time code (`BEGIN`,
    /// `constant`) starts: the VM's run path plus margin, bytes.
    pub eval_stack: usize,
    /// Longest standalone REPL input (all its lines), in bytes.
    pub max_input: usize,
    /// Rust heap the standalone REPL keeps free for compiling: once a
    /// session's images and tables leave less, it asks for a new session
    /// (with the port's [`GuardedHeap`](crate::GuardedHeap); without it,
    /// [`repl_budget`](Self::repl_budget) of image bytes is the limit).
    pub repl_heap_reserve: usize,
}

impl Config {
    /// The defaults (the Pico 2's values), usable in a `const`: a port
    /// builds its board's settings as `Config { .., ..Config::DEFAULT }`.
    pub const DEFAULT: Config = Config {
        slice: 20_000,
        autorun: true,
        max_ram_image: 32 * 1024,
        repl_budget: 16 * 1024,
        install_headroom: 16 * 1024,
        max_depth: 32,
        stack_margin: 6 * 1024,
        eval_stack: 20 * 1024,
        max_input: 2048,
        repl_heap_reserve: 48 * 1024,
    };
}

impl Default for Config {
    fn default() -> Self {
        Config::DEFAULT
    }
}

/// What a port hands to [`Runtime::new`].
pub struct Parts<P: Platform> {
    /// The platform.
    pub platform: P,
    /// Its HAL.
    pub hal: P::Hal,
    /// Its host link.
    pub transport: P::Transport,
    /// Its flash.
    pub flash: P::Flash,
    /// The GC heap region (zeroed by the runtime for each VM).
    pub gc_region: &'static mut [u8],
    /// The flash plan (slots, headers, prelude).
    pub plan: FlashPlan,
    /// Settings.
    pub config: Config,
}

/// The parts a port may use between two steps ([`Runtime::parts_mut`]).
pub struct PartsMut<'a, P: Platform> {
    /// The platform.
    pub platform: &'a mut P,
    /// Its HAL.
    pub hal: &'a mut P::Hal,
    /// Its host link.
    pub transport: &'a mut P::Transport,
    /// Its flash, for reading and for a port's own bookkeeping (the
    /// playground's mirror log); never written through: the program store
    /// owns its contents.
    pub flash: &'a mut P::Flash,
}

/// What one [`Runtime::step`] did.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "std", derive(Debug))]
pub enum Step {
    /// Ran a slice of a job.
    Ran,
    /// Nothing to run: slept until input.
    Idle,
    /// The host asked for a reboot and [`Platform::reset`] returned (only
    /// in the simulator).
    Reset,
}

/// Is the prelude usable?
enum Prelude {
    Ok {
        images: Vec<&'static [u8]>,
        crc: u32,
        /// The prelude's global-name table, read in place (ADR 0014 D3).
        names: Option<NameTable<'static>>,
    },
    Missing,
    Bad(String),
}

/// A transfer in progress.
enum Transfer {
    None,
    Ram {
        target: u8,
        buf: Vec<u8>,
        size: usize,
        crc: u32,
    },
    Install,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Program,
    /// A tethered REPL line (compiled on the host).
    Repl,
    Installed,
    /// A standalone REPL line (compiled here).
    Line,
    /// The session's `END` phasers, then a new session (Ctrl-D, `:new`,
    /// `exit` in a standalone line); the exit status, if any.
    Ending(Option<u8>),
}

impl Kind {
    fn repl(self) -> bool {
        matches!(self, Kind::Repl | Kind::Line)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Main,
    End,
}

struct Job {
    kind: Kind,
    phase: Phase,
    /// The program's own `exit` code, saved while `END` phasers run.
    prior_exit: Option<i32>,
    /// Exit status if neither `exit` nor an `END` phaser sets one.
    code: u8,
    outcome: u8,
}

/// How a synchronous run ended.
enum Sync {
    Done(Value),
    Died,
    Other(&'static str),
}

/// The board runtime (see the crate docs).
pub struct Runtime<P: Platform> {
    plat: P,
    hal: P::Hal,
    transport: P::Transport,
    flash: P::Flash,
    con: Console,
    region: GcRegion,
    session: Option<Session>,
    store: ProgramStore,
    plan: FlashPlan,
    config: Config,
    prelude: Prelude,
    build_id: u32,
    job: Option<Job>,
    transfer: Transfer,
    reset_requested: bool,
    /// When to greet a new connection (see [`BANNER_DELAY_US`]).
    banner_due: Option<u64>,
    /// The session has run nothing since its prelude: a new program can
    /// use it as is (saves booting the prelude twice at power-up).
    fresh: bool,
    booted_us: u64,
    /// GC heap bytes free once a VM has booted with the prelude (`INFO`
    /// `heap-free-boot`; the `gc-free` requirement tags, ADR 0014 D8).
    heap_free_boot: Option<u32>,
    /// Rust heap in use once the first VM booted with the prelude (`INFO`
    /// `rust-heap-idle`, ADR 0014 D7; the boards' Rust-heap contract).
    /// 0: not known (a port without the guarded heap).
    rust_heap_idle: u32,
    /// The standalone REPL's input so far (lines joined with `\n`).
    input: String,
    /// `input` waits to be parsed (by the main loop: [`Runtime::step`]).
    input_ready: bool,
    repl_stats: repl::ReplStats,
    /// The "a program is running" hint was shown for this job.
    hint_shown: bool,
    /// A prompt waits for the console to finish discarding the rest of a
    /// paste ([`Console::discarding`]).
    prompt_pending: bool,
    /// (exit status, `proto::outcome`) of the last program that ended, for
    /// [`Runtime::take_outcome`].
    #[cfg(feature = "standalone-repl")]
    last_outcome: Option<(u8, u8)>,
}

/// How long after a host opens the port the banner waits. Until the host
/// puts its end in raw mode, its tty echoes what it receives back to the
/// board, and an immediate banner came back as a line of input ("microraku
/// 0.1." → an error message). Host tools that start a frame within this
/// time get no banner at all, nor does a terminal that types first (the
/// banner would interleave with its session).
pub const BANNER_DELAY_US: u64 = 150_000;

fn push_num(s: &mut String, n: u64) {
    vm_core::numfmt::push_u64(s, n);
}

fn verify(bytes: &'static [u8]) -> bool {
    Image::from_bytes(bytes).is_ok()
}

impl<P: Platform> Runtime<P> {
    /// Boots: opens the program store, starts a VM with the prelude from
    /// flash, prints the banner, and starts the installed program (with
    /// [`Config::autorun`]). Never fails: a missing or bad prelude is
    /// reported on the console and in `HELLO`, and the VM stays down.
    pub fn new(parts: Parts<P>) -> Runtime<P> {
        let Parts {
            platform,
            hal,
            transport,
            mut flash,
            gc_region,
            plan,
            config,
        } = parts;
        let store = ProgramStore::open(&mut flash, plan, &mut verify);
        let booted_us = platform.now_us();
        crate::stackfloor::set(crate::stackfloor::floor_of(&platform, config.stack_margin));
        let mut rt = Runtime {
            con: Console::new(transport.connected()),
            plat: platform,
            hal,
            transport,
            flash,
            region: GcRegion::new(gc_region),
            session: None,
            store,
            plan,
            config,
            prelude: Prelude::Missing,
            build_id: 0,
            job: None,
            transfer: Transfer::None,
            reset_requested: false,
            banner_due: None,
            fresh: false,
            booted_us,
            heap_free_boot: None,
            rust_heap_idle: 0,
            input: String::new(),
            input_ready: false,
            repl_stats: repl::ReplStats::default(),
            hint_shown: false,
            prompt_pending: false,
            #[cfg(feature = "standalone-repl")]
            last_outcome: None,
        };
        rt.boot_prelude();
        rt.update_hello();
        let mut failed = None;
        if rt.config.autorun && rt.store.installed().is_some() && rt.vm_ok() {
            failed = rt.run_installed().err();
        }
        rt.banner();
        if let Some(m) = failed {
            rt.con.say("cannot run the installed program: ");
            rt.con.say(&m);
            rt.con.say("\n");
        }
        if rt.job.is_none() {
            rt.prompt();
        }
        rt.con.flush(&mut rt.transport);
        rt
    }

    /// One iteration of the main loop: serve the host, then run one slice
    /// of the current job, or sleep until input when there is none.
    pub fn step(&mut self) -> Step {
        self.service();
        if self.reset_requested {
            self.reset_requested = false;
            return Step::Reset;
        }
        #[cfg(feature = "standalone-repl")]
        if self.input_ready && self.job.is_none() {
            self.repl_step();
            self.con.flush(&mut self.transport);
            return Step::Ran;
        }
        if self.job.is_some() {
            self.run_slice();
            self.con.flush(&mut self.transport);
            self.con.discard_tx_if_disconnected();
            Step::Ran
        } else {
            self.con.flush(&mut self.transport);
            self.con.discard_tx_if_disconnected();
            if self.con.tx_pending() > 0 {
                // Output still queued for a slow host: come back soon.
                let d = self.hal.now_us().saturating_add(1_000);
                let _ = self
                    .plat
                    .wait(&mut self.hal, &mut self.transport, Some(d), true);
            } else if self.con.discarding() {
                // The rest of a paste is being discarded: look again soon,
                // so its end is seen (and the prompt follows) without input.
                let d = self.hal.now_us().saturating_add(20_000);
                let _ = self
                    .plat
                    .wait(&mut self.hal, &mut self.transport, Some(d), true);
            } else if let Some(due) = self.banner_due {
                // A new connection's banner (`plat`'s clock, as `service`).
                let wait = due.saturating_sub(self.plat.now_us());
                let d = self.hal.now_us().saturating_add(wait);
                let _ = self
                    .plat
                    .wait(&mut self.hal, &mut self.transport, Some(d), true);
            } else {
                self.plat.idle(&mut self.hal, &mut self.transport);
            }
            Step::Idle
        }
    }

    /// The main loop of a board: [`step`](Self::step) forever.
    pub fn run(&mut self) -> ! {
        loop {
            if self.step() == Step::Reset {
                self.plat.reset();
            }
        }
    }

    /// Takes the runtime apart (the simulator's "reboot"): the VM is
    /// dropped and the parts are returned for a new [`Runtime::new`].
    pub fn into_parts(mut self) -> Parts<P> {
        self.close_session();
        Parts {
            platform: self.plat,
            hal: self.hal,
            transport: self.transport,
            flash: self.flash,
            gc_region: self.region.into_inner(),
            plan: self.plan,
            config: self.config,
        }
    }

    /// The HAL (tests inspect pin writes).
    pub fn hal_mut(&mut self) -> &mut P::Hal {
        &mut self.hal
    }

    /// The platform.
    pub fn platform_mut(&mut self) -> &mut P {
        &mut self.plat
    }

    /// The platform, its HAL and its transport at once, for a port that
    /// works between two [`step`](Self::step)s (the browser playground,
    /// ADR 0017: it moves the HAL clock, takes the output, queues input),
    /// and the flash (its mirror of the flash).
    pub fn parts_mut(&mut self) -> PartsMut<'_, P> {
        PartsMut {
            platform: &mut self.plat,
            hal: &mut self.hal,
            transport: &mut self.transport,
            flash: &mut self.flash,
        }
    }

    /// True while a job runs or a standalone REPL input waits to be
    /// compiled by the next [`step`](Self::step): the board will not take
    /// a program now (`run_source` refuses), and a Ctrl-C has something
    /// to stop (ADR 0017 D5).
    pub fn busy(&self) -> bool {
        self.job.is_some() || self.input_ready
    }

    /// The exit status and `proto::outcome` code of the last program that
    /// ended since the last call (a run, `EXEC` of a program, the installed
    /// program; a [`run_source`](Self::run_source) that did not compile
    /// counts, with status 1), as `microraku --board` gets them in framed
    /// mode. REPL lines are not programs and leave it alone. With
    /// `standalone-repl` only, as the entry points that compile on the
    /// board (ADR 0017 D1).
    #[cfg(feature = "standalone-repl")]
    pub fn take_outcome(&mut self) -> Option<(u8, u8)> {
        self.last_outcome.take()
    }

    /// The name of the installed program, if any.
    pub fn installed_name(&self) -> Option<&str> {
        self.store.installed().map(|p| p.name.as_str())
    }

    // ---- boot -------------------------------------------------------------

    fn vm_ok(&self) -> bool {
        matches!(self.prelude, Prelude::Ok { .. })
    }

    /// Locates and checks the prelude, computes the build id, and opens
    /// the first VM.
    fn boot_prelude(&mut self) {
        let mut s = match Session::open(&mut self.region, self.plat.pause_clock(), self.plat.info().identity) {
            Ok(s) => s,
            Err(m) => {
                self.prelude = Prelude::Bad(String::from(m));
                return;
            }
        };
        self.build_id = proto::build_id(s.vm_ref().global_names());
        let region = self
            .flash
            .mapped(self.plan.prelude.offset, self.plan.prelude.size);
        let checked = match region.map(PreludeBlob::parse) {
            None => Err(String::from("the flash is not memory-mapped")),
            Some(Err(port_common::prelude::PreludeError::Missing)) => {
                s.close(&mut self.region);
                self.prelude = Prelude::Missing;
                return;
            }
            Some(Err(e)) => Err(String::from(e.as_str())),
            Some(Ok(blob)) => self.check_blob(&blob),
        };
        match checked {
            Ok((images, crc, names)) => {
                let r = self.run_prelude(&mut s, &images, names);
                match r {
                    Ok(()) => {
                        self.prelude = Prelude::Ok { images, crc, names };
                        self.note_boot_heap(&s);
                        self.rust_heap_idle = self.plat.rust_heap().map_or(0, |r| r.used as u32);
                        self.session = Some(s);
                        self.fresh = true;
                    }
                    Err(m) => {
                        s.close(&mut self.region);
                        self.prelude = Prelude::Bad(m);
                    }
                }
            }
            Err(m) => {
                s.close(&mut self.region);
                self.prelude = Prelude::Bad(m);
            }
        }
    }

    /// Records the GC heap a VM that just booted with the prelude leaves
    /// free (`INFO` `heap-free-boot`).
    fn note_boot_heap(&mut self, s: &Session) {
        let st = s.vm_ref().stats();
        self.heap_free_boot = Some(st.capacity.saturating_sub(st.used_bytes) as u32);
    }

    /// What this firmware's programs are compiled against: its build id
    /// and its prelude's CRC (`None` without a usable prelude).
    fn abi(&self) -> Option<bytecode::meta::Abi> {
        match &self.prelude {
            Prelude::Ok { crc, .. } => Some(bytecode::meta::Abi {
                build_id: self.build_id,
                prelude_crc: *crc,
            }),
            _ => None,
        }
    }

    /// The installed program's `?abi` and how it differs from this
    /// firmware's (`None` when it has no `?abi`, i.e. it was installed
    /// before M6, or there is no program).
    /// (Verifies the image: for the banner and `INFO`, which are rare;
    /// nothing is kept, so the runtime's state does not grow.)
    #[inline(never)]
    fn installed_abi(&self) -> Option<(bytecode::meta::Abi, Option<&'static str>)> {
        let image = self.store.image(&self.flash)?;
        let view = Image::from_bytes(image).ok()?;
        let a = bytecode::meta::abi(&view)?;
        let ours = self.abi()?;
        Some((a, a.differs(&ours)))
    }

    #[allow(clippy::type_complexity)]
    fn check_blob(
        &self,
        blob: &PreludeBlob<'static>,
    ) -> Result<(Vec<&'static [u8]>, u32, Option<NameTable<'static>>), String> {
        let major = (blob.image_version >> 16) as u16;
        let minor = blob.image_version as u16;
        if major != VERSION_MAJOR || minor > VERSION_MINOR {
            let mut m = String::from("the prelude is bytecode format ");
            push_version(&mut m, blob.image_version);
            m.push_str(", this VM runs ");
            push_version(&mut m, IMAGE_VERSION);
            return Err(m);
        }
        if blob.build_id != self.build_id {
            return Err(String::from(
                "the prelude was compiled for a different firmware build (its builtins differ)",
            ));
        }
        let mut images = Vec::new();
        for img in blob.images() {
            images.push(img.map_err(|e| String::from(e.as_str()))?);
        }
        let names = match blob.names() {
            None => None,
            Some(b) => Some(
                NameTable::from_bytes(b)
                    .ok_or_else(|| String::from("the prelude's name table is corrupt"))?,
            ),
        };
        Ok((images, blob.crc, names))
    }

    /// Loads (verifies) the prelude images in place and runs their main
    /// code.
    fn run_prelude(
        &mut self,
        s: &mut Session,
        images: &[&'static [u8]],
        names: Option<NameTable<'static>>,
    ) -> Result<(), String> {
        if let Some(t) = names {
            s.vm().add_name_table(t);
        }
        for (n, img) in images.iter().enumerate() {
            let fail = |what: &str| {
                let mut m = String::from("prelude image ");
                push_num(&mut m, n as u64 + 1);
                m.push_str(": ");
                m.push_str(what);
                m
            };
            let idx = s.load_static(img).map_err(|e| fail(&e.render()))?;
            s.vm().start_main(idx).map_err(|e| fail(&e))?;
            match self.run_sync(s, 4_000) {
                Sync::Done(_) => {}
                Sync::Died => {
                    s.vm().reset();
                    return Err(fail("its main code died"));
                }
                Sync::Other(why) => return Err(fail(why)),
            }
        }
        // Globals defined from here on are the REPL's (or a program's).
        s.repl.base_slots = s.vm_ref().global_count();
        // End of boot (ADR 0015 D7): every REPL session, tethered run and
        // installed program starts with the prelude's objects sealed.
        let _ = s.vm().seal_boot();
        Ok(())
    }

    fn prelude_message(&self) -> String {
        match &self.prelude {
            Prelude::Ok { .. } => String::new(),
            Prelude::Missing => String::from(
                "no prelude in flash: flash the firmware together with its prelude (docs/board.md)",
            ),
            Prelude::Bad(m) => {
                let mut s = String::from("the prelude in flash is unusable: ");
                s.push_str(m);
                s.push_str("; flash the firmware and prelude from one build (docs/board.md)");
                s
            }
        }
    }

    fn update_hello(&mut self) {
        let (state, crc) = match &self.prelude {
            Prelude::Ok { crc, .. } => (prelude_state::OK, *crc),
            Prelude::Missing => (prelude_state::MISSING, 0),
            Prelude::Bad(_) => (prelude_state::BAD, 0),
        };
        let info = self.plat.info();
        let h = Hello {
            protocol: PROTOCOL_VERSION,
            image_version: IMAGE_VERSION,
            build_id: self.build_id,
            prelude_state: state,
            prelude_crc: crc,
            heap_bytes: self.region.len() as u32,
            slot_bytes: self.store.slot_size(),
            max_payload: MAX_PAYLOAD as u16,
            board: String::from(info.name),
            firmware: String::from(info.firmware),
            detail: self.prelude_message(),
            chip: String::from(info.identity.chip),
            repl: REPL_KIND,
            max_ram_image: self.config.max_ram_image as u32,
        };
        self.con.hello = h.encode();
    }

    fn banner(&mut self) {
        let info = self.plat.info();
        let tethered = REPL_KIND == proto::repl_kind::TETHERED_ONLY;
        let mut s = String::from("\nmicroraku ");
        s.push_str(info.firmware);
        s.push_str(" on ");
        s.push_str(info.name);
        s.push_str(if tethered { " (tethered-only; bytecode " } else { " (bytecode " });
        push_version(&mut s, IMAGE_VERSION);
        s.push_str(", tether protocol ");
        push_num(&mut s, u64::from(PROTOCOL_VERSION));
        s.push_str(")\n");
        if tethered {
            // ADR 0014 D3: a board without the compiler says so wherever
            // someone would look.
            s.push_str(
                "This board has no compiler: run programs and the REPL from your\ncomputer with `microraku --board PORT` (docs/board.md).\n",
            );
        }
        match self.store.installed() {
            Some(p) => {
                s.push_str("installed: ");
                s.push_str(p.name.as_str());
                s.push_str(" (");
                push_num(&mut s, u64::from(p.len));
                s.push_str(" bytes)");
                if self.job.as_ref().is_some_and(|j| j.kind == Kind::Installed) {
                    s.push_str(", running (Ctrl-C stops it)");
                }
                s.push('\n');
            }
            None => s.push_str("no program installed\n"),
        }
        if let Some((_, Some(what))) = self.installed_abi() {
            // ADR 0014 D7: the program still autoruns (linking refuses what
            // cannot run; safe boot stops a crash loop).
            s.push_str("installed program ");
            s.push_str(self.installed_name().unwrap_or("?"));
            s.push_str(" was compiled for ");
            s.push_str(what);
            s.push_str("; reinstall it if it misbehaves\n");
        }
        if !self.vm_ok() {
            s.push_str("error: ");
            s.push_str(&self.prelude_message());
            s.push('\n');
        }
        s.push_str(if tethered {
            "Commands: :run, :info, :reset, :bootsel, :help.\n"
        } else {
            "Type Raku code; :help for commands. Ctrl-C interrupts, Ctrl-D starts a new session.\n"
        });
        self.con.say(&s);
    }

    // ---- sessions -------------------------------------------------------

    fn quiesce(&mut self) {
        for id in 0..self.hal.timer_slots() {
            let _ = self.hal.timer_cancel(id);
        }
        self.plat.quiesce(&mut self.hal);
    }

    fn close_session(&mut self) {
        if let Some(s) = self.session.take() {
            self.quiesce();
            s.close(&mut self.region);
        }
    }

    /// A fresh VM with the prelude loaded.
    fn new_session(&mut self) -> Result<(), String> {
        if self.fresh && self.session.is_some() {
            return Ok(());
        }
        self.close_session();
        let (images, names) = match &self.prelude {
            Prelude::Ok { images, names, .. } => (images.clone(), *names),
            _ => return Err(self.prelude_message()),
        };
        let mut s =
            Session::open(&mut self.region, self.plat.pause_clock(), self.plat.info().identity).map_err(String::from)?;
        match self.run_prelude(&mut s, &images, names) {
            Ok(()) => {
                self.note_boot_heap(&s);
                self.session = Some(s);
                self.fresh = true;
                Ok(())
            }
            Err(m) => {
                s.close(&mut self.region);
                Err(m)
            }
        }
    }

    /// Runs started code to completion without serving the host (the
    /// prelude, an exception's `message` method), at most `max_slices`
    /// slices.
    fn run_sync(&mut self, s: &mut Session, max_slices: u32) -> Sync {
        for _ in 0..max_slices {
            let st = {
                let mut h = RtHal {
                    plat: &mut self.plat,
                    hal: &mut self.hal,
                    transport: &mut self.transport,
                    con: &mut self.con,
                    no_mmio: false,
                };
                P::run_slice(s.vm(), &mut h, self.config.slice)
            };
            let err = s.vm().take_stderr();
            if !err.is_empty() {
                self.con.write_out(stream::STDERR, &err);
            }
            match st {
                Status::Yielded => {}
                Status::Done(v) => return Sync::Done(v),
                Status::Error(_) => return Sync::Died,
                Status::NeedsEvent => {
                    s.vm().reset();
                    return Sync::Other("it waits for an event");
                }
            }
        }
        s.vm().reset();
        Sync::Other("it runs too long")
    }

    // ---- jobs -----------------------------------------------------------

    fn start_job(&mut self, kind: Kind, idx: usize) -> Result<u16, String> {
        if matches!(kind, Kind::Program | Kind::Installed) {
            self.plat.program_start(&mut self.hal);
        }

        let s = self.session.as_mut().ok_or_else(|| self_msg("no VM"))?;
        s.vm().exit_code = None;
        s.vm().start_main(idx)?;
        let id = match self.con.job.id.wrapping_add(1) {
            0 => 1,
            n => n,
        };
        self.con.job = JobState {
            id,
            running: true,
            ..JobState::default()
        };
        self.con.interrupt = false;
        self.con.start_job_output();
        // Typed input waits until the job ends (the console's type-ahead).
        self.con.hold();
        self.prompt_pending = false;
        self.hint_shown = false;
        self.fresh = false;
        self.con.touch_poll(self.plat.now_us());
        self.job = Some(Job {
            kind,
            phase: Phase::Main,
            prior_exit: None,
            code: 0,
            outcome: outcome::OK,
        });
        Ok(id)
    }

    /// Stops the running job without a message (a new job replaces it).
    fn stop_job(&mut self) {
        if self.job.is_some() {
            if let Some(s) = self.session.as_mut() {
                s.vm().reset();
            }
            self.end_job(outcome::INTERRUPTED, EXIT_INTERRUPTED, true);
        }
    }

    /// Ctrl-C / `INTERRUPT`.
    fn interrupt_job(&mut self) {
        self.con.interrupt = false;
        if self.job.is_some() {
            if let Some(s) = self.session.as_mut() {
                s.vm().reset();
            }
            self.con.end_line();
            self.con.write_out(stream::STDERR, b"Interrupted\n");
            self.end_job(outcome::INTERRUPTED, EXIT_INTERRUPTED, true);
        }
    }

    fn end_job(&mut self, out: u8, exit: u8, quiesce: bool) {
        let job = self.job.take();
        self.con.job.running = false;
        self.con.job.outcome = out;
        self.con.job.exit = exit;
        if quiesce {
            self.quiesce();
        }
        #[cfg(feature = "standalone-repl")]
        if job
            .as_ref()
            .is_some_and(|j| matches!(j.kind, Kind::Program | Kind::Installed))
        {
            self.last_outcome = Some((exit, out));
        }
        if let Some(Job {
            kind: Kind::Ending(code),
            ..
        }) = job
        {
            // The old session is done: a fresh VM, a clean REPL.
            self.fresh = false;
            self.close_session();
            let r = self.new_session();
            self.con.forget_history();
            self.input.clear();
            if self.con.mode() == Mode::Plain {
                self.con.end_line();
                let mut m = String::from("[");
                if let Some(c) = code {
                    m.push_str("exit ");
                    push_num(&mut m, u64::from(c));
                    m.push_str(": ");
                }
                m.push_str("new session]\n");
                self.con.say(&m);
                if let Err(e) = r {
                    self.con.say(&e);
                    self.con.say("\n");
                }
            }
            self.prompt();
            return;
        }
        if self.con.mode() == Mode::Plain {
            if let Some(j) = job {
                if !j.kind.repl() && (exit != 0 || out != outcome::OK) {
                    self.con.end_line();
                    let mut m = String::from("[program ended: exit status ");
                    push_num(&mut m, u64::from(exit));
                    m.push_str("]\n");
                    self.con.say(&m);
                }
            }
        }
        self.prompt();
    }

    /// Ends the session: its `END` phasers run as a job, then a new one
    /// starts (Ctrl-D, `:new`, `exit` in a standalone line). `code` is
    /// `exit`'s status.
    fn end_session(&mut self, code: Option<u8>) {
        self.input.clear();
        let Some(s) = self.session.as_mut() else {
            self.job = Some(Job {
                kind: Kind::Ending(code),
                phase: Phase::End,
                prior_exit: None,
                code: 0,
                outcome: outcome::OK,
            });
            self.end_job(outcome::OK, 0, true);
            return;
        };
        s.vm().reset();
        s.vm().exit_code = None;
        self.con.hold();
        self.job = Some(Job {
            kind: Kind::Ending(code),
            phase: Phase::End,
            prior_exit: None,
            code: 0,
            outcome: outcome::OK,
        });
        self.next_end_phaser();
    }

    fn run_slice(&mut self) {
        let Some(s) = self.session.as_mut() else {
            self.job = None;
            return;
        };
        let st = {
            let mut h = RtHal {
                plat: &mut self.plat,
                hal: &mut self.hal,
                transport: &mut self.transport,
                con: &mut self.con,
                no_mmio: false,
            };
            P::run_slice(s.vm(), &mut h, self.config.slice)
        };
        let err = s.vm().take_stderr();
        if !err.is_empty() {
            self.con.write_out(stream::STDERR, &err);
        }
        if self.con.interrupt {
            self.interrupt_job();
            return;
        }
        match st {
            Status::Yielded => {}
            Status::NeedsEvent => {
                // Idle-time GC work first (ADR 0015 D5): the rest of a lazy
                // sweep, and a collection when the heap is near full and
                // the next timer far enough; it stops as soon as a task
                // can run, and then there is nothing to wait for.
                let runnable = {
                    let mut h = RtHal {
                        plat: &mut self.plat,
                        hal: &mut self.hal,
                        transport: &mut self.transport,
                        con: &mut self.con,
                        no_mmio: false,
                    };
                    s.vm().idle(&mut h)
                };
                if runnable {
                    return;
                }
                let deadline = s.vm().next_deadline();
                let w = self
                    .plat
                    .wait(&mut self.hal, &mut self.transport, deadline, true);
                if w == Wake::Exhausted {
                    if let Some(s) = self.session.as_mut() {
                        s.vm().reset();
                    }
                    self.con.write_out(stream::STDERR, DEADLOCK.as_bytes());
                    self.part_done(1, outcome::DEADLOCK);
                }
            }
            Status::Done(v) => {
                if self
                    .job
                    .as_ref()
                    .is_some_and(|j| j.kind.repl() && j.phase == Phase::Main)
                {
                    self.show_value(v);
                }
                self.part_done(0, outcome::OK);
            }
            Status::Error(e) => {
                let exited = self
                    .session
                    .as_mut()
                    .is_some_and(|s| s.vm().exit_code.is_some());
                if exited {
                    self.part_done(0, outcome::EXIT);
                } else {
                    self.report_exception(e);
                    if let Some(s) = self.session.as_mut() {
                        s.vm().reset();
                    }
                    self.part_done(1, outcome::DIED);
                }
            }
        }
    }

    /// The REPL shows a line's value when the line printed nothing: its
    /// `.gist`, calling a `gist` written in Raku through the VM when the
    /// value needs one (a class's own `gist`, a `Pin`; bounded like an
    /// exception's `message`: one that loops shows nothing).
    fn show_value(&mut self, v: Value) {
        if self.con.job.stdout_bytes > 0 || v == Value::NIL || v.is_empty() {
            return;
        }
        let Some(mut s) = self.session.take() else {
            return;
        };
        let root = s.vm().heap.save();
        s.vm().heap.push(v.0);
        let text = match s.vm().start_gist(v) {
            Ok(Some(t)) => Some(t),
            Ok(None) => match self.run_sync(&mut s, 50) {
                Sync::Done(r) => Some(s.vm_ref().plain_str(r)),
                Sync::Died => {
                    s.vm().reset();
                    None
                }
                Sync::Other(_) => None,
            },
            Err(_) => None,
        };
        s.vm().heap.restore(root);
        self.session = Some(s);
        if let Some(mut text) = text {
            text.push('\n');
            let mut h = RtHal {
                plat: &mut self.plat,
                hal: &mut self.hal,
                transport: &mut self.transport,
                con: &mut self.con,
                no_mmio: false,
            };
            hal::Console::console_write(&mut h, text.as_bytes());
        }
    }

    /// The main code, or an `END` phaser, finished.
    fn part_done(&mut self, code: u8, out: u8) {
        let Some(job) = self.job.as_mut() else { return };
        let Some(s) = self.session.as_mut() else {
            return;
        };
        if job.phase == Phase::Main {
            job.code = code;
            job.outcome = out;
            if job.kind == Kind::Line && out == outcome::EXIT {
                // `exit` in a standalone line ends the session.
                let c = s.vm().exit_code.map_or(0, |c| c.clamp(0, 255) as u8);
                self.job = None;
                self.con.job.running = false;
                self.end_session(Some(c));
                return;
            }
            if job.kind.repl() {
                // The REPL runs END phasers when it ends, like the host's.
                let exit = match s.vm().exit_code {
                    Some(c) => c.clamp(0, 255) as u8,
                    None => code,
                };
                let quiesce = out != outcome::OK;
                self.end_job(out, exit, quiesce);
                return;
            }
            job.prior_exit = s.vm().exit_code.take();
            job.phase = Phase::End;
        }
        self.next_end_phaser();
    }

    /// Starts the next `END` phaser (last registered first) or finishes
    /// the job with `microraku`'s exit status rules: the program's `exit`
    /// wins, then one from an `END` phaser, then 0/1.
    fn next_end_phaser(&mut self) {
        let Some(s) = self.session.as_mut() else {
            return;
        };
        while let Some(b) = s.vm().take_end_phaser() {
            s.vm().reset();
            if s.vm().start_call(b, &[]).is_ok() {
                return;
            }
        }
        let Some(job) = self.job.as_ref() else { return };
        if let Kind::Ending(_) = job.kind {
            self.end_job(outcome::OK, 0, true);
            return;
        }
        let from_end = s.vm().exit_code;
        let exit = match job.prior_exit.or(from_end) {
            Some(c) => c.clamp(0, 255) as u8,
            None => job.code,
        };
        let out = job.outcome;
        s.vm().exit_code = job.prior_exit.or(from_end);
        self.end_job(out, exit, true);
    }

    /// Writes an uncaught exception's message and backtrace to standard
    /// error, like `microraku` on the host.
    fn report_exception(&mut self, e: Value) {
        let Some(mut s) = self.session.take() else {
            return;
        };
        let trace: Vec<(Value, u32)> = s.vm().last_trace().to_vec();
        let mut msg = self.exception_message(&mut s, e);
        if !msg.ends_with('\n') {
            msg.push('\n');
        }
        let vm: &Vm = s.vm_ref();
        let mut last = String::new();
        let mut repeats = 0u64;
        for (callable, pc) in trace {
            let Some((line, name, src)) = vm.trace_info(callable, pc) else {
                continue;
            };
            let file = src.unwrap_or("<unknown>");
            if file.starts_with("prelude/") {
                continue;
            }
            let mut l = String::from("  in ");
            match name {
                Some(n) => {
                    l.push_str("sub ");
                    l.push_str(n);
                }
                None => l.push_str("block <unit>"),
            }
            l.push_str(" at ");
            l.push_str(file);
            l.push_str(" line ");
            push_num(&mut l, u64::from(line));
            l.push('\n');
            if l == last {
                repeats += 1;
                continue;
            }
            if repeats > 0 {
                push_repeats(&mut msg, repeats);
                repeats = 0;
            }
            msg.push_str(&l);
            last = l;
        }
        if repeats > 0 {
            push_repeats(&mut msg, repeats);
        }
        self.session = Some(s);
        self.con.end_line();
        self.con.write_out(stream::STDERR, msg.as_bytes());
    }

    /// The exception's message, calling a user `message` method if its
    /// class defines one (bounded: a method that loops or waits falls
    /// back to the builtin message).
    fn exception_message(&mut self, s: &mut Session, e: Value) -> String {
        let vm = s.vm();
        let cls = vm.class_of(e);
        if let Some(m) = vm.find_method(cls, b"message") {
            if vm.kind_of(m) != vm_core::object::kind::NATIVE {
                let root = vm.heap.save();
                vm.heap.push(e.0);
                let started = vm.start_call(m, &[e]).is_ok();
                let r = if started {
                    match self.run_sync(s, 50) {
                        Sync::Done(v) => Some(s.vm().plain_str(v)),
                        _ => None,
                    }
                } else {
                    None
                };
                s.vm().heap.restore(root);
                if let Some(text) = r {
                    return text;
                }
            }
        }
        s.vm().builtin_message(e)
    }

    fn run_installed(&mut self) -> Result<u16, String> {
        let image = self
            .store
            .image(&self.flash)
            .ok_or_else(|| self_msg("no program installed"))?;
        self.stop_job();
        self.new_session()?;
        let ours = self.abi();
        let s = self.session.as_mut().ok_or_else(|| self_msg("no VM"))?;
        self.fresh = false;
        let idx = s
            .load_static(image)
            .map_err(|e| e.render_for(ours, FIRMWARE))?;
        // The REPL continues in this VM when the program ends: it starts
        // with the program's modules imported (`use Board`).
        s.repl.uses = repl::program_uses(image);
        #[cfg(feature = "standalone-repl")]
        compile::seed_imports(s);
        self.input.clear();
        self.start_job(Kind::Installed, idx)
    }

    // ---- input ----------------------------------------------------------

    /// Handles everything the transport has delivered. Stops early when a
    /// REPL input is complete: [`step`](Self::step) parses it from its own
    /// frame.
    fn service(&mut self) {
        loop {
            self.con.flush(&mut self.transport);
            let now = self.plat.now_us();
            let Some(input) = self.con.poll_input(&mut self.transport, now) else {
                break;
            };
            if matches!(
                input,
                Input::Line(_) | Input::LineTooLong | Input::CtrlC | Input::CtrlD
            ) {
                // Someone types before the banner is due (a script that
                // drives the console, or fast fingers): the banner would
                // land in the middle of their session, so it is skipped.
                // Nothing was sent since the port opened, so this is not
                // the host's tty echoing the banner back.
                self.banner_due = None;
            }
            match input {
                Input::Request { kind, seq, payload } => {
                    // A host tool is talking: it wants no banner, even if it
                    // says BYE before this loop ends (the console is plain
                    // again by the time the banner is due); a half-typed
                    // REPL input is dropped.
                    self.banner_due = None;
                    self.input.clear();
                    self.input_ready = false;
                    self.request(kind, seq, &payload)
                }
                Input::Line(l) => self.plain_line(&l),
                Input::LineTooLong => {
                    self.input.clear();
                    // As for an input over the maximum (`plain_line`): the
                    // rest of a paste is discarded, not run line by line.
                    self.con.start_discard();
                    let mut m = String::from("microraku: line too long: ");
                    push_num(&mut m, crate::console::LINE_MAX as u64);
                    m.push_str(" bytes at most; split it over several lines\n");
                    self.repl_error(&m);
                }
                Input::CtrlC => {
                    self.con.echo_cancel();
                    self.input.clear();
                    self.input_ready = false;
                    if self.job.is_some() {
                        self.interrupt_job();
                    } else {
                        self.prompt();
                    }
                }
                Input::CtrlD => {
                    if self.job.is_none() && self.input.is_empty() {
                        self.con.say("^D\n");
                        self.end_session(None);
                    }
                }
                Input::Connected => {
                    // A new terminal starts with a clean input (the console
                    // dropped the bytes the old one left behind).
                    self.input.clear();
                    self.input_ready = false;
                    self.banner_due = Some(now.saturating_add(BANNER_DELAY_US));
                }
                Input::Disconnected => {
                    self.banner_due = None;
                    self.input.clear();
                    self.input_ready = false;
                    self.abandon_transfer();
                }
            }
            if self.reset_requested || self.input_ready {
                break;
            }
        }
        if self.con.interrupt {
            self.interrupt_job();
        }
        if self.con.ahead_started && !self.hint_shown {
            self.hint_shown = true;
            if self.job.as_ref().is_some_and(|j| j.kind == Kind::Installed) {
                self.con.end_line();
                self.con.say(
                    "[the installed program is running: Ctrl-C stops it; what you type runs after it]\n",
                );
            }
        }
        if self.prompt_pending && !self.con.discarding() && self.job.is_none() && !self.input_ready
        {
            self.prompt();
        }
        if let Some(due) = self.banner_due {
            if self.con.host_tool() || !self.con.connected() {
                self.banner_due = None;
            } else if self.plat.now_us() >= due {
                self.banner_due = None;
                self.banner();
                if self.job.is_none() {
                    self.prompt();
                }
            }
        }
        self.con.flush(&mut self.transport);
    }

    fn info_pairs(&mut self) -> Vec<(&'static str, InfoValue)> {
        let info = self.plat.info();
        let mut v = Vec::new();
        v.push(("board", InfoValue::Text(String::from(info.name))));
        v.push(("firmware", InfoValue::Text(String::from(info.firmware))));
        let mut ver = String::new();
        push_version(&mut ver, IMAGE_VERSION);
        v.push(("bytecode", InfoValue::Text(ver)));
        v.push(("protocol", InfoValue::Num(u32::from(PROTOCOL_VERSION))));
        v.push(("build-id", InfoValue::Num(self.build_id)));
        match &self.prelude {
            Prelude::Ok { images, crc, .. } => {
                v.push(("prelude", InfoValue::Text(String::from("ok"))));
                v.push(("prelude-images", InfoValue::Num(images.len() as u32)));
                v.push(("prelude-crc", InfoValue::Num(*crc)));
            }
            _ => v.push(("prelude", InfoValue::Text(self.prelude_message()))),
        }
        v.push(("heap-bytes", InfoValue::Num(self.region.len() as u32)));
        if let Some(free) = self.heap_free_boot {
            v.push(("heap-free-boot", InfoValue::Num(free)));
        }
        if let Some(s) = self.session.as_ref() {
            let st = s.vm_ref().stats();
            v.push(("heap-used", InfoValue::Num(st.used_bytes as u32)));
            v.push(("heap-peak", InfoValue::Num(st.peak_bytes as u32)));
            v.push(("gc-runs", InfoValue::Num(st.collections)));
            v.push(("gc-max-pause-us", InfoValue::Num(st.max_pause_us)));
            let (n, bytes) = s.ram_images();
            v.push(("ram-images", InfoValue::Num(n as u32)));
            v.push(("ram-image-bytes", InfoValue::Num(bytes as u32)));
        }
        if let Some(r) = self.plat.rust_heap() {
            v.push(("rust-heap-used", InfoValue::Num(r.used as u32)));
            v.push(("rust-heap-peak", InfoValue::Num(r.peak as u32)));
            v.push(("rust-heap-bytes", InfoValue::Num(r.size as u32)));
        }
        if let Some(s) = self.session.as_ref() {
            // The GC's phases (ADR 0015 D9): the longest mark (roots, drain
            // and overflow rescan) and sweep, and the last pause. After the
            // Rust-heap figures: pushed before them, these entries grew this
            // list while `rust-heap-used` was read (+320 B of `rust-heap-idle`).
            let vm = s.vm_ref();
            let g = vm.gc_times();
            v.push(("gc-max-mark-us", InfoValue::Num(vm.ticks_to_us(g.max_mark_ticks.into()))));
            v.push(("gc-max-sweep-us", InfoValue::Num(vm.ticks_to_us(g.max_sweep_ticks.into()))));
            v.push(("gc-last-pause-us", InfoValue::Num(vm.ticks_to_us(g.last_pause_ticks.into()))));
            // The end-of-boot collection and what it sealed (ADR 0015 D7).
            v.push(("gc-seal-us", InfoValue::Num(vm.ticks_to_us(g.seal_ticks.into()))));
            v.push(("heap-sealed", InfoValue::Num(vm.heap.sealed_bytes() as u32)));
        }
        v.push(("slot-bytes", InfoValue::Num(self.store.slot_size())));
        match self.store.installed() {
            Some(p) => {
                v.push(("installed", InfoValue::Text(String::from(p.name.as_str()))));
                v.push(("installed-bytes", InfoValue::Num(p.len)));
                v.push(("installed-crc", InfoValue::Num(p.crc)));
                v.push(("installed-slot", InfoValue::Num(u32::from(p.slot))));
            }
            None => v.push(("installed", InfoValue::Text(String::from("none")))),
        }
        v.push(("install-seq", InfoValue::Num(self.store.seq())));
        let up = self.plat.now_us().saturating_sub(self.booted_us) / 1000;
        v.push((
            "uptime-ms",
            InfoValue::Num(up.min(u64::from(u32::MAX)) as u32),
        ));
        if let Some(idle) = self.plat.idle_us() {
            let ms = idle / 1000;
            v.push((
                "idle-ms",
                InfoValue::Num(ms.min(u64::from(u32::MAX)) as u32),
            ));
        }
        // Output the console's drop policy discarded (ADR 0018 D5), on
        // transports that keep the count.
        if let Some(n) = self.transport.output_dropped() {
            v.push(("console-dropped", InfoValue::Num(n)));
        }
        self.repl_info(&mut v, false);
        v
    }

    /// The `INFO` keys M6 added (ADR 0014 D7), after the M5 keys:
    /// what compiles here and the chip, the board compiler's nesting
    /// limit, the installed program's `?abi`, the Rust heap after boot and
    /// the handler stack's peak (boards with one of their own).
    #[inline(never)]
    pub(super) fn info_pairs_more(&self) -> Vec<(&'static str, InfoValue)> {
        let info = self.plat.info();
        let mut v = Vec::new();
        v.push((
            "repl",
            InfoValue::Text(String::from(proto::repl_kind::name(REPL_KIND))),
        ));
        if !info.identity.chip.is_empty() {
            v.push(("chip", InfoValue::Text(String::from(info.identity.chip))));
        }
        if REPL_KIND == proto::repl_kind::STANDALONE {
            v.push(("max-depth", InfoValue::Num(self.config.max_depth)));
            // M7 (ADR 0016): the slowest compile that ran compile-time
            // code; `repl-compile-us-max` is the others'.
            v.push((
                "repl-const-compile-us-max",
                InfoValue::Num(self.repl_stats.const_compile_us_max),
            ));
        }
        if self.store.installed().is_some() {
            let t = match self.installed_abi() {
                Some((a, None)) => a.text(),
                Some((a, Some(what))) => {
                    let mut t = a.text();
                    t.push_str(" (");
                    t.push_str(what);
                    t.push(')');
                    t
                }
                None => String::from("none"),
            };
            v.push(("installed-abi", InfoValue::Text(t)));
        }
        if self.rust_heap_idle != 0 {
            v.push(("rust-heap-idle", InfoValue::Num(self.rust_heap_idle)));
        }
        if let Some(p) = self.plat.handler_stack_peak() {
            v.push(("handler-stack-peak", InfoValue::Num(p as u32)));
        }
        v
    }

    /// A tether request.
    fn request(&mut self, kind: u8, seq: u8, p: &[u8]) {
        match kind {
            cmd::HELLO => {
                // Any HELLO gets ours, even one from another protocol
                // version (or without our magic): the host explains a
                // mismatch better than the board can.
                let _ = p;
                // A new host session: a transfer the previous host left
                // behind (it died mid-INSTALL) is abandoned.
                self.abandon_transfer();
                let h = core::mem::take(&mut self.con.hello);
                self.con.ok(seq, &h);
                self.con.hello = h;
            }
            cmd::BYE => {
                self.abandon_transfer();
                self.con.ok(seq, &[]);
                self.con.flush(&mut self.transport);
                self.con.leave_framed();
                if self.job.is_none() {
                    self.prompt();
                }
            }
            cmd::POLL => {
                let now = self.plat.now_us();
                self.con.reply_poll(seq, now);
            }
            cmd::INTERRUPT => {
                self.con.ok(seq, &[]);
                self.interrupt_job();
            }
            cmd::INFO => {
                // The keys come in pages ([`cmd::INFO`]), filled in order:
                // the M5 keys, then M6's.
                let mut pairs = self.info_pairs();
                pairs.extend(self.info_pairs_more());
                let body = encode_info_page(&pairs, p.first().copied().unwrap_or(0));
                self.con.ok(seq, &body);
            }
            cmd::RESET => {
                self.con.ok(seq, &[]);
                self.drain_tx();
                self.reset_requested = true;
                self.plat.reset();
            }
            cmd::LOAD_BEGIN => self.load_begin(seq, p),
            cmd::LOAD_DATA => self.load_data(seq, p),
            cmd::LOAD_END => self.load_end(seq),
            cmd::REPL_RESET => {
                self.stop_job();
                match self.new_session() {
                    Ok(()) => self.con.ok(seq, &[]),
                    Err(m) => self.con.error(seq, &m),
                }
            }
            cmd::UNINSTALL => {
                self.stop_job();
                self.transfer = Transfer::None;
                // The VM may be running the installed program in place.
                self.close_session();
                match self.store.uninstall(&mut self.flash) {
                    Ok(()) => self.con.ok(seq, &[]),
                    Err(e) => self.con.error(seq, e.as_str()),
                }
            }
            cmd::RUN_INSTALLED => match self.run_installed() {
                Ok(id) => self.con.ok(seq, &id.to_le_bytes()),
                Err(m) => self.con.error(seq, &m),
            },
            #[cfg(feature = "test-commands")]
            cmd::TEST => self.test_command(seq, p),
            _ => self.con.reply(seq, status::UNKNOWN, &[]),
        }
    }

    /// A test request (`test-commands` firmware only).
    #[cfg(feature = "test-commands")]
    fn test_command(&mut self, seq: u8, p: &[u8]) {
        match p {
            [proto::test::STACK_OVERFLOW] => {
                self.con.ok(seq, &[]);
                self.drain_tx();
                overflow_stack(0);
            }
            [proto::test::HANG] => {
                self.con.ok(seq, &[]);
                self.drain_tx();
                hang();
            }
            _ => self.con.reply(seq, status::BAD_REQUEST, &[]),
        }
    }

    /// Drops a transfer in progress: frees a RAM image buffer, and
    /// abandons an install (safe at any point: flash changes state only
    /// when `LOAD_END` commits the header).
    fn abandon_transfer(&mut self) {
        self.transfer = Transfer::None;
        self.store.abort();
    }

    /// Sends what is queued before a reset, until the host has it
    /// ([`crate::Transport::flushed`]; bounded: 100 ms).
    fn drain_tx(&mut self) {
        let start = self.plat.now_us();
        while self.plat.now_us().saturating_sub(start) < 100_000 {
            self.con.flush(&mut self.transport);
            if self.con.tx_pending() == 0 && self.transport.flushed() {
                break;
            }
            let d = self.hal.now_us().saturating_add(1_000);
            let _ = self
                .plat
                .wait(&mut self.hal, &mut self.transport, Some(d), false);
        }
    }

    fn load_begin(&mut self, seq: u8, p: &[u8]) {
        let mut r = Reader::new(p);
        let (Some(target), Some(size), Some(crc), Some(name)) = (r.u8(), r.u32(), r.u32(), r.str())
        else {
            self.con.reply(seq, status::BAD_REQUEST, &[]);
            return;
        };
        self.transfer = Transfer::None;
        self.stop_job();
        if !self.vm_ok() && target != proto::target::INSTALL {
            let m = self.prelude_message();
            self.con.error(seq, &m);
            return;
        }
        let size_us = size as usize;
        match target {
            proto::target::INSTALL => {
                // Installing erases the other slot, which the VM may be
                // running (the previously installed program).
                self.close_session();
                match self.store.begin::<()>(size, crc, &name) {
                    Ok(()) => {
                        self.transfer = Transfer::Install;
                        self.con.ok(seq, &[]);
                    }
                    Err(e) => {
                        let m = store_message(&e, size);
                        self.con.error(seq, &m);
                    }
                }
            }
            proto::target::PROGRAM | proto::target::REPL => {
                if size_us == 0 || size_us > self.config.max_ram_image {
                    let mut m = String::from("the image is ");
                    push_num(&mut m, u64::from(size));
                    m.push_str(" bytes; the board accepts at most ");
                    push_num(&mut m, self.config.max_ram_image as u64);
                    self.con.error(seq, &m);
                    return;
                }
                if target == proto::target::PROGRAM && !self.fresh {
                    // A program starts in a new VM anyway (`exec`); drop the
                    // finished one now, so that its images and tables do not
                    // count against this image's buffer in the Rust heap.
                    // Otherwise whether a program fits would depend on the
                    // one run before it (found 2026-12-03: an 8.6 KB image
                    // refused after a 7.8 KB one, with 28 KB of the 88 KiB
                    // heap free).
                    self.close_session();
                }
                if target == proto::target::REPL {
                    let used = self.session.as_ref().map_or(0, |s| s.ram_images().1);
                    if used + size_us > self.config.repl_budget {
                        self.con.error(
                            seq,
                            "this REPL session has used all of its image memory; start a new one",
                        );
                        return;
                    }
                }
                let mut buf = Vec::new();
                if buf.try_reserve_exact(size_us).is_err() {
                    let mut m = String::from("not enough RAM for a ");
                    push_num(&mut m, u64::from(size));
                    m.push_str("-byte image; install it instead (`--install` runs it from flash)");
                    self.con.error(seq, &m);
                    return;
                }
                self.transfer = Transfer::Ram {
                    target,
                    buf,
                    size: size_us,
                    crc,
                };
                self.con.ok(seq, &[]);
            }
            _ => self.con.reply(seq, status::BAD_REQUEST, &[]),
        }
    }

    fn load_data(&mut self, seq: u8, p: &[u8]) {
        let mut r = Reader::new(p);
        let Some(offset) = r.u32() else {
            self.con.reply(seq, status::BAD_REQUEST, &[]);
            return;
        };
        let data = r.rest();
        match &mut self.transfer {
            Transfer::None => self.con.error(seq, "no transfer in progress"),
            Transfer::Ram { buf, size, .. } => {
                let off = offset as usize;
                if off == buf.len() && off + data.len() <= *size {
                    buf.extend_from_slice(data);
                    self.con.ok(seq, &[]);
                } else if off + data.len() <= buf.len() {
                    self.con.ok(seq, &[]);
                } else {
                    self.transfer = Transfer::None;
                    self.con.error(seq, "image chunk out of order");
                }
            }
            Transfer::Install => match self.store.write::<_, ()>(&mut self.flash, offset, data) {
                Ok(()) => self.con.ok(seq, &[]),
                Err(e) => {
                    self.transfer = Transfer::None;
                    let m = store_message(&e, 0);
                    self.con.error(seq, &m);
                }
            },
        }
    }

    fn load_end(&mut self, seq: u8) {
        match core::mem::replace(&mut self.transfer, Transfer::None) {
            Transfer::None => self.con.error(seq, "no transfer in progress"),
            Transfer::Install => match self.commit_install() {
                Ok(p) => {
                    let mut w = Writer::new();
                    w.u32(self.store.seq()).u32(p.len).u32(p.crc);
                    let body = w.finish();
                    self.con.ok(seq, &body);
                }
                Err(m) => self.con.error(seq, &m),
            },
            Transfer::Ram {
                target,
                buf,
                size,
                crc,
            } => {
                if buf.len() != size {
                    self.con
                        .error(seq, "the image was not completely transferred");
                    return;
                }
                if crc32(&buf) != crc {
                    self.con
                        .error(seq, "the image was corrupted in transfer (CRC mismatch)");
                    return;
                }
                let image: Box<[u8]> = buf.into_boxed_slice();
                let r = self.exec(target, image);
                match r {
                    Ok(id) => self.con.ok(seq, &id.to_le_bytes()),
                    Err(m) => self.con.error(seq, &m),
                }
            }
        }
    }

    /// Commits the install whose image is in the spare slot (`LOAD_END`
    /// with the install target, [`Runtime::install_source`]).
    fn commit_install(&mut self) -> Result<port_common::store::Program, String> {
        // Load the program into a booted VM before committing: the Rust
        // heap is then as full as when the program starts at power-up, so
        // a program too large for this board is refused here instead of
        // failing at every boot.
        let trial = self.vm_ok() && self.new_session().is_ok();
        self.fresh = false;
        let headroom = self.config.install_headroom;
        let ours = self.abi();
        let session = &mut self.session;
        let r = self.store.commit(&mut self.flash, |b| {
            Image::from_bytes(b).map_err(|e| e.render())?;
            if let (true, Some(s)) = (trial, session.as_mut()) {
                s.load_static(b).map_err(|e| e.render_for(ours, FIRMWARE))?;
                let mut probe: Vec<u8> = Vec::new();
                if probe.try_reserve_exact(headroom).is_err() {
                    let mut m = String::from("the program loads, but leaves less than ");
                    push_num(&mut m, headroom as u64);
                    m.push_str(" bytes of RAM to run it: it is too large for this board");
                    return Err(m);
                }
            }
            Ok(())
        });
        // The trial VM linked the image; the next job gets a new one.
        self.close_session();
        r.map_err(|e| match e {
            StoreError::Rejected(m) => {
                let mut s = String::from("the board refused the image: ");
                s.push_str(&m);
                s
            }
            e => store_message(&e, 0),
        })
    }

    /// Verifies, loads and starts a RAM image.
    fn exec(&mut self, target: u8, image: Box<[u8]>) -> Result<u16, String> {
        if target == proto::target::PROGRAM || self.session.is_none() {
            self.new_session()?;
        }
        let ours = self.abi();
        let s = self.session.as_mut().ok_or_else(|| self_msg("no VM"))?;
        self.fresh = false;
        let idx = s
            .load_owned(image)
            .map_err(|e| e.render_for(ours, FIRMWARE))?;
        let kind = if target == proto::target::REPL {
            Kind::Repl
        } else {
            Kind::Program
        };
        self.start_job(kind, idx)
    }
}

fn self_msg(m: &str) -> String {
    String::from(m)
}

fn push_version(s: &mut String, v: u32) {
    push_num(s, u64::from(v >> 16));
    s.push('.');
    push_num(s, u64::from(v & 0xFFFF));
}

/// Appends `n` as eight lowercase hex digits (`{:08x}`, without
/// `core::fmt`).
fn push_hex32(s: &mut String, n: u32) {
    for i in (0..8).rev() {
        let d = (n >> (i * 4)) & 0xF;
        s.push(char::from_digit(d, 16).unwrap_or('0'));
    }
}

fn push_repeats(msg: &mut String, n: u64) {
    msg.push_str("  ... (repeated ");
    push_num(msg, n);
    msg.push_str(" more times)\n");
}

fn store_message<E>(e: &StoreError<E>, size: u32) -> String {
    let mut m = String::from(e.as_str());
    if let StoreError::TooBig(max) = e {
        m.push_str(" (");
        push_num(&mut m, u64::from(size));
        m.push_str(" bytes; a slot holds ");
        push_num(&mut m, u64::from(*max));
        m.push(')');
    }
    m
}

/// Recurses with 1 KiB frames until the stack overflows: the deliberate
/// overflow of `proto::test::STACK_OVERFLOW` (ADR 0014 D8). The port's
/// stack guard must stop it (a fault, then a reset).
#[cfg(feature = "test-commands")]
#[inline(never)]
#[allow(unconditional_recursion)]
fn overflow_stack(depth: u32) -> u32 {
    let mut frame = [0u8; 1024];
    frame[0] = depth as u8;
    core::hint::black_box(&mut frame);
    overflow_stack(depth + 1).wrapping_add(u32::from(frame[1023]))
}

/// Spins for ever: the deliberate hang of `proto::test::HANG`. The main
/// loop never comes back, so neither a slice nor a wait feeds the
/// watchdog (the port feeds it only there; interrupts still run, and
/// none of them feeds it): the port's watchdog must reset the board one
/// period later (`port_common::safeboot::WATCHDOG_US`).
#[cfg(feature = "test-commands")]
fn hang() -> ! {
    loop {
        core::hint::spin_loop();
    }
}
