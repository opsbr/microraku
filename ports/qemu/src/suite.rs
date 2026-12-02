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
//! 4. compares its standard output (streamed through [`QemuHal`]) and exit
//!    status with the host's, and reports one TAP test plus metrics.
//!
//! Images are never copied: `Vm::load_image` verifies each one
//! (`bytecode::Image::from_bytes`) and executes it in place from the
//! partition, as the RP2350 executes images from XIP flash. The
//! [`check_suite`] test verifies every image up front and checks that it
//! lies inside the partition.

use alloc::string::String;
use alloc::vec::Vec;

use bytecode::image::{hdr, word_at, HEADER_BYTES};
use port_common::expect::{utf8_prefix, Verdict};
use port_common::suite::{Entry, Kind, Suite, SuiteError, FLAG_ECHO, FLAG_ICOUNT};
use port_common::tap::{write_u32, write_u64, CommentLines, Sink, Tap};
use vm_core::{Status, Vm};

use crate::console::Console;
use crate::cycles::{self, InsnClock};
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

/// Runs the started code to completion, forwarding standard error between
/// slices.
fn run_to_end(vm: &mut Vm, hal: &mut QemuHal<'_>, err: &mut ErrSink) -> Status {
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
            // No scheduler yet (`react`): keep going, as the host does.
            Status::Yielded | Status::NeedsEvent => continue,
            done => return done,
        }
    }
}

/// Loads the images of `bundle` in order and runs the main code of each to
/// completion, stopping at the first that does not finish normally (as
/// `microraku --run-image` does). Returns the last status.
fn run_images(
    vm: &mut Vm,
    bundle: &'static [u8],
    hal: &mut QemuHal<'_>,
    err: &mut ErrSink,
) -> Result<Status, String> {
    let mut status = Status::Done(vm_core::Value::NIL);
    for image in split_bundle(bundle) {
        let idx = vm.load_image(image?).map_err(|e| e.render())?;
        vm.start_main(idx)?;
        status = run_to_end(vm, hal, err);
        if !matches!(status, Status::Done(_)) {
            break;
        }
    }
    Ok(status)
}

/// Opens a VM and runs the prelude in it.
fn boot(prelude: &Entry<'static>, err: &mut ErrSink) -> Result<Session, String> {
    let mut session = Session::open().ok_or_else(|| String::from("GC heap still in use"))?;
    // The prelude prints nothing: any output is a difference.
    let mut hal = QemuHal::new(b"", false);
    if !matches!(
        run_images(&mut session, prelude.image, &mut hal, err)?,
        Status::Done(_)
    ) {
        return Err(String::from("the prelude failed to initialise"));
    }
    if !hal.check().on_track() {
        return Err(String::from("the prelude wrote to standard output"));
    }
    Ok(session)
}

/// Exit status of a finished program, as `microraku` computes it: `exit(n)`
/// wins, else 0 on success and 1 on an uncaught exception.
fn exit_status(vm: &Vm, status: &Status) -> i32 {
    if let Some(code) = vm.exit_code {
        return code.clamp(0, 255);
    }
    match status {
        Status::Done(_) => 0,
        _ => 1,
    }
}

/// Per-run measurements reported after each program.
struct Measured {
    insns: u64,
    heap_peak: u32,
    collections: u32,
    gc_max_pause_insns: u64,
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
    let (booted, boot_cycles) = cycles::measure(|| boot(&prelude, &mut err));
    match booted {
        Ok(session) => {
            let boot_insns = clock.insns(boot_cycles);
            icount(tap, "vm-boot", boot_insns);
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
    let mut session = match boot(prelude, &mut err) {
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
    let mut hal = QemuHal::new(entry.expect, echo);
    let (outcome, run_cycles) =
        cycles::measure(|| run_images(&mut session, entry.image, &mut hal, &mut err));
    let ended_with_newline = hal.finish_echo();
    let status = match &outcome {
        Ok(status) => {
            if let Status::Error(e) = status {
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
            exit_status(&session, status)
        }
        Err(_) => -1,
    };
    err.finish();
    let stats = session.stats();
    let measured = Measured {
        insns: clock.insns(run_cycles),
        heap_peak: u32_of(stats.peak_bytes),
        collections: stats.collections,
        gc_max_pause_insns: clock.us_to_insns(u64::from(stats.max_pause_us)),
    };
    let pin_writes = hal.pins.writes();

    let same_output = matches!(hal.check().verdict(), Verdict::Same);
    let passed = outcome.is_ok() && same_output && status == entry.exit_status;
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

    if entry.has(FLAG_ICOUNT) {
        icount(tap, entry.key, measured.insns);
    }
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
    if pin_writes > 0 {
        out.write_str(" pin-writes=");
        write_u32(out, pin_writes);
    }
    out.write_str("\n");
    passed
}

fn write_status<S: Sink + ?Sized>(out: &mut S, status: i32) {
    match u32::try_from(status) {
        Ok(n) => write_u32(out, n),
        Err(_) => out.write_str("none (did not run)"),
    }
}

/// `# icount <key> <n>`: the `budgets.toml [qemu]` ratchet line.
fn icount(tap: &mut Tap<Console>, key: &str, n: u64) {
    let out = tap.sink_mut();
    out.write_str("# icount ");
    out.write_str(key);
    out.write_str(" ");
    write_u64(out, n);
    out.write_str("\n");
}
