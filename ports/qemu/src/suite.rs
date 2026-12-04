//! Running the program suite from the program partition.
//!
//! `tools/run-qemu` compiles programs and the prelude on the host
//! (`microraku --compile` / `--compile-prelude`), runs each image on the host
//! to record its standard output and exit status, and packs everything into
//! a suite ELF (`ports/qemu/suite`) that QEMU loads into the PROGRAM region
//! next to the firmware (`memory.x`). This module finds the suite there and,
//! for every program:
//!
//! 1. opens a fresh VM over the static GC heap ([`Session`]),
//! 2. loads the prelude images and runs their main code,
//! 3. loads the program image and runs it in the RAM-placed dispatch loop
//!    ([`vm::run_slice`]),
//! 4. compares its standard output (streamed through [`QemuHal`]), exit
//!    status and pin writes with the host's, checks that the board acted on
//!    every timer, stimulus and deadline within the tolerance
//!    ([`board::punctuality`]), and reports one TAP test plus metrics.
//!
//! A program that waits (`sleep`, `react`) gets [`Status::NeedsEvent`]
//! from the VM; the loop then sleeps in `hal.wait_for_event(deadline)`, as
//! the host does on its virtual clock, and a wait that nothing can ever end
//! is reported as a deadlock, as `microraku` reports it.
//!
//! Images are never copied: `Vm::load_image` verifies each one
//! (`bytecode::Image::from_bytes`) and executes it in place from the
//! partition, as the RP2350 executes images from XIP flash. The
//! [`check_suite`] test verifies every image up front and checks that it
//! lies inside the partition.

use alloc::string::String;
use alloc::vec::Vec;

use bytecode::image::{hdr, word_at, HEADER_BYTES};
use hal::{Events, Wake};
use port_common::expect::{utf8_prefix, Verdict};
use port_common::suite::{Entry, Kind, Suite, SuiteError, FLAG_ECHO, FLAG_HEAP, FLAG_ICOUNT};
use port_common::tap::{write_u32, write_u64, CommentLines, Sink, Tap};
use port_common::timeline::{self, Late, Mismatch, MismatchKind, PinWrite};
use vm_core::{Status, Vm};

use crate::board;
use crate::console::Console;
use crate::cycles::{self, InsnClock, NS_PER_COUNT};
use crate::hal::QemuHal;
use crate::heap;
use crate::vm::{self, Session, SLICE};

extern "C" {
    /// Bounds of the PROGRAM region, from `memory.x`.
    static __program_start: u8;
    static __program_end: u8;
}

/// Standard error kept for the diagnostics of a failing program whose
/// output is not echoed.
const STDERR_KEEP: usize = 1024;

/// Prefix of echoed standard-error lines in the TAP stream.
const STDERR_PREFIX: &str = "# ! ";

/// Entries of the GC interval log kept for each measured program (ADR 0015
/// D9; 12 B each in the Rust heap): far more than the t/qemu programs
/// collect (gc-churn: 12). A log that wrapped is reported, and gives no
/// MMU.
#[cfg(not(feature = "incremental-run"))]
const GC_TRACE_ENTRIES: usize = 256;
/// With the incremental prototype running (ADR 0015 D8), every snapshot
/// and increment is an interval: 1,024 (12 KiB of the 80 KiB Rust heap).
#[cfg(feature = "incremental-run")]
const GC_TRACE_ENTRIES: usize = 1024;

/// The programs whose allocations are timed too (ADR 0015 D9: the
/// `KEY-alloc-max` and `KEY-alloc-sweep-max` keys): two clock reads per
/// allocation that misses its free list and per lazy-sweep chunk inside
/// one, which their instruction counts include.
const ALLOC_TIMED: &[&str] = &["react-blink", "gc-churn"];

/// The program partition: whatever QEMU's loader put at `__program_start`.
pub fn partition() -> &'static [u8] {
    // Linker symbols: only their addresses are meaningful.
    let start = core::ptr::addr_of!(__program_start);
    let end = core::ptr::addr_of!(__program_end) as usize;
    let len = end.saturating_sub(start as usize);
    // SAFETY: memory.x maps PROGRAM to `len` bytes of SSRAM1, which QEMU
    // zero-fills and then loads the suite ELF into before reset. The firmware
    // places nothing there and never writes it, so the bytes are initialised
    // and immutable for the program's lifetime: a shared `'static` slice is
    // sound (it is the XIP flash of the board).
    unsafe { core::slice::from_raw_parts(start, len) }
}

/// The suite in the program partition.
pub fn find() -> Result<Suite<'static>, SuiteError> {
    Suite::parse(partition())
}

/// The images of an entry: one or more concatenated images (the prelude
/// bundle, or a program), split in place by each image header's length
/// field. Bounds only: [`Vm::load_image`] verifies the contents. Allocates
/// nothing, so checking the suite leaves the Rust heap as it was and the
/// `vm-boot` instruction count does not depend on the suite.
#[derive(Clone, Copy)]
pub struct Images {
    rest: &'static [u8],
}

/// Splits `bundle` into its images.
pub fn split_bundle(bundle: &'static [u8]) -> Images {
    Images { rest: bundle }
}

impl Iterator for Images {
    type Item = Result<&'static [u8], &'static str>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        if self.rest.len() < HEADER_BYTES {
            self.rest = &[];
            return Some(Err("truncated image header"));
        }
        let len = word_at(self.rest, hdr::LENGTH * 4) as usize;
        if len < HEADER_BYTES || len > self.rest.len() {
            self.rest = &[];
            return Some(Err("image length out of range"));
        }
        let (image, tail) = self.rest.split_at(len);
        self.rest = tail;
        Some(Ok(image))
    }
}

/// True when `image` lies inside the program partition, i.e. it will run
/// in place rather than from a copy.
fn in_partition(image: &[u8]) -> bool {
    let p = partition().as_ptr_range();
    let i = image.as_ptr_range();
    p.start <= i.start && i.end <= p.end
}

/// Why [`check_suite`] rejected a suite: what is wrong, the entry and image
/// it is wrong with (if any) and, for a verifier rejection, the verifier's
/// message.
pub struct SuiteFault {
    /// The suite entry (`Entry::name`: a repo-relative path, or `prelude`).
    pub entry: Option<&'static str>,
    /// Which image of the entry, counting from 1 (a prelude bundle holds
    /// several); 0 when the fault is not about one image.
    pub image: u32,
    /// What is wrong.
    pub why: &'static str,
    /// `VerifyError::render` of a verifier rejection.
    pub detail: Option<String>,
}

impl SuiteFault {
    fn of(entry: &Entry<'static>, image: u32, why: &'static str) -> SuiteFault {
        SuiteFault {
            entry: Some(entry.name),
            image,
            why,
            detail: None,
        }
    }

    /// Writes the fault as TAP comment lines.
    pub fn report(&self, tap: &mut Tap<Console>) {
        tap.comment(self.why);
        let out = tap.sink_mut();
        if let Some(name) = self.entry {
            out.write_str("#   entry: ");
            out.write_str(name);
            if self.image > 0 {
                out.write_str(", image ");
                write_u32(out, self.image);
            }
            out.write_str("\n");
        }
        if let Some(detail) = &self.detail {
            out.write_str("#   verifier: ");
            out.write_str(detail);
            out.write_str("\n");
        }
    }
}

/// Checks the suite as a whole: exactly one prelude entry, and every image
/// inside the partition and accepted by the bytecode verifier. Returns the
/// prelude entry and the number of images checked; a fault names the entry
/// and image it is about.
pub fn check_suite(suite: &Suite<'static>) -> Result<(Entry<'static>, u32), SuiteFault> {
    let mut prelude = None;
    let mut checked = 0;
    for entry in suite.entries() {
        if entry.image.is_empty() {
            return Err(SuiteFault::of(&entry, 0, "an entry has no image"));
        }
        for (n, image) in (1..).zip(split_bundle(entry.image)) {
            let image = image.map_err(|why| SuiteFault::of(&entry, n, why))?;
            if !in_partition(image) {
                return Err(SuiteFault::of(
                    &entry,
                    n,
                    "an image lies outside the program partition",
                ));
            }
            if let Err(e) = bytecode::Image::from_bytes(image) {
                let mut fault = SuiteFault::of(&entry, n, "an image fails the bytecode verifier");
                fault.detail = Some(e.render());
                return Err(fault);
            }
            checked += 1;
        }
        if entry.kind == Kind::Prelude {
            if prelude.is_some() {
                return Err(SuiteFault::of(&entry, 0, "more than one prelude entry"));
            }
            prelude = Some(entry);
        }
    }
    let prelude = prelude.ok_or(SuiteFault {
        entry: None,
        image: 0,
        why: "no prelude entry",
        detail: None,
    })?;
    Ok((prelude, checked))
}

/// Where the VM's standard error goes: echoed into the TAP stream, or kept
/// (the first [`STDERR_KEEP`] bytes) for a failure diagnostic.
enum ErrSink {
    Echo(CommentLines<Console>),
    Keep(Vec<u8>),
}

impl ErrSink {
    fn new(echo: bool) -> Self {
        if echo {
            ErrSink::Echo(CommentLines::new(Console::open(), STDERR_PREFIX))
        } else {
            ErrSink::Keep(Vec::new())
        }
    }

    fn write(&mut self, bytes: &[u8]) {
        match self {
            ErrSink::Echo(out) => out.write(bytes),
            ErrSink::Keep(buf) => {
                let room = STDERR_KEEP.saturating_sub(buf.len());
                buf.extend_from_slice(&bytes[..bytes.len().min(room)]);
            }
        }
    }

    fn finish(&mut self) {
        if let ErrSink::Echo(out) = self {
            out.finish();
        }
    }
}

/// How started code ended.
enum Ended {
    /// The VM's final status.
    Status(Status),
    /// Every task waited and no timer or event could ever wake one.
    Deadlock,
}

impl Ended {
    fn finished(&self) -> bool {
        matches!(self, Ended::Status(Status::Done(_)))
    }
}

/// The message `microraku` prints for [`Ended::Deadlock`].
const DEADLOCK: &[u8] =
    b"microraku: deadlock: every task is waiting and no timer or event can wake one\n";

/// Runs the started code to completion, forwarding standard error between
/// slices and sleeping while every task waits.
fn run_to_end(vm: &mut Vm, hal: &mut QemuHal<'_>, err: &mut ErrSink) -> Ended {
    loop {
        let status = vm::run_slice(vm, hal, SLICE);
        // Keep the polled clock's wrap detection fed (`cycles`): a slice
        // is far shorter than the timer's wrap period.
        cycles::now();
        let bytes = vm.take_stderr();
        if !bytes.is_empty() {
            // Keep echoed stdout and stderr on separate lines.
            hal.finish_echo();
            err.write(&bytes);
        }
        match status {
            Status::Yielded => continue,
            Status::NeedsEvent => {
                // Idle-time GC work first (ADR 0015 D5).
                if vm.idle(hal) {
                    continue;
                }
                if hal.wait_for_event(vm.next_deadline()) == Wake::Exhausted {
                    hal.finish_echo();
                    err.write(DEADLOCK);
                    vm.reset();
                    return Ended::Deadlock;
                }
            }
            done => return Ended::Status(done),
        }
    }
}

/// Clock readings ([`cycles::now`]) taken during a boot: after the VM is
/// built, then after each prelude image. Fixed-size, so taking them
/// allocates nothing.
#[derive(Default)]
struct Marks {
    at: [u64; 8],
    n: usize,
}

impl Marks {
    fn mark(marks: &mut Option<&mut Marks>) {
        if let Some(m) = marks {
            if let Some(slot) = m.at.get_mut(m.n) {
                *slot = cycles::now();
                m.n += 1;
            }
        }
    }

    /// The readings taken.
    fn taken(&self) -> &[u64] {
        &self.at[..self.n]
    }
}

/// Loads the images of `bundle` in order and runs the main code of each to
/// completion, stopping at the first that does not finish normally (as
/// `microraku --run-image` does). Returns the last status. With `marks`,
/// reads the clock after each image.
fn run_images(
    vm: &mut Vm,
    bundle: &'static [u8],
    hal: &mut QemuHal<'_>,
    err: &mut ErrSink,
    mut marks: Option<&mut Marks>,
) -> Result<Ended, String> {
    let mut ended = Ended::Status(Status::Done(vm_core::Value::NIL));
    for image in split_bundle(bundle) {
        let idx = vm.load_image(image?).map_err(|e| e.render())?;
        vm.start_main(idx)?;
        ended = run_to_end(vm, hal, err);
        Marks::mark(&mut marks);
        if !ended.finished() {
            break;
        }
    }
    Ok(ended)
}

/// Opens a VM and runs the prelude in it. With `marks`, reads the clock
/// once the VM is built and after each prelude image.
fn boot(
    prelude: &Entry<'static>,
    err: &mut ErrSink,
    mut marks: Option<&mut Marks>,
) -> Result<Session, String> {
    let mut session = Session::open().ok_or_else(|| String::from("GC heap still in use"))?;
    Marks::mark(&mut marks);
    // The prelude prints nothing: any output is a difference.
    let mut hal = QemuHal::quiet();
    if !run_images(&mut session, prelude.image, &mut hal, err, marks)?.finished() {
        return Err(String::from("the prelude failed to initialise"));
    }
    if !hal.check().on_track() {
        return Err(String::from("the prelude wrote to standard output"));
    }
    // End of boot (ADR 0015 D7), as on the boards and the host.
    session
        .seal_boot()
        .map_err(|_| String::from("no Rust heap for the seal's bitmaps"))?;
    // The incremental prototype (ADR 0015 D8), only in the gate's builds
    // (`MICRORAKU_QEMU_FEATURES=incremental-run`): the program collects
    // incrementally from its start.
    #[cfg(feature = "incremental-run")]
    session.set_gc_incremental(true);
    // The Pico's usable GC heap in the full profile, ≈141.7 KB (ADR 0015
    // D8's figure).
    #[cfg(feature = "heap-pico")]
    session.heap.set_limit(141_696);
    Ok(session)
}

/// Exit status of a finished program, as `microraku` computes it: `exit(n)`
/// wins, else 0 on success and 1 on an uncaught exception.
fn exit_status(vm: &Vm, ended: &Ended) -> i32 {
    if let Some(code) = vm.exit_code {
        return code.clamp(0, 255);
    }
    if ended.finished() {
        0
    } else {
        1
    }
}

/// Per-run measurements reported after each program.
struct Measured {
    /// Instructions executed (time asleep in WFI excluded).
    insns: u64,
    heap_peak: u32,
    collections: u32,
    gc_max_pause_insns: u64,
    /// The longest mark phase (roots, drain and overflow rescan).
    gc_max_mark_insns: u64,
    /// The longest pause's phases.
    gc_worst: vm_core::GcPhases,
}

fn u32_of(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Runs the whole suite: the check test, then one test per program.
/// Returns true when everything passed.
pub fn run(tap: &mut Tap<Console>, suite: &Suite<'static>, clock: InsnClock) -> bool {
    let (prelude, images) = match check_suite(suite) {
        Ok(p) => p,
        Err(fault) => {
            tap.ok("program suite", false);
            fault.report(tap);
            // Count every program as failed so the plan still adds up.
            for entry in suite.of_kind(Kind::Program) {
                tap.ok(entry.name, false);
            }
            return false;
        }
    };
    tap.ok("program suite: images verified, in place", true);
    tap.metric("suite-images", images);
    tap.metric("suite-bytes", u32_of(suite.size()));

    // Boot cost, measured once: a fresh VM plus the prelude.
    let mut err = ErrSink::new(false);
    let mut marks = Marks::default();
    let start = cycles::now();
    let (booted, boot_cycles) = cycles::measure(|| boot(&prelude, &mut err, Some(&mut marks)));
    match booted {
        Ok(session) => {
            let boot_insns = clock.insns(boot_cycles);
            icount(tap, "vm-boot", "", boot_insns);
            // The end-of-boot collection before the seal (ADR 0015 D7),
            // part of vm-boot.
            icount(
                tap,
                "gc-boot-seal",
                "",
                clock.insns(session.gc_times().seal_ticks.into()),
            );
            // Where the boot goes: building the VM (builtins installed),
            // then each prelude image in load order (prelude::SOURCES:
            // core.raku, Board.raku, GC.raku, Test.raku).
            let out = tap.sink_mut();
            out.write_str("# stats vm-boot: new-vm-insns=");
            let mut prev = start;
            for (i, &at) in marks.taken().iter().enumerate() {
                if i == 1 {
                    out.write_str(" prelude-image-insns=");
                } else if i > 1 {
                    out.write_str("/");
                }
                write_u64(out, clock.insns(at.saturating_sub(prev)));
                prev = at;
            }
            out.write_str("\n");
            tap.metric("vm-boot-heap-bytes", u32_of(session.stats().used_bytes));
            tap.metric("vm-boot-rust-heap-bytes", u32_of(heap::used()));
            // What natives have for temporaries while a program runs;
            // tools/run-qemu checks its host-side Rust-heap limit against it.
            tap.metric(
                "vm-boot-rust-heap-free",
                u32_of(heap::RUST_HEAP_SIZE.saturating_sub(heap::used())),
            );
        }
        Err(why) => {
            tap.comment("cannot boot the VM:");
            tap.comment(&why);
        }
    }

    let mut all = true;
    for entry in suite.of_kind(Kind::Program) {
        all &= run_program(tap, &entry, &prelude, clock);
    }
    all
}

/// Runs one program and reports its test line, diagnostics and metrics.
fn run_program(
    tap: &mut Tap<Console>,
    entry: &Entry<'static>,
    prelude: &Entry<'static>,
    clock: InsnClock,
) -> bool {
    let echo = entry.has(FLAG_ECHO);
    let mut err = ErrSink::new(echo);
    let mut session = match boot(prelude, &mut err, None) {
        Ok(s) => s,
        Err(why) => {
            tap.ok(entry.name, false);
            tap.comment("cannot boot the VM:");
            tap.comment(&why);
            return false;
        }
    };
    if echo {
        // Echoed output follows; the verdict comes after it.
        let mut line = String::from("running ");
        line.push_str(entry.name);
        tap.comment(&line);
    }
    // What the booted VM holds: a `heap` program reports what it adds.
    let boot_used = session.stats().used_bytes;
    // The board's clock starts here, as the host's virtual clock does.
    let mut hal = QemuHal::for_program(entry, echo);
    // The GC interval log of a measured program, for its MMU (`xtask
    // budgets`, `xtask mmu`): collections only, no allocation timing, so
    // the instruction counts do not move. Started just before the run, so
    // its times count from the program's start.
    let time_allocs = ALLOC_TIMED.contains(&entry.key);
    let traced = entry.has(FLAG_ICOUNT)
        && session
            .gc_trace_start(GC_TRACE_ENTRIES, time_allocs)
            .is_ok();
    let (outcome, run_cycles) =
        cycles::measure(|| run_images(&mut session, entry.image, &mut hal, &mut err, None));
    // Sleeping in WFI is not work: count what ran.
    let busy_cycles = run_cycles.saturating_sub(board::idle_counts());
    let ended_with_newline = hal.finish_echo();
    let status = match &outcome {
        Ok(ended) => {
            if let Ended::Status(Status::Error(e)) = ended {
                if session.exit_code.is_none() {
                    // As `microraku` does on the host, minus the backtrace.
                    let mut msg = session.builtin_message(*e);
                    msg.push('\n');
                    err.write(msg.as_bytes());
                }
            }
            // END phasers, last registered first, as `microraku` runs them
            // at program end: an `exit` of the program wins over one from
            // an END phaser (the Test module reports failures that way).
            let prior = session.exit_code.take();
            while let Some(block) = session.take_end_phaser() {
                session.reset();
                if session.start_call(block, &[]).is_ok() {
                    let _ = run_to_end(&mut session, &mut hal, &mut err);
                }
            }
            let from_end = session.exit_code;
            session.exit_code = prior.or(from_end);
            exit_status(&session, ended)
        }
        Err(_) => -1,
    };
    err.finish();
    let stats = session.stats();
    let gc_times = session.gc_times();
    let measured = Measured {
        insns: clock.insns(busy_cycles),
        heap_peak: u32_of(stats.peak_bytes),
        collections: stats.collections,
        // Timer counts on this port (`vm::Session::open`).
        gc_max_pause_insns: clock.insns(stats.max_pause_ticks),
        gc_max_mark_insns: clock.insns(gc_times.max_mark_ticks.into()),
        gc_worst: gc_times.worst,
    };
    let pin_mismatch = hal.pin_check().mismatch();
    // Read before the HAL is dropped, which stops the board.
    let punctuality = board::punctuality();
    let late = punctuality.violation(timeline::TOLERANCE_US);

    let same_output = matches!(hal.check().verdict(), Verdict::Same);
    let passed = outcome.is_ok()
        && same_output
        && status == entry.exit_status
        && pin_mismatch.is_none()
        && late.is_none();
    tap.ok(entry.name, passed);
    if let Err(why) = &outcome {
        tap.comment("cannot run the image:");
        tap.comment(why);
    }
    if !ended_with_newline {
        tap.comment("(output above did not end with a newline)");
    }
    if let Verdict::Differs(d) = hal.check().verdict() {
        let out = tap.sink_mut();
        out.write_str("#   output differs from the host at line ");
        write_u32(out, u32_of(d.line));
        out.write_str(" (byte ");
        write_u32(out, u32_of(d.offset));
        out.write_str(")\n#     host: ");
        match d.expected {
            Some(line) => out.write_str(utf8_prefix(line)),
            None => out.write_str("<end of output>"),
        }
        out.write_str("\n#     qemu: ");
        match d.got {
            Some(line) => {
                out.write_str(utf8_prefix(line));
                if d.got_truncated {
                    out.write_str("...");
                }
            }
            None => out.write_str("<end of output>"),
        }
        out.write_str("\n");
    }
    if outcome.is_ok() && status != entry.exit_status {
        let out = tap.sink_mut();
        out.write_str("#   exit status: host ");
        write_status(out, entry.exit_status);
        out.write_str(", qemu ");
        write_status(out, status);
        out.write_str("\n");
    }
    if let Some(m) = pin_mismatch {
        report_pin_mismatch(tap, &m);
    }
    if let Some(l) = late {
        report_late(tap, &l);
    }
    if !passed {
        if let ErrSink::Keep(bytes) = &err {
            if !bytes.is_empty() {
                tap.comment("  standard error:");
                let mut lines = CommentLines::new(&mut *tap.sink_mut(), STDERR_PREFIX);
                lines.write(bytes);
                lines.finish();
            }
        }
    }

    let events = hal.event_stats();
    if entry.has(FLAG_ICOUNT) {
        // Where an interrupt lands in the instruction stream depends on the
        // clock's sub-count phase at the start, which depends on what ran
        // before: a program that polled events moves by a few dozen
        // instructions with the programs before it, so its total is no
        // ratchet (it is in `# stats`). Its event latency and GC pause are.
        if events.events == 0 {
            icount(tap, entry.key, "", measured.insns);
        }
        // Ratchets of the event path, for the programs that exercise it:
        // interrupt to the scheduler's drain, and to the first pin write of
        // the body that handles the event (which includes whatever the VM
        // does between the drain and the body's first statement).
        if events.idle_to_poll.count > 0 {
            icount(
                tap,
                entry.key,
                "-event-poll-max",
                clock.insns(events.idle_to_poll.max),
            );
        }
        if events.idle_to_write.count > 0 {
            icount(
                tap,
                entry.key,
                "-event-latency-max",
                clock.insns(events.idle_to_write.max),
            );
        }
        if measured.collections > 0 {
            icount(tap, entry.key, "-gc-max-pause", measured.gc_max_pause_insns);
            // ADR 0015 D9: the mark phase alone (rescan included), and the
            // mark-stack overflows of the longest collection.
            icount(tap, entry.key, "-gc-max-mark", measured.gc_max_mark_insns);
            icount(
                tap,
                entry.key,
                "-gc-overflows",
                u64::from(measured.gc_worst.overflows),
            );
            if traced {
                report_gc_trace(tap, entry.key, &session, clock, run_cycles);
            }
        }

        if traced && time_allocs {
            // The longest allocation off the free lists (search, lazy
            // sweep and claim) and the most sweeping inside one.
            let h = session.heap.stats();
            icount(
                tap,
                entry.key,
                "-alloc-max",
                clock.insns(h.alloc_max_ticks.into()),
            );
            icount(
                tap,
                entry.key,
                "-alloc-sweep-max",
                clock.insns(h.alloc_sweep_max_ticks.into()),
            );
        }
    }
    if entry.has(FLAG_HEAP) {
        // The GC heap the program left in use above the booted VM's.
        let added = stats.used_bytes.saturating_sub(boot_used);
        icount(tap, entry.key, "-heap-added", added as u64);
    }
    #[cfg(feature = "incremental")]
    report_inc(tap, entry.key, &session, clock);
    let out = tap.sink_mut();
    out.write_str("# stats ");
    out.write_str(entry.key);
    out.write_str(": insns=");
    write_u64(out, measured.insns);
    out.write_str(" heap-peak=");
    write_u32(out, measured.heap_peak);
    out.write_str(" gc-runs=");
    write_u32(out, measured.collections);
    out.write_str(" gc-max-pause-insns=");
    write_u64(out, measured.gc_max_pause_insns);
    if measured.collections > 0 {
        // The longest pause: mark (roots and drain) / rescan / sweep.
        let w = &measured.gc_worst;
        out.write_str(" gc-max-mark-insns=");
        write_u64(out, measured.gc_max_mark_insns);
        out.write_str(" gc-worst-phases-insns=");
        write_u64(out, clock.insns(w.mark_ticks.into()));
        out.write_str("/");
        write_u64(out, clock.insns(w.rescan_ticks.into()));
        out.write_str("/");
        write_u64(out, clock.insns(w.sweep_ticks.into()));
        out.write_str(" gc-worst-overflows=");
        write_u32(out, w.overflows);
        out.write_str(" gc-worst-rescan-blocks=");
        write_u32(out, w.rescan_blocks);
        let h = session.heap.stats();
        out.write_str(" alloc-search-words-max=");
        write_u32(out, h.alloc_search_words_max);
        out.write_str(" alloc-sweep-blocks-max=");
        write_u32(out, h.alloc_sweep_blocks_max);
        let gi = session.gc_idle();
        out.write_str(" gc-idle-runs=");
        write_u32(out, gi.runs);
        out.write_str(" gc-idle-sweeps=");
        write_u32(out, gi.sweep_chunks);
        out.write_str(" bytes-claimed=");
        write_u64(out, h.bytes_claimed);
        out.write_str(" bytes-released-eager=");
        write_u64(out, h.bytes_released_eager);
    }
    let pins = hal.pin_check();
    if pins.writes() > 0 {
        out.write_str(" pin-writes=");
        write_u32(out, pins.writes());
        out.write_str(" pin-late-max-us=");
        write_u64(out, pins.max_late_us());
    }
    if let Some(w) = punctuality.worst() {
        out.write_str(" alarms=");
        write_u32(out, punctuality.count());
        out.write_str(" alarm-late-max-insns=");
        write_u64(out, clock.insns(w.late_ns / NS_PER_COUNT));
    }
    if events.events > 0 {
        out.write_str(" events=");
        write_u32(out, events.events);
        out.write_str(" event-poll-max-insns=");
        write_u64(out, clock.insns(events.poll_max));
    }
    // Event to the next pin write, mean/max: from idle, and overall.
    for (name, l) in [
        (" idle-event-poll-insns=", events.idle_to_poll),
        (" idle-event-latency-insns=", events.idle_to_write),
        (" event-latency-insns=", events.to_write),
    ] {
        if l.count > 0 {
            out.write_str(name);
            write_u64(out, clock.insns(l.mean()));
            out.write_str("/");
            write_u64(out, clock.insns(l.max));
        }
    }
    out.write_str("\n");
    passed
}

/// Writes a pin-timeline difference as TAP diagnostics.
fn report_pin_mismatch(tap: &mut Tap<Console>, m: &Mismatch) {
    let out = tap.sink_mut();
    out.write_str("#   pin writes differ from the host at write ");
    write_u32(out, m.index);
    out.write_str(": ");
    out.write_str(m.why.as_str());
    out.write_str("\n#     host: ");
    write_pin_write(out, m.expected);
    out.write_str("\n#     qemu: ");
    write_pin_write(out, m.got);
    if m.got.is_some() && m.why != MismatchKind::Write {
        out.write_str(" after ");
        write_u64(out, m.busy_us);
        out.write_str(" us of execution");
    }
    out.write_str("\n");
}

/// Writes an action the board took too late as TAP diagnostics.
fn report_late(tap: &mut Tap<Console>, l: &Late) {
    let out = tap.sink_mut();
    out.write_str("#   the board acted late: ");
    out.write_str(l.due.as_str());
    out.write_str(" due at ");
    write_u64(out, l.at_us);
    out.write_str(" us, ");
    write_u64(out, l.late_ns / 1_000);
    out.write_str(" us late (tolerance ");
    write_u64(out, timeline::TOLERANCE_US);
    out.write_str(" us)\n");
}

fn write_pin_write<S: Sink + ?Sized>(out: &mut S, w: Option<PinWrite>) {
    match w {
        Some(w) => {
            out.write_str("pin ");
            write_u32(out, u32::from(w.pin));
            out.write_str(if w.high { " high at " } else { " low at " });
            write_u64(out, w.t_us);
            out.write_str(" us");
        }
        None => out.write_str("<no more writes>"),
    }
}

fn write_status<S: Sink + ?Sized>(out: &mut S, status: i32) {
    match u32::try_from(status) {
        Ok(n) => write_u32(out, n),
        Err(_) => out.write_str("none (did not run)"),
    }
}

/// The program's GC interval log (ADR 0015 D9), in instructions of virtual
/// time since its start: `# gc-trace KEY span=T entries=N wrapped=0|1`,
/// then `# gc-interval KEY START END KIND` per collection. `xtask budgets`
/// turns them into `KEY-mmu-1m_min`; `xtask mmu` prints the curve.
fn report_gc_trace(
    tap: &mut Tap<Console>,
    key: &str,
    vm: &Vm,
    clock: InsnClock,
    span_counts: u64,
) {
    let Some(t) = vm.gc_trace() else { return };
    let out = tap.sink_mut();
    out.write_str("# gc-trace ");
    out.write_str(key);
    out.write_str(" span=");
    write_u64(out, clock.insns(span_counts));
    out.write_str(" entries=");
    write_u32(out, u32_of(t.len()));
    out.write_str(if t.wrapped { " wrapped=1\n" } else { " wrapped=0\n" });
    for e in t.iter() {
        out.write_str("# gc-interval ");
        out.write_str(key);
        out.write_str(" ");
        write_u64(out, clock.insns(u64::from(e.start)));
        out.write_str(" ");
        write_u64(out, clock.insns(u64::from(e.end)));
        out.write_str(" ");
        out.write_str(vm_core::GcKind::from_code(e.kind).map_or("?", |k| k.name()));
        out.write_str("\n");
    }
}

/// The incremental prototype's record (ADR 0015 D8), one line per
/// measured program, not a budget: `# inc KEY slice-max=INSNS
/// slice-max-kind=K start-max=INSNS cycles=N fallbacks=N steps=N
/// assists=N idle-steps=N alloc-max=BYTES headroom-min=BYTES
/// used-start-max=BYTES live-max=BYTES work-max=UNITS shades=N grey-max=N
/// rescan-blocks=N`.
#[cfg(feature = "incremental")]
fn report_inc(tap: &mut Tap<Console>, key: &str, vm: &Vm, clock: InsnClock) {
    let s = vm.heap.inc_stats();
    let t = vm.inc_times();
    let out = tap.sink_mut();
    out.write_str("# inc ");
    out.write_str(key);
    let mut kv = |k: &str, v: u64| {
        out.write_str(" ");
        out.write_str(k);
        out.write_str("=");
        write_u64(out, v);
    };
    kv("slice-max", clock.insns(t.slice_max_ticks.into()));
    kv("slice-max-kind", t.slice_max_kind.into());
    kv("start-max", clock.insns(t.start_max_ticks.into()));
    kv("cycles", s.cycles.into());
    kv("fallbacks", s.fallbacks.into());
    kv("steps", s.steps.into());
    kv("assists", t.assists.into());
    kv("idle-steps", t.idle_steps.into());
    kv("alloc-max", s.alloc_max as u64);
    kv("headroom-min", s.headroom_min as u64);
    kv("used-start-max", s.used_start_max as u64);
    kv("live-max", s.live_max as u64);
    kv("work-max", s.work_max);
    kv("shades", s.barrier_shades);
    kv("grey-max", s.grey_max as u64);
    kv("rescan-blocks", s.rescan_blocks);
    out.write_str("\n");
}

/// `# icount <key><suffix> <n>`: a `budgets.toml [qemu]` ratchet line.
fn icount(tap: &mut Tap<Console>, key: &str, suffix: &str, n: u64) {
    let out = tap.sink_mut();
    out.write_str("# icount ");
    out.write_str(key);
    out.write_str(suffix);
    out.write_str(" ");
    write_u64(out, n);
    out.write_str("\n");
}
