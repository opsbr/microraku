//! The [`Vm`]: heap, loaded images, globals, builtin classes and natives.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use bytecode::image::{global, is_image_ref};
use bytecode::{CodeView, Image, ImageView, NameTable, VerifyError};
use gc::{Header, Heap, Ref, RootMark};

use crate::class::{Bt, BT_COUNT, CF_ROLE};
use crate::gctrace::{GcKind, GcTimes, GcTrace};
use crate::native::{ContFn, Ctl, Native, NATIVE_INDEX_BITS};
use crate::object::{kind, LF_ARRAY};
use crate::value::Value;

/// Result of a VM operation that may throw or request a call.
pub type VmResult<T> = Result<T, Ctl>;

/// Number of image segments that hold exactly one image; images loaded
/// after them share the last segment ([`LAST_SEG`]) at increasing virtual
/// bases (ADR 0007, "Segments").
pub const DIRECT_SEGS: usize = 7;
/// The shared segment.
pub const LAST_SEG: usize = 7;

/// VM configuration.
#[derive(Clone, Copy)]
pub struct VmConfig {
    /// Heap size in bytes (the arena; the allocation table comes on top).
    pub heap_bytes: usize,
    /// Collect before every allocation (gc-stress mode).
    pub gc_stress: bool,
    /// Root-stack capacity (at least [`MIN_ROOT_CAPACITY`]). A full root
    /// stack throws ([`Vm::root`]); boards have 256 roots, the host 4,096.
    pub root_capacity: usize,
    /// The builtins' global names as a table read in place
    /// (`builtins::NAMES`; ADR 0014, D3): without it every name of the
    /// builtin classes and natives is copied into the Rust heap (12.8 KB
    /// on a board).
    pub builtin_names: Option<NameTable<'static>>,
}

/// The smallest root stack a VM takes: bootstrapping and reporting a full
/// stack need room.
pub const MIN_ROOT_CAPACITY: usize = 4 * gc::ROOT_RESERVE;

impl Default for VmConfig {
    fn default() -> Self {
        VmConfig {
            heap_bytes: 400 * 1024,
            gc_stress: cfg!(feature = "gc-stress"),
            root_capacity: 1024,
            builtin_names: None,
        }
    }
}

/// One inline-cache entry (RAM side table of an image).
#[derive(Clone, Copy, Default)]
pub(crate) struct Cache {
    pub(crate) class: u32,
    pub(crate) gen: u32,
    pub(crate) target: u32,
}

pub(crate) struct LoadedImage {
    pub(crate) view: ImageView<'static>,
    /// Added to image-relative references to make them absolute.
    pub(crate) rebase: u32,
    /// Virtual base within the segment.
    pub(crate) base: usize,
    /// Globals-table index → VM global slot.
    pub(crate) link: Vec<u32>,
    pub(crate) caches: Vec<Cache>,
}

/// Why an image could not be loaded.
pub enum LoadError {
    /// The verifier rejected it.
    Verify(VerifyError),
    /// It imports a global nobody exported: the name, and what the
    /// image's `?abi` says it was compiled for (ADR 0014 D7), if anything.
    Unresolved(String, Option<bytecode::meta::Abi>),
    /// Its `?mmio` names another chip than the VM's (ADR 0014 D7): the
    /// image's chip and the board's.
    WrongChip(String, &'static str),
    /// Image limits (segment space, flags) exceeded.
    Limit(&'static str),
}

impl LoadError {
    /// A one-line message.
    pub fn render(&self) -> String {
        self.render_for(None, "")
    }

    /// [`render`](Self::render) where the VM's own builtins and prelude
    /// are known (`ours`) and named by `who` ("this firmware", "this
    /// microraku"): a failed link of an image with `?abi` then says what
    /// it was compiled for and what this VM has (ADR 0014 D7): "(compiled
    /// for builtins 5c491a8e and prelude 77aa0e13; this firmware has
    /// 0d1e2f3a and 77aa0e13: recompile it)". An image without `?abi`, or
    /// compiled for exactly `ours`, gets no note.
    pub fn render_for(&self, ours: Option<bytecode::meta::Abi>, who: &str) -> String {
        match self {
            LoadError::Verify(e) => e.render(),
            LoadError::Unresolved(n, img) => {
                let mut s = String::from("image needs '");
                s.push_str(n);
                s.push_str("', which no loaded image or builtin provides");
                if let Some(img) = img.filter(|i| Some(*i) != ours) {
                    let hex = bytecode::meta::push_hex32;
                    s.push_str(" (compiled for builtins ");
                    hex(&mut s, img.build_id);
                    s.push_str(" and prelude ");
                    hex(&mut s, img.prelude_crc);
                    if let Some(vm) = ours {
                        s.push_str("; ");
                        s.push_str(who);
                        s.push_str(" has ");
                        hex(&mut s, vm.build_id);
                        s.push_str(" and ");
                        hex(&mut s, vm.prelude_crc);
                    }
                    s.push_str(": recompile it)");
                }
                s
            }
            LoadError::WrongChip(image, board) => {
                let mut s = String::from("this program uses the registers of the ");
                s.push_str(image);
                s.push_str(" (compiled for it); this board is an ");
                s.push_str(board);
                s
            }
            LoadError::Limit(m) => String::from(*m),
        }
    }
}

/// The board a VM runs on, as programs see it (ADR 0014 D6): its name and
/// chip (`Board::name()`, `Board::chip()`) and its named pins
/// (`Pin.new('LED', :out)`). The chip is the register map a program sees:
/// the host and QEMU simulate the RP2350's, so they answer `rp2350`. The
/// lookups happen at run time, so images stay board-neutral and every
/// board has the same global names (one VM build id per checkout).
#[derive(Clone, Copy)]
pub struct BoardIdentity {
    /// The board's name (`pico2`, `pico`, `qemu`, `sim`); empty: unknown.
    pub name: &'static str,
    /// The chip whose registers programs see (`rp2350`, `rp2040`); empty:
    /// unknown (`?mmio` images then load anywhere).
    pub chip: &'static str,
    /// The pin a name means on this board (`LED`, `GP15`), if any.
    pub pin: fn(&str) -> Option<hal::PinId>,
}

impl BoardIdentity {
    /// No name, no chip, no named pins.
    pub const UNKNOWN: BoardIdentity = BoardIdentity {
        name: "",
        chip: "",
        pin: no_named_pins,
    };
}

fn no_named_pins(_: &str) -> Option<hal::PinId> {
    None
}

/// Heap statistics for `--stats` and the budgets.
#[derive(Clone, Copy, Default)]
pub struct Stats {
    /// Peak bytes in use.
    pub peak_bytes: usize,
    /// Bytes in use now.
    pub used_bytes: usize,
    /// Heap capacity.
    pub capacity: usize,
    /// Allocations.
    pub allocs: u64,
    /// Collections.
    pub collections: u32,
    /// Longest collection pause in µs (0 without a pause clock).
    pub max_pause_us: u32,
    /// The same pause in the pause clock's own ticks
    /// ([`PauseClock::ticks_per_us`] per µs), exact where a tick is finer
    /// than a microsecond (0 without a pause clock).
    pub max_pause_ticks: u64,
}

/// The stack check a port gives the VM ([`Vm::stack_check`]; ADR 0014
/// D3.4): `true` when the Rust stack is about to run out. The VM's own
/// recursions (the structural operations `cmp`, `eqv` and flattening, and
/// formatting: `say`, `.Str`, `.gist`, `.raku`, at most
/// [`ops::MAX_NEST`](crate::ops::MAX_NEST) levels each) poll it at every
/// level and throw "Nesting too deep for the board's stack" instead of
/// recursing further (from the second level on: the first runs on
/// whatever stack its caller left, which the port's margin covers, and
/// most calls never recurse, so they pay no call). A plain function
/// pointer, like the parser's and
/// the compiler's abort hook: target-neutral, it compares the address of
/// a local with whatever floor the port keeps.
pub type StackCheck = fn() -> bool;

/// The message of the [`StackCheck`] error.
pub const OUT_OF_STACK: &str = "Nesting too deep for the board's stack";

/// The clock a port gives the VM for timing collection pauses
/// ([`Vm::pause_clock`]): any monotonic tick counter, with its rate, so
/// [`Stats::max_pause_us`] stays in microseconds while
/// [`Stats::max_pause_ticks`] keeps the clock's full resolution.
#[derive(Clone, Copy)]
pub struct PauseClock {
    /// The current time in ticks.
    pub now: fn() -> u64,
    /// Ticks per microsecond (at least 1).
    pub ticks_per_us: u32,
}

impl PauseClock {
    /// A clock that counts microseconds.
    pub const fn micros(now: fn() -> u64) -> PauseClock {
        PauseClock {
            now,
            ticks_per_us: 1,
        }
    }
}

/// The virtual machine.
pub struct Vm {
    /// The garbage-collected heap.
    pub heap: Heap,
    pub(crate) images: Vec<LoadedImage>,
    pub(crate) globals: Vec<Value>,
    /// Exported global name → slot (tables in flash, the rest in RAM).
    pub(crate) names: crate::names::Names,
    pub(crate) classes: [Value; BT_COUNT],
    /// The native tables ([`Vm::install_natives`]).
    pub(crate) natives: Vec<&'static [Native]>,
    pub(crate) conts: Vec<ContFn>,
    /// Current frame of the running coroutine (EMPTY when idle or when
    /// every coroutine is parked).
    pub(crate) frame: Value,
    /// The running coroutine (`kind::CORO`); EMPTY while the root context
    /// (the code started by [`Vm::start_call`]) runs without a coroutine
    /// object of its own (it gets one the first time it must park).
    pub(crate) coro: Value,
    /// The root context's coroutine object once it has one (rooted while
    /// it is parked).
    pub(crate) root_coro: Value,
    /// Code started by [`Vm::start_call`] has not finished (it may be
    /// parked: then `frame` is EMPTY).
    pub(crate) busy: bool,
    /// Scheduler run queue (ready coroutines, linked through their `LINK`
    /// word): head and tail.
    pub(crate) run_head: Value,
    pub(crate) run_tail: Value,
    /// Scheduler timer list (`kind::TIMER`, sorted by deadline).
    pub(crate) timers: Value,
    /// Open HAL event subscriptions (`kind::EVSUB`, linked through their
    /// `NEXT` word; see [`crate::events`]).
    pub(crate) subs: Value,
    /// Subscriptions dropped by [`Vm::reset`] whose HAL side (timers, pin
    /// listening) is released when `run` is next called.
    pub(crate) dead_subs: Value,
    /// HAL timer ids in use by subscriptions (bit `i`: id `i`).
    pub(crate) timer_ids: u32,
    /// Events dropped by closed subscriptions whose buffer was full, per
    /// source (`SourceId::raw`), for `$pin.dropped`.
    pub(crate) sub_dropped: Vec<(u16, u32)>,
    /// A lazy list has been created: natives check their arguments for
    /// pending lazy lists from now on.
    pub(crate) lazy_seen: bool,
    /// Bumped by `reset_scheduler`: generators stamped with an older
    /// epoch were busy when everything was dropped.
    pub(crate) sched_epoch: u8,
    /// Values held for a pending call request and other transient roots.
    pub(crate) req_roots: Vec<Value>,
    pub(crate) generation: u32,
    /// The preallocated out-of-memory exception.
    pub(crate) oom_exc: Value,
    /// The last uncaught exception (rooted until the next run).
    pub(crate) last_error: Value,
    /// Result of the last completed run.
    pub(crate) last_result: Value,
    /// `(callable, pc)` of the frames an exception passed through.
    pub(crate) trace: Vec<(Value, u32)>,
    pub(crate) stderr: Vec<u8>,
    /// Most bytes of standard error held between two
    /// [`take_stderr`](Self::take_stderr) calls; more is cut, with a note.
    /// Unlimited by default; a board sets a bound (its Rust heap is small,
    /// and one `note` of a large string would otherwise be copied whole).
    pub stderr_max: usize,
    stderr_cut: bool,
    /// Natives' and continuations' well-known values: Order enums etc.
    pub(crate) wk: WellKnown,
    /// Clock for GC pause measurement (none: pauses are not timed).
    pub pause_clock: Option<PauseClock>,
    /// The stack check of the VM's own recursions (none: unchecked; see
    /// [`StackCheck`]).
    pub stack_check: Option<StackCheck>,
    /// The board a program runs on: `Board::name()`, `Board::chip()`,
    /// `Pin.new('LED')`, and the chip `?mmio` images are checked against
    /// ([`BoardIdentity`]; unknown by default).
    pub board: &'static BoardIdentity,
    /// Compile-time code is running (`BEGIN`, `constant`; set by the
    /// evaluators): devices are refused, as the code runs while the
    /// program is compiled, maybe on another machine (ADR 0016 D6).
    pub compile_time: bool,
    /// Longest collection pause so far, in `pause_clock` ticks.
    pub(crate) max_pause_ticks: u64,
    /// Per-phase collection times ([`Vm::gc_times`]).
    pub(crate) gc_times: GcTimes,
    /// The GC interval log (`GC::trace`), if on.
    pub(crate) gc_trace: Option<alloc::boxed::Box<[GcTrace; 1]>>,
    /// Idle-time collection (`GC::idle`) and its record ([`Vm::idle`]).
    pub(crate) gc_idle: crate::gctrace::GcIdle,
    /// Nanoseconds of marking per live byte, the port's measured rate: the
    /// idle collection's pause prediction before any pause was timed
    /// (ADR 0015 D5). In pause-clock terms the board's real time; on a
    /// virtual clock (QEMU) virtual time.
    pub gc_mark_ns_per_byte: u32,
    /// Random-number state (xorshift64*), seeded by the port or `srand`.
    pub rng: u64,
    /// Set by `exit`: the exit code requested by the program.
    pub exit_code: Option<i32>,
    /// `END` phasers registered so far (run last-registered first by the
    /// port at program end, see [`Vm::take_end_phaser`]).
    pub(crate) end_phasers: Vec<Value>,
    /// Set by [`Vm::write_err`]: the run loop yields after the current
    /// native call returns, so the port can forward standard output and standard
    /// error in program order.
    pub(crate) yield_req: bool,
    /// Set when a string failed to numify, so the interpreter can turn the
    /// error of a numeric operator into a Failure (`interp::soften`).
    pub(crate) soft_fail: bool,
    /// The root-stack depth when the current [`Vm::run`] slice started: a
    /// throw drops the roots above it that the code it left behind still
    /// held ([`Vm::root`]).
    pub(crate) root_base: RootMark,
    /// The incremental prototype's slice record (ADR 0015 D8).
    #[cfg(feature = "incremental")]
    pub(crate) inc_times: crate::incgc::IncTimes,
}

/// Runs `$body` with `$w` bound to every Rust-side root word of the VM
/// `$vm`, in the order a collection marks them. A macro, not a method, so
/// that `$body` may borrow `$vm.heap` (or a `Collection` of it) mutably
/// while the roots are read from the other fields, and so that the body is
/// expanded at each root as written (no closure call per root).
macro_rules! for_each_root {
    ($vm:ident, $w:ident => $body:expr) => {{
        {
            let $w = $vm.frame.0;
            $body;
        }
        {
            let $w = $vm.coro.0;
            $body;
        }
        {
            let $w = $vm.root_coro.0;
            $body;
        }
        {
            let $w = $vm.run_head.0;
            $body;
        }
        {
            let $w = $vm.run_tail.0;
            $body;
        }
        {
            let $w = $vm.timers.0;
            $body;
        }
        {
            let $w = $vm.subs.0;
            $body;
        }
        {
            let $w = $vm.dead_subs.0;
            $body;
        }
        {
            let $w = $vm.oom_exc.0;
            $body;
        }
        {
            let $w = $vm.last_error.0;
            $body;
        }
        {
            let $w = $vm.last_result.0;
            $body;
        }
        for v in &$vm.classes {
            let $w = v.0;
            $body;
        }
        for v in &$vm.globals {
            let $w = v.0;
            $body;
        }
        for v in &$vm.req_roots {
            let $w = v.0;
            $body;
        }
        for v in &$vm.end_phasers {
            let $w = v.0;
            $body;
        }
        for (v, _) in &$vm.trace {
            let $w = v.0;
            $body;
        }
        let wk = $vm.wk;
        for v in [
            wk.less,
            wk.same,
            wk.more,
            wk.whatever,
            wk.empty_str,
            wk.iter_native,
            wk.sink_native,
        ] {
            let $w = v.0;
            $body;
        }
        for v in wk.pstatus {
            let $w = v.0;
            $body;
        }
        for img in &$vm.images {
            for e in &img.caches {
                let $w = e.class;
                $body;
                let $w = e.target;
                $body;
            }
        }
    }};
}
// Only incgc.rs names the macro by path; the stop-the-world collector
// above uses it as a textual macro.
#[cfg(feature = "incremental")]
pub(crate) use for_each_root;

/// A GC-stress run found a broken heap invariant: report it and stop.
#[cold]
#[inline(never)]
fn gc_verify_failed(e: gc::VerifyError) -> ! {
    panic!("gc-stress: heap invariant broken after a collection: {e:?}")
}

/// The heap given to [`Vm::try_new`] is too small to create the builtin
/// classes.
pub struct BootError {
    /// The heap capacity that was too small.
    pub heap_bytes: usize,
}

impl BootError {
    /// A one-line message.
    pub fn message(&self) -> String {
        let mut s = String::from("heap too small to bootstrap the VM (");
        crate::numfmt::push_u64(&mut s, self.heap_bytes as u64);
        s.push_str(" bytes)");
        s
    }
}

/// Values the VM creates at start-up.
#[derive(Clone, Copy)]
pub(crate) struct WellKnown {
    pub(crate) less: Value,
    pub(crate) same: Value,
    pub(crate) more: Value,
    pub(crate) whatever: Value,
    pub(crate) empty_str: Value,
    /// `PromiseStatus::Planned`, `Kept`, `Broken`.
    pub(crate) pstatus: [Value; 3],
    /// The natives `&__iter` and `&__sink`: the dispatch loop hands lazy
    /// lists to them through call requests (cold paths in flash on a
    /// board, reached through the allowed `do_request`).
    pub(crate) iter_native: Value,
    pub(crate) sink_native: Value,
}

impl Vm {
    /// Creates a VM with its builtin classes. Natives are registered
    /// afterwards (`builtins::install`).
    ///
    /// # Panics
    ///
    /// If the heap is too small to bootstrap; see [`try_new`](Self::try_new).
    pub fn new(config: VmConfig) -> Vm {
        match Vm::try_new(config) {
            Ok(vm) => vm,
            Err(e) => panic!("microraku: {}", e.message()),
        }
    }

    /// Like [`new`](Self::new), but a heap too small to bootstrap the VM is
    /// an error instead of a panic.
    pub fn try_new(config: VmConfig) -> Result<Vm, BootError> {
        Vm::try_with_heap(Heap::new(config.heap_bytes), config)
    }

    /// Creates a VM over an existing heap (boards place it in a dedicated
    /// RAM region with [`Heap::from_static`]); `config.heap_bytes` is
    /// ignored.
    ///
    /// # Panics
    ///
    /// If the heap is too small to bootstrap; see
    /// [`try_with_heap`](Self::try_with_heap).
    pub fn with_heap(heap: Heap, config: VmConfig) -> Vm {
        match Vm::try_with_heap(heap, config) {
            Ok(vm) => vm,
            Err(e) => panic!("microraku: {}", e.message()),
        }
    }

    /// Like [`with_heap`](Self::with_heap), but a heap too small to bootstrap
    /// the VM is an error (a board port can report a mis-sized region).
    pub fn try_with_heap(mut heap: Heap, config: VmConfig) -> Result<Vm, BootError> {
        heap.set_root_capacity(config.root_capacity.max(MIN_ROOT_CAPACITY));
        heap.set_stress(config.gc_stress);
        // Frames are never sealed, and the only objects `set_reg` writes
        // (ADR 0015 D7).
        heap.set_frame_kind(crate::object::kind::FRAME);
        let root_base = heap.save();
        let mut vm = Vm {
            heap,
            images: Vec::new(),
            globals: Vec::new(),
            names: crate::names::Names::new(),
            classes: [Value::EMPTY; BT_COUNT],
            natives: Vec::new(),
            conts: Vec::new(),
            frame: Value::EMPTY,
            coro: Value::EMPTY,
            root_coro: Value::EMPTY,
            busy: false,
            run_head: Value::EMPTY,
            run_tail: Value::EMPTY,
            timers: Value::EMPTY,
            subs: Value::EMPTY,
            dead_subs: Value::EMPTY,
            timer_ids: 0,
            sub_dropped: Vec::new(),
            lazy_seen: false,
            sched_epoch: 0,
            req_roots: Vec::new(),
            generation: 1,
            oom_exc: Value::EMPTY,
            last_error: Value::EMPTY,
            last_result: Value::EMPTY,
            trace: Vec::new(),
            stderr: Vec::new(),
            stderr_max: usize::MAX,
            stack_check: None,
            board: &BoardIdentity::UNKNOWN,
            compile_time: false,
            stderr_cut: false,
            wk: WellKnown {
                less: Value::EMPTY,
                same: Value::EMPTY,
                more: Value::EMPTY,
                whatever: Value::EMPTY,
                empty_str: Value::EMPTY,
                pstatus: [Value::EMPTY; 3],
                iter_native: Value::EMPTY,
                sink_native: Value::EMPTY,
            },
            pause_clock: None,
            max_pause_ticks: 0,
            gc_times: GcTimes::default(),
            gc_trace: None,
            gc_idle: crate::gctrace::GcIdle::default(),
            gc_mark_ns_per_byte: 25,
            exit_code: None,
            end_phasers: Vec::new(),
            yield_req: false,
            soft_fail: false,
            root_base,
            rng: 0x9E37_79B9_7F4A_7C15,
            #[cfg(feature = "incremental")]
            inc_times: crate::incgc::IncTimes::default(),
        };
        if let Some(t) = config.builtin_names {
            vm.names.add_table(t);
        }
        // Start-up allocations never fail on a sane heap size; stress mode
        // is off while bootstrapping so that nothing half-built is swept.
        let stress = vm.heap.stress();
        vm.heap.set_stress(false);
        if vm.bootstrap().is_err() {
            return Err(BootError {
                heap_bytes: vm.heap.capacity(),
            });
        }
        vm.heap.set_stress(stress);
        crate::corelib::install(&mut vm);
        Ok(vm)
    }

    fn bootstrap(&mut self) -> VmResult<()> {
        let mark0 = self.heap.save();
        for &bt in Bt::ALL {
            let name = self.new_str(bt.name())?;
            let flags = if bt.is_role() { CF_ROLE } else { 0 };
            let c = self.new_class(name, bt as i32, flags)?;
            self.classes[bt as usize] = c;
            for &p in bt.parents() {
                let parents = self.field(c, crate::class::cw::PARENTS);
                let pv = self.classes[p as usize];
                self.list_push(parents, pv)?;
            }
            for &r in bt.roles() {
                let roles = self.field(c, crate::class::cw::ROLES);
                let rv = self.classes[r as usize];
                self.list_push(roles, rv)?;
            }
        }
        for &bt in Bt::ALL {
            let c = self.classes[bt as usize];
            if bt.is_role() {
                // Roles get a trivial MRO so isa checks work on them.
                let l = self.new_list_from(LF_ARRAY, &[c])?;
                self.set_field(c, crate::class::cw::MRO, l);
                let tobj = self.type_object(bt);
                self.define_global(bt.name(), tobj);
                continue;
            }
            // Attribute layout of builtin exceptions.
            let attrs: &[&str] = if bt == Bt::X_AdHoc {
                &["$payload"]
            } else if bt == Bt::X_MMIO {
                &["$message", "$register", "$address", "$access"]
            } else if bt.has_message_attr() {
                &["$message"]
            } else {
                &[]
            };
            for a in attrs {
                let name = self.new_str(a)?;
                self.heap.push(name.0);
                let d = self.new_list_from(
                    0,
                    &[name, Value::TRUE, Value::EMPTY, self.type_object(Bt::Any)],
                )?;
                let attrs = self.field(c, crate::class::cw::ATTRS);
                self.list_push(attrs, d)?;
                self.heap.restore(mark0);
            }
            self.compose(c)?;
            let tname: String = self.str_of(self.field(c, 0)).into();
            let tobj = self.type_object(bt);
            self.define_global(&tname, tobj);
        }
        // Order enum values, Whatever, OOM exception.
        let order = self.classes[Bt::Order as usize];
        let mut enums = [Value::EMPTY; 3];
        for (i, (n, v)) in [("Less", -1), ("Same", 0), ("More", 1)].iter().enumerate() {
            let name = self.new_str(n)?;
            self.heap.push(name.0);
            let e = Value::from_ref(self.alloc_obj(kind::ENUM, 0, 3)?);
            self.heap.restore(mark0);
            self.set_field(e, 0, order);
            self.set_field(e, 1, name);
            self.set_field(e, 2, Value::int(*v));
            enums[i] = e;
            self.define_global(n, e);
        }
        self.wk.less = enums[0];
        self.wk.same = enums[1];
        self.wk.more = enums[2];
        let ps = self.classes[Bt::PromiseStatus as usize];
        for (i, n) in ["Planned", "Kept", "Broken"].iter().enumerate() {
            let name = self.new_str(n)?;
            self.heap.push(name.0);
            let e = Value::from_ref(self.alloc_obj(kind::ENUM, 0, 3)?);
            self.heap.restore(mark0);
            self.set_field(e, 0, ps);
            self.set_field(e, 1, name);
            self.set_field(e, 2, Value::int(i as i32));
            self.wk.pstatus[i] = e;
            self.define_global(n, e);
        }
        let w = self.new_instance(self.classes[Bt::Whatever as usize])?;
        self.wk.whatever = w;
        self.wk.empty_str = self.new_str("")?;
        self.oom_exc = self.new_exception(Bt::X_OutOfMemory, "Out of memory")?;
        // Reserve room for the emergency path (an exception message).
        let _ = self.heap.reserve_emergency(256);
        Ok(())
    }

    // ---- allocation and collection ----------------------------------------

    /// Allocates through the GC: collects in stress mode, collects and
    /// retries on failure, and throws the preallocated out-of-memory
    /// exception if that fails too. Values held across the call must be
    /// rooted (registers, globals, the root stack).
    pub fn alloc(&mut self, header: Header, payload_bytes: usize) -> VmResult<Ref> {
        if self.heap.stress() {
            return self.alloc_stressed(header, payload_bytes);
        }
        match self.heap.alloc(header, payload_bytes) {
            Ok(r) => Ok(r),
            Err(e) => self.alloc_failed(e, header, payload_bytes),
        }
    }

    /// [`alloc`](Self::alloc) in stress mode: collect first.
    #[cold]
    #[inline(never)]
    fn alloc_stressed(&mut self, header: Header, payload_bytes: usize) -> VmResult<Ref> {
        self.stress_gc();
        match self.heap.alloc(header, payload_bytes) {
            Ok(r) => Ok(r),
            Err(e) => self.alloc_failed(e, header, payload_bytes),
        }
    }

    /// The heap refused: collect (a threshold collection when the threshold
    /// asked for it), retry, else throw.
    #[inline(never)]
    fn alloc_failed(
        &mut self,
        e: gc::AllocError,
        header: Header,
        payload_bytes: usize,
    ) -> VmResult<Ref> {
        #[cfg(feature = "incremental")]
        if e == gc::AllocError::Incremental {
            return self
                .inc_retry(|h| h.alloc(header, payload_bytes))
                .map_err(|_| self.oom());
        }
        #[cfg(feature = "incremental")]
        let completed = self.heap.inc_active();
        if let Some(c) = self.gc_failure(e) {
            return Err(c);
        }
        match self.heap.alloc(header, payload_bytes) {
            Ok(r) => Ok(r),
            #[cfg(feature = "incremental")]
            Err(gc::AllocError::NoSpace | gc::AllocError::Limit) if completed => {
                // The marking finished stop-the-world kept its floating
                // garbage: a full collection.
                self.collect_as(GcKind::Alloc);
                self.heap
                    .alloc(header, payload_bytes)
                    .map_err(|_| self.oom())
            }
            #[cfg(feature = "incremental")]
            Err(gc::AllocError::Incremental) => self
                .inc_retry(|h| h.alloc(header, payload_bytes))
                .map_err(|_| self.oom()),
            Err(gc::AllocError::Threshold) => {
                // Never right after a collection; be safe anyway.
                self.collect_as(GcKind::Alloc);
                self.heap
                    .alloc(header, payload_bytes)
                    .map_err(|_| self.oom())
            }
            Err(_) => Err(self.oom()),
        }
    }

    /// The response to a refused allocation or growth `e`: the collection
    /// it calls for (then the caller retries once), or the exception for a
    /// locked heap.
    #[inline(never)]
    pub(crate) fn gc_failure(&mut self, e: gc::AllocError) -> Option<Ctl> {
        match e {
            // Building a message would allocate too: the preallocated
            // out-of-memory exception reports it.
            gc::AllocError::Locked => Some(self.oom()),
            gc::AllocError::Threshold => {
                self.collect_as(GcKind::Threshold);
                None
            }
            gc::AllocError::NoSpace | gc::AllocError::Limit => {
                // Memory ran out while marking incrementally: the marking
                // finishes stop-the-world (ADR 0015 D8's fallback).
                #[cfg(feature = "incremental")]
                if self.heap.inc_active() {
                    self.inc_complete_as_fallback();
                    return None;
                }
                self.collect_as(GcKind::Alloc);
                None
            }
            #[cfg(feature = "incremental")]
            gc::AllocError::Incremental => {
                self.gc_inc_step(GcKind::Assist);
                None
            }
        }
    }

    /// The collection GC-stress mode runs before every allocation (and
    /// growth): a full one, or with the incremental prototype on one small
    /// increment (ADR 0015 D8's stress run).
    #[inline(always)]
    pub(crate) fn stress_gc(&mut self) {
        #[cfg(feature = "incremental")]
        if self.heap.incremental() {
            self.inc_stress_step();
            return;
        }
        self.collect_as(GcKind::Stress);
    }

    /// The out-of-memory exception, as a throw.
    pub fn oom(&mut self) -> Ctl {
        Ctl::Throw(self.oom_exc)
    }

    /// Roots the value word `w` until the enclosing
    /// [`Heap::restore`](gc::Heap::restore), like `heap.push`, but a full
    /// root stack throws instead of panicking (ADR 0014, D3: a board has
    /// 256 roots). Code whose root depth grows with the data (formatting,
    /// `eqv`, `cmp`, flattening: everything a native or an operator can
    /// reach) uses this; the interpreter drops the roots a throw left
    /// behind when it unwinds.
    #[inline(never)]
    pub fn root(&mut self, w: u32) -> VmResult<()> {
        match self.heap.try_push(w) {
            Ok(_) => Ok(()),
            Err(_) => Err(self.roots_full()),
        }
    }

    /// The exception for a full root stack, built in the root stack's
    /// reserve ([`gc::ROOT_RESERVE`]).
    #[cold]
    #[inline(never)]
    pub fn roots_full(&mut self) -> Ctl {
        if self.heap.open_root_reserve(true) {
            // Already reporting, and the reserve ran out too.
            return Ctl::Throw(self.oom_exc);
        }
        let mut m = String::from("Out of GC roots (");
        crate::numfmt::push_u64(&mut m, self.heap.root_capacity() as u64);
        m.push_str("): data nested too deeply");
        let c = self.die_str(&m);
        self.heap.open_root_reserve(false);
        c
    }

    /// Runs a full collection with the VM's roots, asked for
    /// ([`GcKind::Explicit`]).
    pub fn collect_garbage(&mut self) {
        self.collect_as(GcKind::Explicit);
    }

    /// Runs a full collection with the VM's roots, timing its phases
    /// (ADR 0015 D9): the rest of a pending lazy sweep, marking from the
    /// roots, the overflow rescan, the sweep. `kind` says what started it
    /// (the interval log's kind). An explicit collection sweeps the whole
    /// heap before it returns; the others leave the sweep to allocation
    /// and idle time (ADR 0015 D4), so their pause is the marking.
    pub fn collect_as(&mut self, kind: GcKind) {
        debug_assert!(kind != GcKind::Seal, "Vm::seal_boot seals");
        self.collect_or_seal(kind);
    }

    /// [`collect_as`](Self::collect_as), or with [`GcKind::Seal`] the
    /// marking of [`seal_boot`](Self::seal_boot) (its result).
    fn collect_or_seal(&mut self, kind: GcKind) -> Option<Result<gc::SealStats, gc::AllocError>> {
        let clock = self.pause_clock.map(|c| c.now);
        let now = || clock.map_or(0, |f| f());
        let t0 = now();
        // Finishes the rest of a pending lazy sweep first (and marks the
        // root stack, which `ts` then counts as sweep time: a few roots).
        let pending = self.heap.sweep_pending();
        let mut c = self.heap.begin_collection();
        let ts = if pending { now() } else { t0 };
        for_each_root!(self, w => c.mark(w));
        let t1 = now();
        c.rescan();
        let t2 = now();
        let mut sealed = None;
        let s = match kind {
            GcKind::Seal => {
                let r = c.seal();
                sealed = Some(r);
                gc::CollectStats::default()
            }
            GcKind::Explicit => c.finish(),
            _ => c.finish_lazy(),
        };
        if self.heap.stress() && cfg!(any(debug_assertions, feature = "gc-stress")) {
            // GC-stress runs check every heap invariant after every
            // collection, the exact remembered set of the immortal prefix
            // included (ADR 0015 D7): a store into a sealed object that
            // missed the check shows at the next collection.
            if let Err(e) = self.heap.verify() {
                gc_verify_failed(e);
            }
        }
        if let Some(f) = clock {
            let t3 = f();
            self.note_collection(
                kind,
                [t0, ts, t1, t2, t3],
                s.mark_overflows,
                s.rescan_blocks,
            );
        }
        sealed
    }

    /// Ends boot (ADR 0015 D7): a marking from the VM's roots (kind
    /// `seal`, timed as [`GcTimes::seal_ticks`], not counted as a
    /// collection of the program's) that seals what it reached
    /// ([`gc::Collection::seal`]): every object live now, frames aside,
    /// becomes immortal and is never marked or swept again; the garbage
    /// boot left is freed by the program's first collection, as before.
    /// Ports call it once the prelude has run (the host after its prelude
    /// images, the boards at the end of `run_prelude`, the tier-1 suite in
    /// its boot). On `Err` (no Rust heap for the bitmaps) the heap stays
    /// unsealed and works as before.
    pub fn seal_boot(&mut self) -> Result<gc::SealStats, gc::AllocError> {
        self.collect_or_seal(GcKind::Seal)
            .unwrap_or(Err(gc::AllocError::NoSpace))
    }

    /// Heap statistics.
    pub fn stats(&self) -> Stats {
        let s = self.heap.stats();
        Stats {
            peak_bytes: s.peak,
            used_bytes: s.used,
            capacity: s.capacity,
            allocs: s.allocs,
            collections: s.collections,
            max_pause_us: s.max_pause_us,
            max_pause_ticks: self.max_pause_ticks,
        }
    }

    /// Per-phase collection times in pause-clock ticks (ADR 0015 D9; all 0
    /// without a pause clock). Separate from [`stats`](Self::stats), whose
    /// small struct callers on deep paths copy; the heap's own counters
    /// (net allocation, the allocation search, live bytes after the last
    /// sweep) are `self.heap.stats()`.
    pub fn gc_times(&self) -> GcTimes {
        self.gc_times
    }

    /// Takes the bytes written to standard error (`note`, warnings, test
    /// diagnostics) since the last call. Ports forward them to their error
    /// stream (on boards: the console).
    pub fn take_stderr(&mut self) -> Vec<u8> {
        self.stderr_cut = false;
        core::mem::take(&mut self.stderr)
    }

    /// Appends to the standard-error buffer. The run loop then yields as
    /// soon as the current call returns, so a port that drains standard
    /// output before [`take_stderr`](Self::take_stderr) keeps both streams
    /// in program order.
    ///
    /// At most [`stderr_max`](Self::stderr_max) bytes are held (the rest
    /// is cut, once, with a note), and the buffer grows fallibly: running
    /// out of memory for diagnostics cuts them instead of failing.
    pub fn write_err(&mut self, b: &[u8]) {
        self.yield_req = true;
        if self.stderr_cut {
            return;
        }
        let room = self.stderr_max.saturating_sub(self.stderr.len());
        let n = b.len().min(room);
        if self.stderr.try_reserve(n).is_ok() && n == b.len() {
            self.stderr.extend_from_slice(b);
            return;
        }
        let n = n.min(self.stderr.capacity() - self.stderr.len());
        self.stderr.extend_from_slice(&b[..n]);
        self.stderr_cut = true;
        const CUT: &[u8] = b"\n[standard error cut: too long for this board]\n";
        if self.stderr.try_reserve(CUT.len()).is_ok() {
            self.stderr.extend_from_slice(CUT);
        }
    }

    /// Registers an `END` phaser (a callable).
    pub fn add_end_phaser(&mut self, code: Value) {
        self.end_phasers.push(code);
    }

    /// The next `END` phaser to run at program end (the last registered
    /// first), removing it. A port calls each with [`Vm::start_call`] and
    /// runs it to completion, also after an uncaught exception or `exit`.
    pub fn take_end_phaser(&mut self) -> Option<Value> {
        self.end_phasers.pop()
    }

    // ---- natives ------------------------------------------------------------

    /// Registers each native of `defs` as the global `&name` when `sub`, and
    /// as method `name` of each class in `classes`, one native after the
    /// other. The table stays where it is (flash on a board, ADR 0014 D3);
    /// each registration creates one NATIVE object.
    pub fn install_natives(&mut self, defs: &'static [Native], sub: bool, classes: &[Bt]) {
        assert!(
            defs.len() <= 1 << NATIVE_INDEX_BITS,
            "microraku: native table too long"
        );
        let table = match self.natives.iter().position(|t| core::ptr::eq(*t, defs)) {
            Some(t) => t,
            None => {
                self.natives.push(defs);
                self.natives.len() - 1
            }
        };
        for (i, d) in defs.iter().enumerate() {
            let id = (table << NATIVE_INDEX_BITS | i) as i32;
            if sub {
                if let Ok(v) = self.native_value(id) {
                    let mut g = String::from("&");
                    g.push_str(d.name);
                    self.define_global(&g, v);
                }
            }
            for &bt in classes {
                let Ok(v) = self.native_value(id) else {
                    continue;
                };
                let mark = self.heap.save();
                self.heap.push(v.0);
                if let Ok(n) = self.new_str(d.name) {
                    self.heap.push(n.0);
                    let c = self.classes[bt as usize];
                    let _ = self.add_method(c, n, v);
                }
                self.heap.restore(mark);
            }
        }
    }

    /// Registers the natives of `defs` as the globals `&name`.
    pub fn register_subs(&mut self, defs: &'static [Native]) {
        self.install_natives(defs, true, &[])
    }

    /// Registers the natives of `defs` as methods of builtin class `bt`.
    pub fn register_methods(&mut self, bt: Bt, defs: &'static [Native]) {
        self.install_natives(defs, false, &[bt])
    }

    /// A new NATIVE object for native `id`.
    fn native_value(&mut self, id: i32) -> VmResult<Value> {
        let r = Value::from_ref(self.alloc_obj(kind::NATIVE, 0, 1)?);
        self.set_field(r, 0, Value::int(id));
        Ok(r)
    }

    /// The native with id `id` (the first word of a NATIVE object).
    ///
    /// # Panics
    ///
    /// For an id no registration handed out (NATIVE objects are made only
    /// by the VM).
    #[inline(always)]
    pub(crate) fn native(&self, id: usize) -> &'static Native {
        &self.natives[id >> NATIVE_INDEX_BITS][id & ((1 << NATIVE_INDEX_BITS) - 1)]
    }

    /// Registers a continuation function; returns its id for
    /// [`CallReq`] continuations.
    pub fn register_cont(&mut self, f: ContFn) -> u16 {
        self.conts.push(f);
        (self.conts.len() - 1) as u16
    }

    /// The name of a native callable.
    pub fn native_name(&self, v: Value) -> &'static str {
        let id = self.field(v, 0).as_int() as usize;
        self.natives
            .get(id >> NATIVE_INDEX_BITS)
            .and_then(|t| t.get(id & ((1 << NATIVE_INDEX_BITS) - 1)))
            .map(|n| n.name)
            .unwrap_or("?")
    }

    // ---- globals ------------------------------------------------------------

    /// Defines (or redefines) an exported global.
    pub fn define_global(&mut self, name: &str, v: Value) -> u32 {
        let slot = self.globals.len() as u32;
        self.globals.push(v);
        self.names.define(name, slot);
        slot
    }

    /// The value of an exported global, if defined.
    pub fn global(&self, name: &str) -> Option<Value> {
        self.names.get(name).map(|s| self.globals[s as usize])
    }

    /// Names of every exported global, sorted (for the compiler's
    /// environment and the build id).
    pub fn global_names(&self) -> impl Iterator<Item = &str> {
        self.names.iter_from("")
    }

    /// True if an exported global `name` is defined.
    pub fn has_global(&self, name: &str) -> bool {
        self.names.get(name).is_some()
    }

    /// The slot of the exported global `name`. Slots are numbered in
    /// definition order, so a REPL can tell its own definitions (slots at
    /// or above [`global_count`](Self::global_count) after the prelude)
    /// from the builtins' and the prelude's.
    pub fn global_slot(&self, name: &str) -> Option<usize> {
        self.names.get(name).map(|s| s as usize)
    }

    /// Adds a table of global names read in place (the prelude blob's,
    /// ADR 0014 D3): names this VM defines (or has defined) at the slot the
    /// table records take no RAM. A table never changes what a name means:
    /// any other definition is kept in RAM as before. False when the VM
    /// holds as many tables as it can (the names stay in RAM).
    pub fn add_name_table(&mut self, table: NameTable<'static>) -> bool {
        self.names.add_table(table)
    }

    /// The number of exported global names kept in RAM (those no table
    /// covers: REPL lines, programs, or a table that does not match).
    pub fn ram_global_names(&self) -> usize {
        self.names.ram_len()
    }

    /// The names `images` would export, with their slots, if loaded into
    /// this VM in this order ([`load_image`](Self::load_image) gives every
    /// defined global the next slot, in each image's table order), where
    /// that differs from what the VM has now: the prelude's name table for
    /// a board's prelude blob, computed on the host.
    pub fn exports_after(&self, images: &[&[u8]]) -> Result<Vec<(String, u32)>, LoadError> {
        let mut slot = self.globals.len() as u32;
        let mut out: BTreeMap<&str, u32> = BTreeMap::new();
        for bytes in images {
            let view = Image::from_bytes(bytes).map_err(LoadError::Verify)?;
            for i in 0..view.global_count() {
                let g = view.global(i);
                if g.flags & global::DEFINE != 0 {
                    if g.flags & global::EXPORT != 0 {
                        out.insert(g.name, slot);
                    }
                    slot += 1;
                }
            }
        }
        Ok(out
            .into_iter()
            .filter(|&(n, s)| self.names.get(n) != Some(s))
            .map(|(n, s)| (String::from(n), s))
            .collect())
    }

    /// The number of global slots (defined so far).
    pub fn global_count(&self) -> usize {
        self.globals.len()
    }

    /// Names of the exported globals that start with `prefix`, in sorted
    /// order (a range query: a board's compiler resolves `use Module`
    /// through it without copying the table).
    pub fn global_names_with_prefix<'a>(
        &'a self,
        prefix: &'a str,
    ) -> impl Iterator<Item = &'a str> + 'a {
        self.names
            .iter_from(prefix)
            .take_while(move |k| k.starts_with(prefix))
    }

    // ---- images -------------------------------------------------------------

    /// Verifies and links an image; returns its index. Images live for the
    /// rest of the VM's life (`'static`: flash, or leaked RAM buffers).
    pub fn load_image(&mut self, bytes: &'static [u8]) -> Result<usize, LoadError> {
        let view = Image::from_bytes(bytes).map_err(LoadError::Verify)?;
        let num32 = view.flags() & bytecode::image::FLAG_NUM32 != 0;
        if num32 != cfg!(feature = "num32") {
            return Err(LoadError::Limit(
                "image was compiled for a different Num width (num32 build mismatch)",
            ));
        }
        if !self.board.chip.is_empty() {
            if let Some(chip) = bytecode::meta::mmio_chip(&view) {
                if chip != self.board.chip {
                    return Err(LoadError::WrongChip(String::from(chip), self.board.chip));
                }
            }
        }
        let idx = self.images.len();
        let (seg, base) = if idx < DIRECT_SEGS {
            (idx, 0)
        } else {
            let last = &self.images[idx - 1];
            let base = if idx == DIRECT_SEGS {
                0
            } else {
                (last.base + last.view.bytes().len() + 15) & !15
            };
            (LAST_SEG, base)
        };
        if base + bytes.len() >= bytecode::image::MAX_IMAGE_BYTES {
            return Err(LoadError::Limit("image segment space exhausted"));
        }
        // Segment 0 (the prelude's `core.raku`) holds no container
        // constants in M7 (ADR 0016 D3): a segment-0 reference masked to a
        // heap offset lands inside the boot objects, so a missed heap read
        // of one could pass unnoticed in a release build. A 1.3 image is
        // one with containers (the lowest-minor rule).
        if seg == 0 && (view.version() & 0xFFFF) as u16 >= bytecode::image::MINOR_CONTAINERS {
            return Err(LoadError::Limit(
                "the first image (the prelude) must not hold container constants",
            ));
        }
        // The per-image tables grow with the image, so they are reserved
        // fallibly: an image too large for a board's Rust heap is refused
        // with an error instead of aborting the firmware. (Exported names
        // still go into the name map infallibly; there are few of them.)
        let oom = || LoadError::Limit(bytecode::verify::NO_MEMORY);
        let n = view.global_count();
        let ndefs = (0..n)
            .filter(|&i| view.global(i).flags & global::DEFINE != 0)
            .count();
        let mut link = Vec::new();
        link.try_reserve_exact(n).map_err(|_| oom())?;
        link.resize(n, 0u32);
        let mut caches = Vec::new();
        caches.try_reserve_exact(view.ncache()).map_err(|_| oom())?;
        caches.resize(view.ncache(), Cache::default());
        let mut exports = Vec::new();
        exports.try_reserve_exact(ndefs).map_err(|_| oom())?;
        self.globals.try_reserve(ndefs).map_err(|_| oom())?;
        self.images.try_reserve(1).map_err(|_| oom())?;
        // Link globals: definitions first, then imports.
        let globals_before = self.globals.len();
        for (i, slot) in link.iter_mut().enumerate() {
            let g = view.global(i);
            if g.flags & global::DEFINE != 0 {
                *slot = self.globals.len() as u32;
                self.globals.push(Value::NIL);
                if g.flags & global::EXPORT != 0 {
                    exports.push((g.name, *slot));
                }
            }
        }
        for (i, slot) in link.iter_mut().enumerate() {
            let g = view.global(i);
            if g.flags & global::DEFINE == 0 {
                match self.names.get(g.name) {
                    Some(s) => *slot = s,
                    None => {
                        // Roll back the slots this image defined.
                        self.globals.truncate(globals_before);
                        return Err(LoadError::Unresolved(
                            String::from(g.name),
                            bytecode::meta::abi(&view),
                        ));
                    }
                }
            }
        }
        for (name, slot) in exports {
            self.names.define(name, slot);
        }
        let rebase = ((seg as u32) << 29).wrapping_add((base as u32) << 3);
        self.images.push(LoadedImage {
            view,
            rebase,
            base,
            link,
            caches,
        });
        Ok(idx)
    }

    /// The verified view of a loaded image.
    pub fn image_view(&self, idx: usize) -> ImageView<'static> {
        self.images[idx].view
    }

    /// Number of loaded images.
    pub fn image_count(&self) -> usize {
        self.images.len()
    }

    /// Resolves an image reference to `(image index, local offset)`.
    #[inline]
    pub(crate) fn image_of(&self, v: Value) -> Option<(usize, usize)> {
        let seg = v.image_seg();
        let off = v.image_off();
        if seg < DIRECT_SEGS {
            if seg < self.images.len() {
                return Some((seg, off));
            }
            return None;
        }
        self.image_of_slow(off)
    }

    #[inline(never)]
    fn image_of_slow(&self, off: usize) -> Option<(usize, usize)> {
        let shared = self.images.get(DIRECT_SEGS..)?;
        // Last image whose base is <= off.
        let i = shared.partition_point(|im| im.base <= off);
        if i == 0 {
            return None;
        }
        let idx = DIRECT_SEGS + i - 1;
        Some((idx, off - self.images[idx].base))
    }

    /// Kind byte of the image object `v` refers to (0 if not an image ref).
    pub fn image_kind(&self, v: Value) -> u8 {
        match self.image_of(v) {
            Some((i, off)) if off < self.images[i].view.bytes().len() => {
                self.images[i].view.kind_at(off)
            }
            _ => 0,
        }
    }

    /// Makes an image-relative constant absolute for image `img`.
    #[inline(always)]
    pub(crate) fn rebase(&self, img: usize, k: u32) -> Value {
        if is_image_ref(k) {
            Value(k.wrapping_add(self.images[img].rebase))
        } else {
            Value(k)
        }
    }

    /// An absolute reference to an object at local `off` in image `img`.
    pub(crate) fn image_value(&self, img: usize, off: usize) -> Value {
        self.rebase(img, bytecode::image::image_ref(off as u32))
    }

    /// The code object behind a callable (an image code reference or a
    /// closure): `(image index, code view)`.
    #[inline]
    pub fn code_view(&self, callable: Value) -> Option<(usize, CodeView<'static>)> {
        let code = if callable.is_heap() {
            if self.heap_kind(callable) != kind::CLOSURE {
                return None;
            }
            self.field(callable, 0)
        } else {
            callable
        };
        if !code.is_image() {
            return None;
        }
        let (img, off) = self.image_of(code)?;
        let view = self.images[img].view;
        if view.kind_at(off) != bytecode::image::kind::CODE {
            return None;
        }
        Some((img, view.code_at(off)))
    }

    /// The main code of image `idx` as a callable value.
    pub fn image_main(&self, idx: usize) -> Option<Value> {
        let off = self.images[idx].view.main()?;
        Some(self.image_value(idx, off))
    }

    /// Converts an image constant word to a value (absolute).
    pub fn image_const(&self, idx: usize, k: usize) -> Value {
        self.rebase(idx, self.images[idx].view.constant(k))
    }

    /// The source line and routine name for a `(callable, pc)` trace entry.
    pub fn trace_info(
        &self,
        callable: Value,
        pc: u32,
    ) -> Option<(u32, Option<&'static str>, Option<&'static str>)> {
        let (img, code) = self.code_view(callable)?;
        let line = code.line_of(pc as usize);
        let view = self.images[img].view;
        // A linked image: the unit the code object belongs to is the one
        // with the greatest start offset not above it.
        let src = match unit_source(&view, code.offset as u32) {
            Some(name) => Some(name),
            None => view.source_name(),
        };
        Some((line, code.name(), src))
    }

    /// The trace of the last uncaught exception, innermost first.
    pub fn last_trace(&self) -> &[(Value, u32)] {
        &self.trace
    }
}

impl Vm {
    /// The Whatever instance (`*`).
    pub fn whatever(&self) -> Value {
        self.wk.whatever
    }

    /// The empty string value.
    pub fn empty_str(&self) -> Value {
        self.wk.empty_str
    }

    /// Next pseudo-random number in `[0, 1)`.
    pub fn rand_f64(&mut self) -> f64 {
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        let r = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
        (r >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// The source name of the unit of a linked image (ADR 0013) that the code
/// object at `off` belongs to: the `?src <offset> <name>` global with the
/// greatest offset not above `off`. They are `DEFINE`-only metadata (the VM
/// gives each a slot and never reads it); only backtraces look them up, so
/// loading an image costs nothing for them. `None` for an image of one unit.
pub fn unit_source<'a>(view: &ImageView<'a>, off: u32) -> Option<&'a str> {
    let mut best: Option<(u32, &'a str)> = None;
    for i in 0..view.global_count() {
        let g = view.global(i);
        if g.flags != global::DEFINE {
            continue;
        }
        let Some(rest) = g.name.strip_prefix("?src ") else {
            continue;
        };
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let mut start: u32 = 0;
        for d in rest.as_bytes()[..digits].iter() {
            start = start.saturating_mul(10).saturating_add(u32::from(d - b'0'));
        }
        let name = rest[digits..].strip_prefix(' ').unwrap_or("");
        if start <= off && best.is_none_or(|(b, _)| start >= b) {
            best = Some((start, name));
        }
    }
    best.map(|(_, n)| n)
}
