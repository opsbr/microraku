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

use compiler::{CompileOptions, Env, UnitKind};
use parser::{ParseContext, ReplParse};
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
    repl_lines: u32,
    /// Modules `use`d by earlier REPL lines (every later line starts with
    /// them), and those of the line the board is loading.
    uses: Vec<String>,
    pending_uses: Vec<String>,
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
        })
        .map_err(|e| format!("microraku: {}", e.message()))?;
        builtins::install(&mut vm);
        let mut base = Env::new();
        for n in vm.global_names() {
            base.add(n);
        }
        let build_id = proto::build_id(vm.global_names());
        drop(vm);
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
        Ok(FrontEnd {
            base,
            prelude_env: env.clone(),
            env,
            ctx: ParseContext::new(),
            prelude,
            build_id,
            repl_lines: 0,
            uses: Vec::new(),
            pending_uses: Vec::new(),
        })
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
        blob::build(&refs, IMAGE_VERSION, self.build_id)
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

    /// Compiles a program for the board.
    pub fn compile_program(&self, name: &str, src: &str) -> Result<Vec<u8>, String> {
        let opts = CompileOptions {
            source_name: String::from(name),
            kind: UnitKind::Program,
            ..Default::default()
        };
        compiler::compile_str(src, &self.prelude_env, &opts, None).map_err(|e| sorry(name, &e))
    }

    /// Starts a new REPL session (the board starts a fresh VM).
    pub fn repl_reset(&mut self) {
        self.env = self.prelude_env.clone();
        self.ctx = ParseContext::new();
        self.repl_lines = 0;
        self.uses.clear();
        self.pending_uses.clear();
    }

    /// Parses and compiles a REPL input (all lines typed so far for this
    /// statement, joined with newlines).
    pub fn repl_feed(&mut self, text: &str) -> ReplStep {
        let unit = match self.ctx.parse_repl(text) {
            ReplParse::Incomplete(_) => return ReplStep::Incomplete,
            ReplParse::Error(e) => return ReplStep::Error(format!("===SORRY!=== {}", e.render())),
            ReplParse::Complete(u) => u,
        };
        if unit.stmts.is_empty() {
            return ReplStep::Empty;
        }
        self.repl_lines += 1;
        let name = format!("<repl-{}>", self.repl_lines);
        let opts = CompileOptions {
            source_name: name.clone(),
            kind: UnitKind::Repl,
            imports: self.uses.clone(),
            ..Default::default()
        };
        self.pending_uses = compiler::used_modules(&unit);
        let env = self.env.clone();
        // A compiler bug must not end the session.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            compiler::compile(&unit, &env, &opts, None)
        }));
        match r {
            Ok(Ok(img)) => ReplStep::Image(name, img),
            Ok(Err(e)) => ReplStep::Error(sorry(&name, &e)),
            Err(_) => ReplStep::Error(format!(
                "===SORRY!=== internal compiler error in {name} (please report)"
            )),
        }
    }

    /// The board loaded a REPL image: later lines see its definitions and
    /// the modules it `use`d.
    pub fn repl_loaded(&mut self, image: &[u8]) {
        self.env.add_repl_exports(image);
        for m in core::mem::take(&mut self.pending_uses) {
            if !self.uses.contains(&m) {
                self.uses.push(m);
            }
        }
    }

}
