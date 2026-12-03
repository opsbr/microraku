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
//! Compile-time code (`BEGIN`, non-foldable `constant`) is not evaluated on
//! the host: without an evaluator the compiler leaves it to run time, in
//! program order, on the board (the program's own globals and pins are
//! there, not here).

use compiler::{CompileOptions, Env, SymInfo, UnitKind};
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
            // A chip this host does not know (a later board): kept for
            // the session (a few bytes, once per connection).
            other => Some(Box::leak(other.to_owned().into_boxed_str())),
        };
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
    /// starts the project root walk), or `-e`.
    pub fn compile_program(&self, name: &str, src: &str) -> Result<Vec<u8>, String> {
        let opts = CompileOptions {
            source_name: String::from(name),
            kind: UnitKind::Program,
            abi: self.abi,
            chip: self.chip,
            ..Default::default()
        };
        let file = (name != "-e").then(|| std::path::Path::new(name));
        let cfg = SearchConfig::for_program(file, self.include.clone());
        modules::compile_program(cfg, name, src, &self.prelude_env, &opts, None).map(|l| l.image)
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
    /// alone); keeps what the compiler knew for [`repl_loaded`].
    ///
    /// [`repl_loaded`]: Self::repl_loaded
    fn link(
        &mut self,
        unit: Option<&parser::CompUnit>,
        name: &str,
        opts: &CompileOptions,
    ) -> Result<Vec<u8>, String> {
        let env = self.env.clone();
        let loader = &mut self.loader;
        // A compiler bug must not end the session.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            loader.link(unit, &env, opts, None)
        }));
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
