//! The host port: a VM with the fake HAL, the prelude, the compiler as
//! front end, and the evaluator for compile-time code.

use std::io::{BufWriter, Write};
use std::sync::OnceLock;
use std::time::Instant;

use bytecode::Image;
use bytecode::image::ImageBuilder;
use compiler::{CompileError, CompileOptions, ConstVal, Env, EvalError, Evaluator, UnitKind};
use tether::ceval::const_of;
use vm_core::constw::Mirror;
use hal::{Events, Wake};
use hal_fake::{ConsoleMode, FakeConfig, FakeHal};
use vm_core::{BoardIdentity, PauseClock, Status, Value, Vm, VmConfig};

/// Command-line options.
pub struct Opts {
    pub heap: usize,
    /// Allowed Rust-heap growth while the program runs (see `rheap`).
    pub rust_heap_limit: Option<usize>,
    pub stats: bool,
    pub disasm: bool,
    /// `--print-allocs` (`Some(false)`) or `--print-allocs=all`
    /// (`Some(true)`): report where the program allocates and exit.
    pub print_allocs: Option<bool>,
    pub no_prelude: bool,
    pub gc_stress: bool,
    pub events: Option<String>,
    /// Capacity of the fake HAL's event queue (`--event-queue`).
    pub event_queue: Option<usize>,
    /// Print the fake HAL's pin write log to stderr at exit
    /// (`--trace-pins`).
    pub trace_pins: bool,
    /// Write the fake HAL's full trace to this file at exit (`--hal-trace`).
    pub hal_trace: Option<String>,
    pub program_args: Vec<String>,
    /// `-I DIR` module search directories, in order (ADR 0013).
    pub include: Vec<std::path::PathBuf>,
    /// `--chip NAME`: the chip `--compile` writes MMIO programs for
    /// (`?mmio`, ADR 0014 D7); `None`: chip-neutral.
    pub chip: Option<String>,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            heap: 400 * 1024,
            rust_heap_limit: None,
            stats: false,
            disasm: false,
            print_allocs: None,
            no_prelude: false,
            gc_stress: false,
            events: None,
            event_queue: None,
            trace_pins: false,
            hal_trace: None,
            program_args: Vec::new(),
            include: Vec::new(),
            chip: None,
        }
    }
}

fn clock_us() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}

/// Instructions per run slice (output is flushed between slices).
const SLICE: u32 = 200_000;

pub struct Host {
    pub vm: Vm,
    pub hal: FakeHal,
    pub env: Env,
    /// The environment of the bare VM (natives and builtin types), before
    /// the prelude: what `--compile-prelude` compiles against.
    base_env: Env,
    pub opts: Opts,
    out: BufWriter<std::io::Stdout>,
    /// Bytes written to the console so far (for the REPL).
    pub written: usize,
    /// `--repl-echo`: keep [`at_line_start`](Self::at_line_start) and
    /// start error reports on a fresh line, as the board's console does.
    pub track_line_start: bool,
    /// The last byte written to standard output ended a line.
    pub at_line_start: bool,
    /// Why constants of the last compile run at run time (ADR 0016 D6),
    /// for `--disasm`.
    pub notes: Vec<String>,
    /// Why the last evaluation's value could not be stored.
    unstorable: Option<String>,
}

/// The result of running code to completion.
pub enum Outcome {
    Done(Value),
    Died,
}

impl Host {
    pub fn new(opts: Opts) -> Result<Host, String> {
        let mut vm = Vm::try_new(VmConfig {
            heap_bytes: opts.heap,
            gc_stress: opts.gc_stress,
            root_capacity: 4096,
            builtin_names: Some(builtins::NAMES),
        })
        .map_err(|e| format!("microraku: {}", e.message()))?;
        vm.pause_clock = Some(PauseClock::micros(clock_us));
        // The simulated board (ADR 0014 D6): `Board::name()` is `sim`, its
        // chip the RP2350 whose registers `hal-fake` simulates.
        vm.board = &SIM_BOARD;
        builtins::install(&mut vm);
        // When measuring the Rust heap (`--stats`, `--rust-heap-limit`) the
        // console goes straight to stdout, as on a board (a capture buffer
        // would count as VM memory).
        let measuring = opts.stats || opts.rust_heap_limit.is_some();
        if opts.stats {
            // `--stats` reports the longest allocation off the free lists
            // and its sweep work (ADR 0015 D9): the heap times them.
            vm.heap.set_alloc_clock(Some(clock_us));
        }
        let mut hal = FakeHal::with_config(FakeConfig {
            console: if measuring {
                ConsoleMode::Stdout
            } else {
                ConsoleMode::Capture
            },
            trace: opts.hal_trace.is_some(),
            queue_capacity: opts
                .event_queue
                .unwrap_or(FakeConfig::default().queue_capacity),
            ..FakeConfig::default()
        });
        if let Some(ev) = &opts.events {
            hal.load_script_file(ev)
                .map_err(|e| format!("microraku: bad event script {ev}: {e}"))?;
        }
        let mut env = Env::new();
        for n in vm.global_names() {
            env.add(n);
        }
        let mut host = Host {
            vm,
            hal,
            base_env: env.clone(),
            env,
            opts,
            out: BufWriter::new(std::io::stdout()),
            written: 0,
            track_line_start: false,
            at_line_start: true,
            notes: Vec::new(),
            unstorable: None,
        };
        if !host.opts.no_prelude {
            host.load_prelude()?;
        }
        Ok(host)
    }

    /// Prelude sources: from `MICRORAKU_PRELUDE_DIR` when set, else the
    /// embedded copies.
    fn prelude_sources() -> Result<Vec<(String, String)>, String> {
        let mut v = Vec::new();
        let dir = std::env::var("MICRORAKU_PRELUDE_DIR").ok();
        for s in prelude::SOURCES {
            let text = match &dir {
                Some(d) => {
                    let p = std::path::Path::new(d).join(s.name);
                    std::fs::read_to_string(&p).map_err(|e| {
                        format!("microraku: cannot read prelude {}: {e}", p.display())
                    })?
                }
                None => String::from(s.text),
            };
            v.push((format!("prelude/{}", s.name), text));
        }
        Ok(v)
    }

    /// Compiles the prelude (library units, in order).
    pub fn compile_prelude(&mut self) -> Result<Vec<Vec<u8>>, String> {
        let mut images = Vec::new();
        for (name, text) in Self::prelude_sources()? {
            let opts = CompileOptions {
                source_name: name.clone(),
                kind: UnitKind::Library,
                ..Default::default()
            };
            let img = compiler::compile_str(&text, &self.env, &opts, None)
                .map_err(|e| sorry(&name, &e))?;
            // Later prelude files see the exports of earlier ones.
            self.env.add_exports(&img);
            images.push(img);
        }
        Ok(images)
    }

    fn load_prelude(&mut self) -> Result<(), String> {
        let saved = self.env.clone();
        let images = self.compile_prelude()?;
        self.env = saved;
        for img in images {
            self.load_and_run(img, "prelude")
                .map_err(|_| String::from("microraku: the prelude failed to initialise"))?;
        }
        // End of boot (ADR 0015 D7): what the prelude left live is sealed
        // before the program (and the modules it links) starts.
        let _ = self.vm.seal_boot();
        self.after_seal();
        Ok(())
    }

    /// Loads an image (leaked: images live as long as the VM) and runs its
    /// main code.
    fn load_and_run(&mut self, img: Vec<u8>, what: &str) -> Result<Value, ()> {
        let bytes: &'static [u8] = Box::leak(img.into_boxed_slice());
        if what != "prelude" {
            // The program starts: measure the Rust heap from here,
            // including what verifying and linking its image takes (on a
            // board an installed image stays in flash, but the verifier's
            // and loader's tables are on the Rust heap).
            crate::rheap::mark_baseline();
            if let Some(l) = self.opts.rust_heap_limit {
                crate::rheap::set_limit(l);
            }
        }
        let idx = match self.vm.load_image(bytes) {
            Ok(i) => i,
            Err(e) => {
                // A precompiled image that fails to link says what it was
                // compiled for and what this microraku has (ADR 0014 D7);
                // worked out only then (it compiles the prelude once more).
                let ours = match &e {
                    vm_core::LoadError::Unresolved(_, Some(_)) => host_abi().ok(),
                    _ => None,
                };
                let msg = match &e {
                    // The host is no board: it simulates one's registers.
                    vm_core::LoadError::WrongChip(image, chip) => format!(
                        "this program uses the registers of the {image} (compiled for it); \
                         this microraku simulates the {chip}'s"
                    ),
                    _ => e.render_for(ours, "this microraku"),
                };
                eprintln!("microraku: cannot load {what}: {msg}");
                return Err(());
            }
        };
        self.env.add_exports(bytes);
        if let Err(m) = self.vm.start_main(idx) {
            eprintln!("microraku: {m}");
            return Err(());
        }
        match self.run_to_end() {
            Outcome::Done(v) => Ok(v),
            Outcome::Died => Err(()),
        }
    }

    /// Every coroutine is parked (`Status::NeedsEvent`): wait on the HAL
    /// for the next timer or event. The fake HAL's clock is virtual, so
    /// this never sleeps for real. `false` when nothing can ever wake the
    /// program (the VM is reset and a message printed).
    fn wait_for_event(&mut self) -> bool {
        // Idle-time GC work first (ADR 0015 D5); it may make a task
        // runnable, and then there is nothing to wait for.
        if self.vm.idle(&mut self.hal) {
            return true;
        }
        match self.hal.wait_for_event(self.vm.next_deadline()) {
            Wake::Exhausted => {
                self.flush();
                eprintln!(
                    "microraku: deadlock: every task is waiting and no timer or event can wake one"
                );
                self.vm.reset();
                false
            }
            _ => true,
        }
    }

    /// Runs until the started code finishes; reports uncaught exceptions.
    pub fn run_to_end(&mut self) -> Outcome {
        loop {
            let st = self.vm.run(&mut self.hal, SLICE);
            self.drain();
            match st {
                Status::Yielded => continue,
                Status::Done(v) => return Outcome::Done(v),
                Status::NeedsEvent => {
                    if !self.wait_for_event() {
                        return Outcome::Died;
                    }
                }
                Status::Error(e) => {
                    if self.vm.exit_code.is_some() {
                        return Outcome::Died;
                    }
                    self.report_exception(e);
                    return Outcome::Died;
                }
            }
        }
    }

    /// Writes captured console output and the VM's stderr buffer.
    pub fn drain(&mut self) {
        let out = self.hal.take_console_output();
        if let Some(&last) = out.last() {
            self.written += out.len();
            self.at_line_start = last == b'\n';
            let _ = self.out.write_all(&out);
        }
        let err = self.vm.take_stderr();
        if !err.is_empty() {
            let _ = self.out.flush();
            let _ = std::io::stdout().flush();
            let _ = std::io::stderr().write_all(&err);
        }
    }

    pub fn flush(&mut self) {
        self.drain();
        let _ = self.out.flush();
    }

    /// With [`track_line_start`](Self::track_line_start): ends a line that
    /// output left open (before a prompt or an error report), as the
    /// board's console does.
    pub fn end_line(&mut self) {
        if self.track_line_start && !self.at_line_start {
            let _ = self.out.write_all(b"\n");
            let _ = self.out.flush();
            self.at_line_start = true;
        }
    }

    /// The `.gist` of a REPL line's value, calling a `gist` written in
    /// Raku through the VM when the value needs one (a class's own
    /// `gist`, a `Pin`). `None` when that call fails.
    pub fn gist(&mut self, v: Value) -> Option<String> {
        let root = self.vm.heap.save();
        self.vm.heap.push(v.0);
        let r = match self.vm.start_gist(v) {
            Ok(Some(text)) => Some(text),
            Ok(None) => loop {
                match self.vm.run(&mut self.hal, SLICE) {
                    Status::Yielded => continue,
                    Status::NeedsEvent => {
                        if !self.wait_for_event() {
                            break None;
                        }
                    }
                    Status::Done(s) => break Some(self.vm.plain_str(s)),
                    Status::Error(_) => {
                        self.vm.reset();
                        break None;
                    }
                }
            },
            Err(_) => None,
        };
        self.vm.heap.restore(root);
        r
    }

    /// Writes what `--trace-pins` and `--hal-trace` asked for: the pin
    /// write log on stderr (`<µs> pin.set pin=<n> level=<0|1>`, virtual
    /// time, as in the fake HAL's trace) and the full trace to a file.
    pub fn write_hal_traces(&mut self) -> Result<(), String> {
        if self.opts.trace_pins {
            let mut s = String::new();
            for w in self.hal.pin_writes() {
                s.push_str(&format!(
                    "{} pin.set pin={} level={}\n",
                    w.t_us, w.pin, w.high as u8
                ));
            }
            let _ = std::io::stderr().write_all(s.as_bytes());
        }
        if let Some(path) = &self.opts.hal_trace {
            std::fs::write(path, self.hal.trace_text())
                .map_err(|e| format!("microraku: cannot write {path}: {e}"))?;
        }
        Ok(())
    }

    /// The message of an exception, calling a user `message` method if the
    /// class defines one.
    pub fn exception_message(&mut self, e: Value) -> String {
        let cls = self.vm.class_of(e);
        if let Some(m) = self.vm.find_method(cls, b"message") {
            if self.vm.kind_of(m) != vm_core::object::kind::NATIVE {
                let root = self.vm.heap.save();
                self.vm.heap.push(e.0);
                let ok = self.vm.start_call(m, &[e]).is_ok();
                let r = if ok {
                    loop {
                        match self.vm.run(&mut self.hal, SLICE) {
                            Status::Yielded => continue,
                            Status::NeedsEvent => {
                                if !self.wait_for_event() {
                                    break None;
                                }
                            }
                            Status::Done(v) => break Some(self.vm.plain_str(v)),
                            Status::Error(_) => break None,
                        }
                    }
                } else {
                    None
                };
                self.vm.heap.restore(root);
                if let Some(s) = r {
                    return s;
                }
            }
        }
        self.vm.builtin_message(e)
    }

    fn report_exception(&mut self, e: Value) {
        let trace: Vec<(Value, u32)> = self.vm.last_trace().to_vec();
        let mut msg = self.exception_message(e);
        self.flush();
        self.end_line();
        if !msg.ends_with('\n') {
            msg.push('\n');
        }
        let mut last = String::new();
        let mut repeats = 0;
        for (callable, pc) in trace {
            if let Some((line, name, src)) = self.vm.trace_info(callable, pc) {
                let file = src.unwrap_or("<unknown>");
                if file.starts_with("prelude/") {
                    continue;
                }
                let l = match name {
                    Some(n) => format!("  in sub {n} at {file} line {line}\n"),
                    None => format!("  in block <unit> at {file} line {line}\n"),
                };
                if l == last {
                    repeats += 1;
                    continue;
                }
                if repeats > 0 {
                    msg.push_str(&format!("  ... (repeated {repeats} more times)\n"));
                    repeats = 0;
                }
                msg.push_str(&l);
                last = l;
            }
        }
        if repeats > 0 {
            msg.push_str(&format!("  ... (repeated {repeats} more times)\n"));
        }
        let _ = std::io::stderr().write_all(msg.as_bytes());
        self.vm.reset();
    }

    /// Where modules are searched for a program (`name` is its file, or
    /// `-e`): `use lib`, `-I`, the project's `lib/`, `microraku.lock`.
    pub fn search_config(&self, name: Option<&str>) -> modules::SearchConfig {
        let file = name.filter(|n| *n != "-e").map(std::path::Path::new);
        modules::SearchConfig::for_program(file, self.opts.include.clone())
    }

    /// Compiles a program and the modules it uses into one image (with the
    /// evaluator for BEGIN/constant).
    pub fn compile(&mut self, name: &str, src: &str, kind: UnitKind) -> Result<Vec<u8>, String> {
        let opts = CompileOptions {
            source_name: String::from(name),
            kind,
            ..Default::default()
        };
        self.compile_with(name, src, &opts)
    }

    /// [`compile`](Self::compile) with the given options.
    fn compile_with(
        &mut self,
        name: &str,
        src: &str,
        opts: &CompileOptions,
    ) -> Result<Vec<u8>, String> {
        // The image-object stress mode (ADR 0016 D10): literal Lists, Pairs
        // and Maps become image constants.
        let stress;
        let opts = if image_lists_mode() && !opts.image_lists {
            stress = CompileOptions {
                image_lists: true,
                ..opts.clone()
            };
            &stress
        } else {
            opts
        };
        let env = self.env.clone();
        let cfg = self.search_config(Some(name));
        self.notes.clear();
        let mut ev = HostEval { host: self };
        modules::compile_program(cfg, name, src, &env, opts, Some(&mut ev)).map(|l| l.image)
    }

    /// Compiles a parsed REPL line with the modules it loaded (not linked
    /// yet) into one image, with the evaluator, so its `BEGIN` blocks and
    /// constants run at compile time as in a program.
    pub fn compile_line(
        &mut self,
        loader: &mut modules::Loader,
        unit: &parser::CompUnit,
        opts: &CompileOptions,
    ) -> Result<compiler::Linked, String> {
        let env = self.env.clone();
        let mut ev = HostEval { host: self };
        loader.link(Some(unit), &env, opts, Some(&mut ev))
    }

    /// The modules a REPL line loaded, as an image of their own (a module
    /// bundle: their inits, no program).
    pub fn compile_modules(
        &mut self,
        loader: &mut modules::Loader,
        opts: &CompileOptions,
    ) -> Result<compiler::Linked, String> {
        let env = self.env.clone();
        let mut ev = HostEval { host: self };
        loader.link(None, &env, opts, Some(&mut ev))
    }

    pub fn run_source(&mut self, name: &str, src: &str) -> u8 {
        let img = match self.compile(name, src, UnitKind::Program) {
            Ok(i) => i,
            Err(m) => {
                self.flush();
                eprintln!("{m}");
                return 1;
            }
        };
        if self.opts.disasm {
            for n in &self.notes {
                eprintln!("; {n}");
            }
            if let Ok(view) = Image::from_bytes(&img) {
                eprint!("{}", bytecode::disasm::disassemble(&view));
            }
        }
        if let Some(all) = self.opts.print_allocs {
            return match crate::allocs::report(&img, name, all) {
                Ok(r) => {
                    print!("{r}");
                    0
                }
                Err(m) => {
                    eprintln!("{m}");
                    1
                }
            };
        }
        let code = self.run_image(img, name);
        self.finish(code)
    }

    /// Program end: runs the `END` phasers (last registered first), also
    /// after `exit` or an uncaught exception, and returns the exit code: an
    /// explicit `exit` of the program wins, else one from an `END` phaser
    /// (Test reports failures that way), else `code`.
    pub fn finish(&mut self, code: u8) -> u8 {
        let prior = self.vm.exit_code.take();
        while let Some(b) = self.vm.take_end_phaser() {
            self.vm.reset();
            if self.vm.start_call(b, &[]).is_ok() {
                let _ = self.run_to_end();
            }
        }
        self.flush();
        let from_end = self.vm.exit_code;
        self.vm.exit_code = prior.or(from_end);
        match self.vm.exit_code {
            Some(c) => c.clamp(0, 255) as u8,
            None => code,
        }
    }

    fn run_image(&mut self, img: Vec<u8>, what: &str) -> u8 {
        let r = self.load_and_run(img, what);
        self.flush();
        if let Some(c) = self.vm.exit_code {
            return c.clamp(0, 255) as u8;
        }
        match r {
            Ok(_) => 0,
            Err(()) => 1,
        }
    }

    pub fn compile_to_file(&mut self, file: &str, out: &str) -> u8 {
        let src = match std::fs::read_to_string(file) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("microraku: cannot read {file}: {e}");
                return 2;
            }
        };
        // An image file outlives this process: it records what it was
        // compiled against (`?abi`) and, with `--chip`, the chip of its
        // registers (`?mmio`; ADR 0014 D7).
        let abi = match host_abi() {
            Ok(a) => a,
            Err(m) => {
                eprintln!("{m}");
                return 1;
            }
        };
        let opts = CompileOptions {
            source_name: String::from(file),
            kind: UnitKind::Program,
            abi: Some(abi),
            chip: self
                .opts
                .chip
                .clone()
                .map(|c| &*Box::leak(c.into_boxed_str())),
            ..Default::default()
        };
        match self.compile_with(file, &src, &opts) {
            Ok(img) => write_file(out, &img),
            Err(m) => {
                eprintln!("{m}");
                1
            }
        }
    }

    pub fn compile_prelude_to_file(&mut self, out: &str) -> u8 {
        // Compile against the bare VM environment (natives and types only):
        // the prelude's own classes must be declared, not augmented.
        let env = self.base_env.clone();
        let saved = std::mem::replace(&mut self.env, env);
        let r = self.compile_prelude();
        self.env = saved;
        match r {
            Ok(images) => write_file(out, &images.concat()),
            Err(m) => {
                eprintln!("{m}");
                1
            }
        }
    }

    /// Runs precompiled images (each file may hold several, concatenated).
    pub fn run_image_files(&mut self, files: &[String]) -> u8 {
        for (i, f) in files.iter().enumerate() {
            let bytes = match std::fs::read(f) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("microraku: cannot read {f}: {e}");
                    return 2;
                }
            };
            for img in split_bundle(&bytes) {
                let code = self.run_image(img, f);
                if code != 0 {
                    return self.finish(code);
                }
            }
            if i + 1 < files.len() {
                // The files before the last are boot (`--no-prelude
                // --run-image prelude.mrbc --run-image FILE.mrbc`, as
                // tools/run-qemu mirrors the tier-1 suite): sealed before
                // the next one runs (ADR 0015 D7).
                let _ = self.vm.seal_boot();
                self.after_seal();
            }
        }
        self.finish(0)
    }

    /// After the seal: the incremental prototype (ADR 0015 D8; built with
    /// the `incremental` feature) runs when `MICRORAKU_GC_INCREMENTAL=1`.
    fn after_seal(&mut self) {
        #[cfg(feature = "incremental")]
        if std::env::var("MICRORAKU_GC_INCREMENTAL").is_ok_and(|v| v == "1") {
            self.vm.set_gc_incremental(true);
        }
    }

    pub fn print_stats(&self) {
        #[cfg(feature = "incremental")]
        {
            let i = self.vm.heap.inc_stats();
            let t = self.vm.inc_times();
            eprintln!(
                "{{\"inc_cycles\": {}, \"inc_fallbacks\": {}, \"inc_steps\": {}, \"inc_alloc_max\": {}, \"inc_headroom_min\": {}, \"inc_live_max\": {}, \"inc_work_max\": {}, \"inc_barrier_shades\": {}, \"inc_slice_max_us\": {}, \"inc_starts\": {}, \"inc_assists\": {}, \"inc_idle_steps\": {}}}",
                i.cycles,
                i.fallbacks,
                i.steps,
                i.alloc_max,
                i.headroom_min,
                i.live_max,
                i.work_max,
                i.barrier_shades,
                self.vm.ticks_to_us(t.slice_max_ticks.into()),
                t.starts,
                t.assists,
                t.idle_steps
            );
        }
        let s = self.vm.stats();
        let us = |t| self.vm.ticks_to_us(t);
        // ADR 0015 D9: the phases (mark: roots and drain; then the
        // overflow rescan; the sweep) of the longest pause, the longest mark
        // and sweep, and net allocation (claimed minus released eagerly).
        let g = self.vm.gc_times();
        let h = self.vm.heap.stats();
        let w = g.worst;
        eprintln!(
            "{{\"peak_bytes\": {}, \"used_bytes\": {}, \"capacity\": {}, \"allocs\": {}, \"collections\": {}, \"max_pause_us\": {}, \"gc_max_mark_us\": {}, \"gc_max_sweep_us\": {}, \"gc_worst_mark_us\": {}, \"gc_worst_rescan_us\": {}, \"gc_worst_sweep_us\": {}, \"gc_worst_overflows\": {}, \"gc_worst_rescan_blocks\": {}, \"bytes_claimed\": {}, \"bytes_released_eager\": {}, \"alloc_search_words_max\": {}, \"alloc_sweep_blocks_max\": {}, \"alloc_max_us\": {}, \"alloc_sweep_max_us\": {}, \"gc_idle_runs\": {}, \"gc_idle_overruns\": {}, \"gc_idle_sweeps\": {}, \"rust_heap_peak_bytes\": {}}}",
            s.peak_bytes,
            s.used_bytes,
            s.capacity,
            s.allocs,
            s.collections,
            s.max_pause_us,
            us(g.max_mark_ticks.into()),
            us(g.max_sweep_ticks.into()),
            us(w.mark_ticks.into()),
            us(w.rescan_ticks.into()),
            us(w.sweep_ticks.into()),
            w.overflows,
            w.rescan_blocks,
            h.bytes_claimed,
            h.bytes_released_eager,
            h.alloc_search_words_max,
            h.alloc_sweep_blocks_max,
            us(h.alloc_max_ticks.into()),
            us(h.alloc_sweep_max_ticks.into()),
            self.vm.gc_idle().runs,
            self.vm.gc_idle().overruns,
            self.vm.gc_idle().sweep_chunks,
            crate::rheap::peak_above_baseline()
        );
    }
}

/// The simulated board (ADR 0014 D6).
static SIM_BOARD: BoardIdentity = BoardIdentity {
    name: hal_fake::BOARD_NAME,
    chip: hal_fake::BOARD_CHIP,
    pin: hal_fake::pin_named,
};

/// What this microraku's images are compiled against (`?abi`, ADR 0014
/// D7): the VM build id and the CRC of the prelude blob that a board
/// built from this checkout holds (what its `HELLO` reports).
pub fn host_abi() -> Result<bytecode::meta::Abi, String> {
    let front = tether::FrontEnd::new()?;
    Ok(bytecode::meta::Abi {
        build_id: front.build_id(),
        prelude_crc: front.prelude_crc(),
    })
}

fn write_file(path: &str, bytes: &[u8]) -> u8 {
    match std::fs::write(path, bytes) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("microraku: cannot write {path}: {e}");
            2
        }
    }
}

/// Splits concatenated images by their header length field.
pub fn split_bundle(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut off = 0;
    while off + bytecode::image::HEADER_BYTES <= bytes.len() {
        let len = bytecode::image::word_at(bytes, off + bytecode::image::hdr::LENGTH * 4) as usize;
        if len < bytecode::image::HEADER_BYTES || off + len > bytes.len() {
            // Let the verifier report the problem.
            out.push(bytes[off..].to_vec());
            return out;
        }
        out.push(bytes[off..off + len].to_vec());
        off += len;
    }
    if off < bytes.len() {
        out.push(bytes[off..].to_vec());
    }
    out
}

/// Rakudo-style compile error report.
pub fn sorry(name: &str, e: &CompileError) -> String {
    format!(
        "===SORRY!=== Error while compiling {name}\n{}\nat {name}:{}",
        e.message, e.line
    )
}

/// The VM as the compiler's evaluator.
struct HostEval<'h> {
    host: &'h mut Host,
}

impl Evaluator for HostEval<'_> {
    fn eval(
        &mut self,
        image: Vec<u8>,
        out: &mut ImageBuilder,
        mirror: &[(u32, u32)],
    ) -> Result<ConstVal, EvalError> {
        // Compile-time code never reaches MMIO or any device: a register
        // value or a pin read here would be baked into the program (ADR
        // 0011, ADR 0016 D6). `Board::chip()` and `name()` answer for the
        // target (`--compile --chip`), else the simulated board.
        self.host.hal.set_mmio_enabled(false);
        self.host.vm.compile_time = true;
        let board = self.host.vm.board;
        self.host.vm.board = target_board(self.host.opts.chip.as_deref());
        self.host.unstorable = None;
        let r = self.eval_inner(image, out, mirror);
        self.host.vm.board = board;
        self.host.vm.compile_time = false;
        self.host.hal.set_mmio_enabled(true);
        r
    }

    fn unstorable(&mut self) -> Option<String> {
        self.host.unstorable.take()
    }

    fn note(&mut self, note: &str) {
        self.host.notes.push(String::from(note));
    }
}

/// The board compile-time code sees (ADR 0016 D6): a chip named by
/// `--compile --chip` (no board name, no named pins: devices are refused
/// anyway), else the simulated board.
fn target_board(chip: Option<&str>) -> &'static BoardIdentity {
    use std::sync::OnceLock;
    static TARGETS: OnceLock<Vec<BoardIdentity>> = OnceLock::new();
    fn no_pin(_: &str) -> Option<hal::PinId> {
        None
    }
    let Some(chip) = chip.filter(|c| *c != SIM_BOARD.chip) else {
        return &SIM_BOARD;
    };
    let targets = TARGETS.get_or_init(|| {
        rp2_logic::chip::Chip::ALL
            .iter()
            .map(|c| BoardIdentity {
                name: "",
                chip: c.name(),
                pin: no_pin,
            })
            .collect()
    });
    targets.iter().find(|t| t.chip == chip).unwrap_or(&SIM_BOARD)
}

impl HostEval<'_> {
    fn eval_inner(
        &mut self,
        image: Vec<u8>,
        out: &mut ImageBuilder,
        mirror: &[(u32, u32)],
    ) -> Result<ConstVal, EvalError> {
        let h = &mut *self.host;
        let bytes: &'static [u8] = Box::leak(image.into_boxed_slice());
        let idx = h
            .vm
            .load_image(bytes)
            .map_err(|e| EvalError::Unavailable(e.render()))?;
        h.vm.start_main(idx).map_err(EvalError::Died)?;
        loop {
            let st = h.vm.run(&mut h.hal, SLICE);
            h.drain();
            match st {
                Status::Yielded => continue,
                Status::NeedsEvent => {
                    if !h.wait_for_event() {
                        return Err(EvalError::Died(String::from(
                            "deadlock in compile-time code",
                        )));
                    }
                }
                Status::Done(v) => {
                    let mirror = Mirror { image: idx, map: mirror };
                    return match const_of(&h.vm, v, out, mirror) {
                        Ok(Err(why)) => {
                            h.unstorable = Some(why);
                            Ok(ConstVal::Runtime)
                        }
                        Ok(Ok(c)) => Ok(c),
                        Err(m) => Err(EvalError::Died(m)),
                    };
                }
                Status::Error(e) => {
                    let m = h.exception_message(e);
                    h.vm.reset();
                    return Err(EvalError::Died(m));
                }
            }
        }
    }
}

/// `MICRORAKU_IMAGE_LISTS=1`: compile programs in the image-object stress
/// mode (ADR 0016 D10, `CompileOptions::image_lists`).
fn image_lists_mode() -> bool {
    std::env::var("MICRORAKU_IMAGE_LISTS").is_ok_and(|v| v == "1")
}
