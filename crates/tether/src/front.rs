//! The compiler front end for a board: the host compiles, the board runs
//! (`docs/design.md`, "Tethered REPL").
//!
//! The board's VM provides its builtins (natives and types) plus the
//! prelude's exports; [`FrontEnd`] builds the same environment on the host
//! from a local bare VM and the prelude sources, so images compiled here
//! link on the board. [`FrontEnd::build_id`] and
//! [`FrontEnd::prelude_crc`] identify that environment; the board reports
//! its own in `HELLO`, and a mismatch is caught before anything runs.
//!
//! Compile-time code: once the board said `HELLO`
//! ([`set_board`](FrontEnd::set_board)), `constant` initialisers and the
//! values of `BEGIN`s in expressions are evaluated here, in the
//! compile-time VM of [`crate::ceval`], so the board gets the values (ADR
//! 0016 D8); a `BEGIN` in statement position, and code that needs the
//! program's globals or the session's earlier lines, still runs on the
//! board, in program order. [`compile_program`](FrontEnd::compile_program)
//! (before the handshake) evaluates nothing.

use compiler::{CompileOptions, Env, SymInfo, UnitKind};

use crate::ceval::{CompileVm, Printed, Target, Tethered};
use modules::{Loader, SearchConfig};
use parser::ParseContext;
use port_common::prelude::{self as blob, PreludeBlob};
use port_common::proto;
use vm_core::{Vm, VmConfig};

/// The front end.
pub struct FrontEnd {
    /// Builtins only (what the prelude is compiled against).
    base: Env,
    /// Builtins plus the prelude's exports.
    prelude_env: Env,
    /// The REPL session's environment (plus earlier lines' exports).
    env: Env,
    ctx: ParseContext,
    prelude: Vec<Vec<u8>>,
    build_id: u32,
    /// The prelude's name table for the blob (`bytecode::names`).
    prelude_names: Vec<u8>,
    repl_lines: u32,
    /// Modules `use`d by earlier REPL lines (every later line starts with
    /// them), and those of the line the board is loading.
    uses: Vec<String>,
    pending_uses: Vec<String>,
    /// `-I` module search directories (ADR 0013).
    include: Vec<std::path::PathBuf>,
    /// The REPL session's modules: the new modules of a line run first, as
    /// an image of their own ([`ReplStep::Modules`]), then the line.
    loader: Loader,
    /// What the compiler knew about the module globals of the line (or
    /// module image) the board is loading.
    pending_info: Vec<(String, SymInfo)>,
    /// A parsed line waiting for its modules' image to run
    /// ([`ReplStep::Modules`]).
    deferred: Option<(parser::CompUnit, String, CompileOptions)>,
    /// What the connected board's `HELLO` said its programs link against
    /// (`?abi`) and the chip of its registers (`?mmio`; ADR 0014 D7), set
    /// by [`set_board`](Self::set_board).
    abi: Option<bytecode::meta::Abi>,
    chip: Option<&'static str>,
    /// The compile-time VM (ADR 0016 D8), used once the board said
    /// `HELLO`.
    ceval: CompileVm,
    evaluate: bool,
    /// The largest image the board runs from RAM (`HELLO`; 0: unknown).
    max_ram_image: u32,
}

/// What a REPL input became.
pub enum ReplStep {
    /// The input is unfinished: read another line and feed the whole text
    /// again.
    Incomplete,
    /// Only whitespace or comments.
    Empty,
    /// A parse or compile error (print it; the input is dropped).
    Error(String),
    /// An image to run (name, bytes). Call [`FrontEnd::repl_loaded`] once
    /// the board has loaded it.
    Image(String, Vec<u8>),
    /// The modules the input's `use`s loaded, as an image of their own
    /// (name, bytes) to run before the line: Rakudo loads a module when
    /// its `use` compiles. Call [`FrontEnd::repl_modules_ran`] with how it
    /// went; it returns the line's step.
    Modules(String, Vec<u8>),
}

/// The bytecode image format this compiler writes.
pub const IMAGE_VERSION: u32 =
    ((bytecode::image::VERSION_MAJOR as u32) << 16) | bytecode::image::VERSION_MINOR as u32;

/// Rakudo-style compile error report (as `microraku` prints it).
pub fn sorry(name: &str, e: &compiler::CompileError) -> String {
    format!(
        "===SORRY!=== Error while compiling {name}\n{}\nat {name}:{}",
        e.message, e.line
    )
}

impl FrontEnd {
    /// Builds the environment: a bare VM for the builtins' names, then the
    /// prelude (from `MICRORAKU_PRELUDE_DIR` when set, else the embedded
    /// sources), compiled as the board's prelude is.
    pub fn new() -> Result<FrontEnd, String> {
        let mut vm = Vm::try_new(VmConfig {
            heap_bytes: 256 * 1024,
            gc_stress: false,
            root_capacity: 1024,
            builtin_names: Some(builtins::NAMES),
        })
        .map_err(|e| format!("microraku: {}", e.message()))?;
        builtins::install(&mut vm);
        let mut base = Env::new();
        for n in vm.global_names() {
            base.add(n);
        }
        let build_id = proto::build_id(vm.global_names());
        let mut env = base.clone();
        let mut prelude = Vec::new();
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
            let name = format!("prelude/{}", s.name);
            let opts = CompileOptions {
                source_name: name.clone(),
                kind: UnitKind::Library,
                ..Default::default()
            };
            let img =
                compiler::compile_str(&text, &env, &opts, None).map_err(|e| sorry(&name, &e))?;
            env.add_exports(&img);
            prelude.push(img);
        }
        // The names the prelude images define, as the board will slot
        // them (ADR 0014 D3): its VM reads them in place from the blob.
        let refs: Vec<&[u8]> = prelude.iter().map(|v| v.as_slice()).collect();
        let exports = vm
            .exports_after(&refs)
            .map_err(|e| format!("microraku: prelude: {}", e.render()))?;
        let pairs: Vec<(&str, u32)> = exports.iter().map(|(n, s)| (n.as_str(), *s)).collect();
        let prelude_names = bytecode::names::encode(&pairs);
        drop(vm);
        let ceval = CompileVm::new(&prelude);
        Ok(FrontEnd {
            base,
            prelude_env: env.clone(),
            env,
            ctx: ParseContext::new(),
            prelude,
            build_id,
            prelude_names,
            repl_lines: 0,
            uses: Vec::new(),
            pending_uses: Vec::new(),
            include: Vec::new(),
            loader: Loader::new(SearchConfig::for_program(None, Vec::new())),
            pending_info: Vec::new(),
            deferred: None,
            abi: None,
            chip: None,
            ceval,
            evaluate: false,
            max_ram_image: 0,
        })
    }

    /// Compiles for the board that said `hello`: program images record
    /// the board's build id and prelude CRC (`?abi`), and images with MMIO
    /// the board's chip (`?mmio`), when it reports one (ADR 0014 D7).
    pub fn set_board(&mut self, hello: &port_common::proto::Hello) {
        self.abi = Some(bytecode::meta::Abi {
            build_id: hello.build_id,
            prelude_crc: hello.prelude_crc,
        });
        self.chip = match hello.chip.as_str() {
            "" => None,
            "rp2350" => Some("rp2350"),
            "rp2040" => Some("rp2040"),
            "esp32c6" => Some("esp32c6"),
            "esp32c3" => Some("esp32c3"),
            "esp32s3" => Some("esp32s3"),
            // A chip this host does not know (a later board): kept for
            // the session (a few bytes, once per connection).
            other => Some(Box::leak(other.to_owned().into_boxed_str())),
        };
        // Compile-time code runs here for this board (ADR 0016 D8), unless
        // the answer could differ from the board's.
        self.ceval.set_target(&Target {
            board: hello.board.clone(),
            chip: hello.chip.clone(),
            prelude_differs: hello.prelude_crc != self.prelude_crc(),
            num32: false,
        });
        self.evaluate = true;
        self.max_ram_image = hello.max_ram_image;
    }

    /// What compile-time code printed during the compiles since the last
    /// call, with the front end's warnings: print it before running the
    /// image (it happened on the computer, at compile time).
    pub fn take_printed(&mut self) -> Vec<Printed> {
        self.ceval.take_printed()
    }

    /// Why constants of the compiles since the last call run on the board
    /// (`--disasm`, ADR 0016 D6).
    pub fn take_notes(&mut self) -> Vec<String> {
        self.ceval.take_notes()
    }

    /// True when a RAM image compiled with the evaluator is over the
    /// board's limit. Its constants may be why, whatever its version: a
    /// container table (format 1.3, ADR 0016 D2), or a folded scalar
    /// (`constant S = "x" x 20000` is a 20 KB string in a 1.2 image, where
    /// the board built it before M7).
    fn over_ram_limit(&self, image: &[u8]) -> bool {
        self.max_ram_image != 0 && image.len() > self.max_ram_image as usize
    }

    /// Picks between the `evaluated` image (over the RAM limit) and the one
    /// compiled with every constant left to the board: the latter when it
    /// is smaller, with a warning; otherwise the evaluated one, which the
    /// board refuses either way, with its compile's output.
    fn ram_fallback(
        &mut self,
        name: &str,
        evaluated: Vec<u8>,
        fallback: Result<Vec<u8>, String>,
        suggest_install: bool,
    ) -> Result<Vec<u8>, String> {
        match fallback {
            Ok(f) if f.len() < evaluated.len() => {
                self.ram_fallback_warning(name, evaluated.len(), suggest_install);
                Ok(f)
            }
            _ => Ok(evaluated),
        }
    }

    /// Says that `name`'s constants are computed on the board after all.
    fn ram_fallback_warning(&mut self, name: &str, size: usize, suggest_install: bool) {
        let mut m = format!(
            "microraku: warning: {name} with its constants evaluated is a {size}-byte image, more than the {} bytes the board runs from RAM: its constants are computed on the board instead",
            self.max_ram_image
        );
        if suggest_install {
            m.push_str(" (`--install` keeps them in flash)");
        }
        m.push('\n');
        // What the dropped compile printed happens on the board now.
        self.ceval.take_printed();
        self.ceval.take_notes();
        self.ceval.push_printed(Printed::Err(m.into_bytes()));
    }

    /// The VM build id the images are compiled for.
    pub fn build_id(&self) -> u32 {
        self.build_id
    }

    /// The prelude images, in load order.
    pub fn prelude_images(&self) -> &[Vec<u8>] {
        &self.prelude
    }

    /// The prelude blob to bake into the board's flash
    /// (`port_common::prelude`).
    pub fn prelude_blob(&self) -> Vec<u8> {
        let refs: Vec<&[u8]> = self.prelude.iter().map(|v| v.as_slice()).collect();
        blob::build_with_names(
            &refs,
            Some(&self.prelude_names),
            IMAGE_VERSION,
            self.build_id,
        )
    }

    /// The CRC the board reports for this prelude in `HELLO`.
    pub fn prelude_crc(&self) -> u32 {
        let b = self.prelude_blob();
        PreludeBlob::parse(&b).map(|p| p.crc).unwrap_or(0)
    }

    /// The builtins-only environment.
    pub fn base_env(&self) -> &Env {
        &self.base
    }

    /// Sets the `-I` module search directories (for programs and the
    /// REPL; the next [`repl_reset`](Self::repl_reset) applies them to the
    /// REPL).
    pub fn set_include(&mut self, dirs: Vec<std::path::PathBuf>) {
        self.include = dirs;
        self.loader = Loader::new(SearchConfig::for_program(None, self.include.clone()));
    }

    /// Compiles a program and the modules it uses into one image for the
    /// board (ADR 0013): `name` is the program's file (its directory
    /// starts the project root walk), or `-e`. Compile-time code is not
    /// evaluated (it runs on the board): a check before the handshake; see
    /// [`compile_for_board`](Self::compile_for_board).
    pub fn compile_program(&self, name: &str, src: &str) -> Result<Vec<u8>, String> {
        let opts = self.program_options(name);
        let cfg = self.search_config(name);
        modules::compile_program(cfg, name, src, &self.prelude_env, &opts, None).map(|l| l.image)
    }

    /// [`compile_program`](Self::compile_program) for the board that said
    /// `HELLO`, with its constants evaluated here (ADR 0016 D8). `ram`: the
    /// image runs from RAM (`--board FILE`, not `--install`); when its
    /// constant tables make it larger than the board's `max_ram_image`, it
    /// is compiled again with every constant left to the board, and a
    /// warning says so ([`take_printed`](Self::take_printed)).
    pub fn compile_for_board(&mut self, name: &str, src: &str, ram: bool) -> Result<Vec<u8>, String> {
        if !self.evaluate {
            return self.compile_program(name, src);
        }
        let opts = self.program_options(name);
        let cfg = self.search_config(name);
        let mut ev = Tethered {
            vm: &mut self.ceval,
            env: &self.prelude_env,
        };
        let image =
            modules::compile_program(cfg, name, src, &self.prelude_env, &opts, Some(&mut ev))
                .map(|l| l.image)?;
        if ram && self.over_ram_limit(&image) {
            let fallback = self.compile_program(name, src);
            return self.ram_fallback(name, image, fallback, true);
        }
        Ok(image)
    }

    fn program_options(&self, name: &str) -> CompileOptions {
        CompileOptions {
            source_name: String::from(name),
            kind: UnitKind::Program,
            abi: self.abi,
            chip: self.chip,
            ..Default::default()
        }
    }

    fn search_config(&self, name: &str) -> SearchConfig {
        let file = (name != "-e").then(|| std::path::Path::new(name));
        SearchConfig::for_program(file, self.include.clone())
    }

    /// Starts a new REPL session (the board starts a fresh VM).
    pub fn repl_reset(&mut self) {
        self.env = self.prelude_env.clone();
        self.ctx = ParseContext::new();
        self.repl_lines = 0;
        self.uses.clear();
        self.pending_uses.clear();
        self.loader = Loader::new(SearchConfig::for_program(None, self.include.clone()));
        self.pending_info.clear();
        self.deferred = None;
        // The computer's VM starts afresh too.
        self.ceval.reset();
    }

    /// Parses and compiles a REPL input (all lines typed so far for this
    /// statement, joined with newlines).
    pub fn repl_feed(&mut self, text: &str) -> ReplStep {
        let next = format!("<repl-{}>", self.repl_lines + 1);
        let unit = match self.loader.parse_repl(&mut self.ctx, &next, text) {
            modules::ReplStep::Incomplete => return ReplStep::Incomplete,
            modules::ReplStep::Error(e) => return ReplStep::Error(e),
            modules::ReplStep::Complete(u) => u,
        };
        if unit.stmts.is_empty() {
            self.loader.discard_pending();
            return ReplStep::Empty;
        }
        self.repl_lines += 1;
        let name = format!("<repl-{}>", self.repl_lines);
        let opts = CompileOptions {
            source_name: name.clone(),
            kind: UnitKind::Repl,
            imports: self.uses.clone(),
            chip: self.chip,
            ..Default::default()
        };
        self.pending_uses = compiler::used_modules(&unit);
        if !self.loader.pending().is_empty() {
            return match self.link(None, &name, &opts) {
                Ok(image) => {
                    self.deferred = Some((unit, name.clone(), opts));
                    ReplStep::Modules(name, image)
                }
                Err(e) => ReplStep::Error(e),
            };
        }
        match self.link(Some(&unit), &name, &opts) {
            Ok(image) => ReplStep::Image(name, image),
            Err(e) => ReplStep::Error(e),
        }
    }

    /// The board ran the image of [`ReplStep::Modules`]: `ok` if their
    /// mainlines finished. Then the line compiles against them; otherwise
    /// the session forgets them (their imports too) and a later `use`
    /// loads them again.
    pub fn repl_modules_ran(&mut self, image: &[u8], ok: bool) -> ReplStep {
        let Some((unit, name, opts)) = self.deferred.take() else {
            return ReplStep::Empty;
        };
        if !ok {
            self.loader.discard_pending();
            self.pending_info.clear();
            self.pending_uses.clear();
            return ReplStep::Empty;
        }
        self.env.add_repl_exports(image);
        self.loader.mark_linked();
        for (n, info) in core::mem::take(&mut self.pending_info) {
            self.env.add_info(&n, info);
        }
        match self.link(Some(&unit), &name, &opts) {
            Ok(image) => ReplStep::Image(name, image),
            Err(e) => ReplStep::Error(e),
        }
    }

    /// Links the loader's pending modules and `unit` (`None`: the modules
    /// alone); keeps what the compiler knew for [`repl_loaded`]. Its
    /// constants are evaluated here once the board said `HELLO`, unless
    /// that makes the image larger than the board runs from RAM (ADR 0016
    /// D8).
    ///
    /// [`repl_loaded`]: Self::repl_loaded
    fn link(
        &mut self,
        unit: Option<&parser::CompUnit>,
        name: &str,
        opts: &CompileOptions,
    ) -> Result<Vec<u8>, String> {
        let r = self.link_with(unit, name, opts, self.evaluate);
        match r {
            Ok(image) if self.evaluate && self.over_ram_limit(&image) => {
                let fallback = self.link_with(unit, name, opts, false);
                self.ram_fallback(name, image, fallback, false)
            }
            r => r,
        }
    }

    fn link_with(
        &mut self,
        unit: Option<&parser::CompUnit>,
        name: &str,
        opts: &CompileOptions,
        evaluate: bool,
    ) -> Result<Vec<u8>, String> {
        let env = self.env.clone();
        let loader = &mut self.loader;
        let ceval = &mut self.ceval;
        let prelude_env = &self.prelude_env;
        // A compiler bug must not end the session.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut ev = Tethered {
                vm: ceval,
                env: prelude_env,
            };
            let eval: Option<&mut dyn compiler::Evaluator> =
                if evaluate { Some(&mut ev) } else { None };
            loader.link(unit, &env, opts, eval)
        }));
        if r.is_err() {
            // The panic may have left the computer's VM mid-evaluation.
            self.ceval.reset();
        }
        match r {
            Ok(Ok(linked)) => {
                self.pending_info = linked.info;
                Ok(linked.image)
            }
            Ok(Err(e)) => {
                self.loader.discard_pending();
                self.deferred = None;
                Err(e)
            }
            Err(_) => {
                self.loader.discard_pending();
                self.deferred = None;
                Err(format!(
                    "===SORRY!=== internal compiler error in {name} (please report)"
                ))
            }
        }
    }

    /// The board loaded a REPL image: later lines see its definitions and
    /// the modules it `use`d.
    pub fn repl_loaded(&mut self, image: &[u8]) {
        self.env.add_repl_exports(image);
        self.loader.mark_linked();
        for (n, info) in core::mem::take(&mut self.pending_info) {
            self.env.add_info(&n, info);
        }
        for m in core::mem::take(&mut self.pending_uses) {
            if !self.uses.contains(&m) {
                self.uses.push(m);
            }
        }
    }

}
