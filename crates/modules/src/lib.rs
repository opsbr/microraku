//! `modules`: MicroRaku's modules on the host (ADR 0013, phase 1).
//!
//! * **Finding modules** ([`Loader`]): for a `use` in the program or in a
//!   module found in a directory, the `use lib` directories (the last added
//!   first), the `-I` directories, the project's `lib/`, then the packages
//!   in the project's `microraku.lock` (installed in
//!   `.microraku/dists/<sha256>/`). A module of a *package* finds only its
//!   own `provides` and those of its locked dependencies. `Test` and
//!   `Board` are always the prelude's. A directory maps `Foo::Bar` to
//!   `Foo/Bar.rakumod`, `.pm6`, then `.pm` (Rakudo's order).
//! * **The `use` hook**: the [`Loader`] is the parser's
//!   [`parser::UseHook`]. A `use` loads the module while the importer is
//!   parsed (as Rakudo does), recursively and depth first, so the
//!   importer's parse knows the module's exported terms and operators.
//! * **One image** ([`Loader::link`]): the program and every module it
//!   uses compile into one image ([`compiler::compile_linked`]); each
//!   module's mainline runs once, in depth-first post-order of first use,
//!   before the program's first statement.
//!
//! Errors are Rakudo-like `===SORRY!===` reports that name the module's file
//! and the chain of `use`s that loaded it.

pub mod project;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use compiler::{CompileOptions, Evaluator, ExportSym, Globals, LinkUnit, Linked};
use parser::ast::{CompUnit, ExprKind, Span, UseAdverb, UseKind, UseStmt};
use parser::{ParseContext, ReplParse, UseDecls, UseHook};

use project::{Lock, LockedPackage, Version, VersionSpec};

/// The modules every MicroRaku provides (the prelude's).
pub const BUILTIN_MODULES: &[&str] = &["Test", "Board", "GC"];
/// The largest module file read.
pub const MAX_MODULE_BYTES: u64 = 1 << 20;
/// The deepest chain of nested `use`s.
pub const MAX_DEPTH: usize = 64;
/// File extensions a directory is searched for, in order.
pub const EXTENSIONS: [&str; 3] = ["rakumod", "pm6", "pm"];

/// Where the host looks for modules besides `use lib`.
#[derive(Clone, Debug, Default)]
pub struct SearchConfig {
    /// `-I` directories, in order (as given on the command line).
    pub include: Vec<PathBuf>,
    /// The project root ([`project::find_project_root`]).
    pub root: PathBuf,
}

impl SearchConfig {
    /// The configuration for a program file (`None`: `-e`, a REPL): the
    /// project root is found from the program's directory, or from the
    /// current directory.
    pub fn for_program(program: Option<&Path>, include: Vec<PathBuf>) -> SearchConfig {
        let start = match program.and_then(|p| p.parent()) {
            Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
            _ => PathBuf::from("."),
        };
        SearchConfig {
            include,
            root: project::find_project_root(&start),
        }
    }
}

/// Where a module's source came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Origin {
    /// The program (or a REPL line).
    Program,
    /// A directory (`use lib`, `-I`, the project's `lib/`).
    Dir,
    /// A package in `microraku.lock` (index into its packages).
    Package(usize),
}

/// A loaded module.
struct Module {
    name: String,
    /// The file it was read from (its identity in this compile).
    file: PathBuf,
    source_name: String,
    unit: CompUnit,
    exports: Vec<ExportSym>,
    dist: Option<String>,
    /// The `use` chain that loaded it (`main.raku`, `Foo::A`).
    chain: Vec<String>,
}

/// A located compile error in a program or module.
#[derive(Clone, Debug)]
pub struct ModError {
    /// The file it is in (its source name).
    pub file: String,
    /// The 1-based line.
    pub line: u32,
    /// The message.
    pub message: String,
    /// The `use` chain that loaded the file (empty for the program).
    pub chain: Vec<String>,
}

impl ModError {
    /// `===SORRY!=== Error while compiling <file>` ... as `microraku`
    /// prints it, with the chain of `use`s for a module.
    pub fn render(&self) -> String {
        let mut s = format!(
            "===SORRY!=== Error while compiling {}\n{}\nat {}:{}",
            self.file, self.message, self.file, self.line
        );
        if !self.chain.is_empty() {
            s.push_str(&format!("\n(loaded by {})", self.chain.join(" -> ")));
        }
        s
    }
}

/// What a REPL input became ([`Loader::parse_repl`]).
pub enum ReplStep {
    /// Unfinished: read another line.
    Incomplete,
    /// An error report (`===SORRY!=== ...`).
    Error(String),
    /// The parsed input.
    Complete(CompUnit),
}

/// Finds, parses and links modules for one program, or for a REPL
/// session (it remembers what earlier lines loaded). See the crate docs.
pub struct Loader {
    cfg: SearchConfig,
    /// `use lib` directories, the last added first.
    use_lib: Vec<PathBuf>,
    /// The project's lock, read on first need (`Some(None)`: none).
    lock: Option<Option<Lock>>,
    /// Loaded modules in init order (dependencies first).
    modules: Vec<Module>,
    by_name: BTreeMap<String, usize>,
    /// `modules[..linked]` are linked into the session's VM already.
    linked: usize,
    /// The modules being loaded (innermost last) with their origin.
    stack: Vec<(String, Origin)>,
    /// The program's source name (the head of every `use` chain).
    program: String,
    /// The first error inside a module (its parse failed); reported
    /// instead of the importer's parse error.
    error: Option<ModError>,
    /// `use lib` is refused (the board's standalone REPL has none; a REPL
    /// on the host allows it).
    no_use_lib: bool,
}

impl Loader {
    /// A loader for the given search configuration.
    pub fn new(cfg: SearchConfig) -> Loader {
        Loader {
            cfg,
            use_lib: Vec::new(),
            lock: None,
            modules: Vec::new(),
            by_name: BTreeMap::new(),
            linked: 0,
            stack: Vec::new(),
            program: String::new(),
            error: None,
            no_use_lib: false,
        }
    }

    /// The search configuration.
    pub fn config(&self) -> &SearchConfig {
        &self.cfg
    }

    /// Parses a program with this loader as its [`UseHook`]: the modules
    /// it uses are loaded (and parsed) as the parse meets them. Errors are
    /// rendered `===SORRY!===` reports naming the file they are in.
    pub fn parse(
        &mut self,
        ctx: &mut ParseContext,
        name: &str,
        src: &str,
    ) -> Result<CompUnit, String> {
        self.program = name.to_string();
        self.error = None;
        match ctx.parse_with_hook(src, self) {
            Ok(u) => Ok(u),
            Err(e) => {
                self.discard_pending();
                Err(self.take_error().map(|m| m.render()).unwrap_or_else(|| {
                    ModError {
                        file: name.to_string(),
                        line: e.span.line,
                        message: e.message,
                        chain: Vec::new(),
                    }
                    .render()
                }))
            }
        }
    }

    /// Parses one REPL input (all lines so far) with this loader as its
    /// hook. A parse error that is not in a module reads `===SORRY!===
    /// line:col: message`, as the REPLs print it.
    pub fn parse_repl(&mut self, ctx: &mut ParseContext, name: &str, src: &str) -> ReplStep {
        self.program = name.to_string();
        self.error = None;
        match ctx.parse_repl_with_hook(src, self) {
            ReplParse::Complete(u) => ReplStep::Complete(u),
            ReplParse::Incomplete(_) => {
                self.discard_pending();
                ReplStep::Incomplete
            }
            ReplParse::Error(e) => {
                self.discard_pending();
                match self.take_error() {
                    Some(m) => ReplStep::Error(m.render()),
                    None => ReplStep::Error(format!("===SORRY!=== {}", e.render())),
                }
            }
        }
    }

    fn take_error(&mut self) -> Option<ModError> {
        self.error.take()
    }

    /// Forgets the modules loaded since the last link (a failed REPL input
    /// must not leave them to the next one).
    pub fn discard_pending(&mut self) {
        let linked = self.linked;
        self.modules.truncate(linked);
        self.by_name.retain(|_, i| *i < linked);
    }

    /// The modules loaded but not linked yet, in init order (their
    /// dependencies first).
    pub fn pending(&self) -> Vec<LinkUnit<'_>> {
        self.modules[self.linked..]
            .iter()
            .map(|m| LinkUnit {
                unit: &m.unit,
                module: m.name.clone(),
                source_name: m.source_name.clone(),
                dist: m.dist.clone(),
            })
            .collect()
    }

    /// Names of every module loaded (linked or pending), in init order.
    pub fn loaded(&self) -> Vec<&str> {
        self.modules.iter().map(|m| m.name.as_str()).collect()
    }

    /// Compiles the pending modules and `program` (`None`: a module
    /// bundle) into one image. Errors are rendered reports naming the
    /// module or program file. Call [`mark_linked`](Self::mark_linked) once
    /// the image is loaded.
    pub fn link<'a>(
        &mut self,
        program: Option<&CompUnit>,
        env: &'a dyn Globals,
        opts: &'a CompileOptions,
        eval: Option<&'a mut dyn Evaluator>,
    ) -> Result<Linked, String> {
        let units = self.pending();
        match compiler::compile_linked(&units, program, env, opts, eval) {
            Ok(l) => Ok(l),
            Err(e) => {
                let err = match e.unit {
                    Some(i) => {
                        let m = &self.modules[self.linked + i];
                        ModError {
                            file: m.source_name.clone(),
                            line: e.error.line,
                            message: e.error.message,
                            chain: m.chain.clone(),
                        }
                    }
                    None => ModError {
                        file: opts.source_name.clone(),
                        line: e.error.line,
                        message: e.error.message,
                        chain: Vec::new(),
                    },
                };
                drop(units);
                Err(err.render())
            }
        }
    }

    /// The pending modules are now linked into the session's VM.
    pub fn mark_linked(&mut self) {
        self.linked = self.modules.len();
    }

    /// Refuses `use lib` (with the board's message).
    pub fn refuse_use_lib(&mut self) {
        self.no_use_lib = true;
    }

    // ---- the hook ---------------------------------------------------------------

    fn origin(&self) -> Origin {
        self.stack.last().map(|(_, o)| *o).unwrap_or(Origin::Program)
    }

    fn lock(&mut self) -> Result<Option<&Lock>, String> {
        if self.lock.is_none() {
            self.lock = Some(Lock::read(&self.cfg.root)?);
        }
        Ok(self.lock.as_ref().and_then(|l| l.as_ref()))
    }

    /// The directories searched for a program or directory module, with
    /// how each is shown in messages.
    fn dirs(&self) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = self.use_lib.clone();
        v.extend(self.cfg.include.iter().cloned());
        if project::owned_by_me(&self.cfg.root) {
            v.push(if self.cfg.root == Path::new(".") {
                PathBuf::from("lib")
            } else {
                self.cfg.root.join("lib")
            });
        }
        // The same directory reached two ways is searched (and listed)
        // once.
        let mut seen: Vec<PathBuf> = Vec::new();
        v.retain(|d| {
            let c = std::fs::canonicalize(d).unwrap_or_else(|_| d.clone());
            if seen.contains(&c) {
                return false;
            }
            seen.push(c);
            true
        });
        v
    }

    fn use_lib(&mut self, u: &UseStmt) -> Result<(), String> {
        if self.no_use_lib {
            return Err(String::from(
                "use lib is a host directive: on the board, use finds the prelude's modules and those of the installed program",
            ));
        }
        if self.origin() != Origin::Program {
            return Err(String::from(
                "use lib is only allowed in the program; a package declares its dependencies in META6.json",
            ));
        }
        let bad = || {
            String::from(
                "use lib takes string literals in MicroRaku (`use lib 'lib'`); the project's lib/ is searched automatically",
            )
        };
        let Some(args) = &u.args else {
            return Err(bad());
        };
        let items: Vec<&parser::ast::Expr> = match &args.kind {
            ExprKind::List(items) => items.iter().collect(),
            _ => vec![args],
        };
        let mut dirs = Vec::new();
        for it in items {
            match &it.kind {
                ExprKind::Str(s) => dirs.push(PathBuf::from(&**s)),
                ExprKind::Words(ws) => dirs.extend(ws.iter().map(|w| PathBuf::from(&**w))),
                _ => return Err(bad()),
            }
        }
        for d in dirs {
            self.use_lib.retain(|x| *x != d);
            self.use_lib.insert(0, d);
        }
        Ok(())
    }

    /// `Foo::Bar` → `Foo/Bar`.
    fn rel_path(name: &str) -> PathBuf {
        name.split("::").collect()
    }

    /// Finds the file for module `name` from the current origin.
    fn find(&mut self, name: &str, adverbs: &[UseAdverb]) -> Result<Found, String> {
        match self.origin() {
            Origin::Program | Origin::Dir => self.find_from_program(name, adverbs),
            Origin::Package(p) => self.find_from_package(p, name, adverbs),
        }
    }

    fn find_from_program(&mut self, name: &str, adverbs: &[UseAdverb]) -> Result<Found, String> {
        let rel = Self::rel_path(name);
        let dirs = self.dirs();
        for d in &dirs {
            for ext in EXTENSIONS {
                let p = d.join(&rel).with_extension(ext);
                if p.is_file() {
                    return Ok(Found {
                        source_name: self.display_dir_file(&p),
                        file: p,
                        origin: Origin::Dir,
                        dist: None,
                    });
                }
            }
        }
        let root = self.cfg.root.clone();
        let lock = self.lock()?.cloned();
        let mut found_pkg: Option<(usize, String)> = None;
        if let Some(lock) = &lock {
            for (i, p) in lock.packages.iter().enumerate() {
                if let Some((_, path)) = p.provides.iter().find(|(m, _)| m == name) {
                    found_pkg = Some((i, path.clone()));
                }
            }
        }
        if let (Some((i, path)), Some(lock)) = (&found_pkg, &lock) {
            let p = &lock.packages[*i];
            if matches_adverbs(p, adverbs)? {
                return self.package_file(&root, p, *i, path);
            }
        }
        // Not found: Rakudo's list of the places searched.
        let mut m = format!("Could not find {}{} in:", name, adverb_text(adverbs));
        for d in &dirs {
            m.push_str(&format!("\n    {}", d.display()));
        }
        match &lock {
            Some(l) => m.push_str(&format!(
                "\n    {} ({} packages)",
                root.join(project::LOCK_FILE).display(),
                l.packages.len()
            )),
            None => m.push_str(&format!(
                "\n    (no {} in the project root {})",
                project::LOCK_FILE,
                root.display()
            )),
        }
        if let (Some((i, _)), Some(lock)) = (&found_pkg, &lock) {
            let p = &lock.packages[*i];
            m.push_str(&format!(
                "\n{} has {} {} ({})",
                project::LOCK_FILE,
                name,
                p.version,
                p.identity()
            ));
        }
        for d in &dirs {
            if d.join(project::MANIFEST_FILE).is_file() {
                m.push_str(&format!(
                    "\nMicroRaku reads no META6.json in a search directory: use lib '{}'",
                    d.join("lib").display()
                ));
                break;
            }
        }
        // The next step: the package tool, for package names and in
        // projects that use packages.
        let spec = format!("{name}{}", adverb_text(adverbs));
        let quoted = if adverbs.is_empty() {
            spec
        } else {
            format!("'{spec}'")
        };
        if found_pkg.is_some() {
            m.push_str(&format!(
                "\nTo change the locked version: microraku pkg add {quoted} (or microraku pkg update {name})"
            ));
        } else if name.starts_with("MicroRaku::") || lock.is_some() {
            m.push_str(&format!("\nTo use a package: microraku pkg add {quoted}"));
        }
        Err(m)
    }

    fn find_from_package(
        &mut self,
        pi: usize,
        name: &str,
        adverbs: &[UseAdverb],
    ) -> Result<Found, String> {
        let root = self.cfg.root.clone();
        let lock = self.lock()?.cloned().unwrap_or_default();
        let me = &lock.packages[pi];
        let mut candidates = vec![pi];
        for d in &me.depends {
            if let Some(j) = lock.packages.iter().position(|p| p.identity() == *d) {
                candidates.push(j);
            }
        }
        for j in candidates {
            let p = &lock.packages[j];
            if let Some((_, path)) = p.provides.iter().find(|(m, _)| m == name) {
                if !matches_adverbs(p, adverbs)? {
                    return Err(format!(
                        "{} uses {}{}, but its locked dependency is {}",
                        me.name,
                        name,
                        adverb_text(adverbs),
                        p.identity()
                    ));
                }
                return self.package_file(&root, p, j, path);
            }
        }
        Err(format!(
            "{} uses {}, which is not one of its dependencies (META6.json depends)",
            me.name, name
        ))
    }

    fn package_file(
        &self,
        root: &Path,
        p: &LockedPackage,
        index: usize,
        path: &str,
    ) -> Result<Found, String> {
        // Installed, and unchanged since `pkg` stored it (the file list
        // `.microraku-files` with each file's SHA-256).
        p.verify_installed(root)?;
        // `path` was validated by the lock reader (relative, no `..`);
        // reached without following a link.
        let file = project::regular_file_under(&p.dir(root), path).map_err(|why| {
            format!(
                "{} {}: {why}; run `microraku pkg install` to restore it",
                p.name, p.version
            )
        })?;
        Ok(Found {
            file,
            source_name: format!("{} ({})", path, p.identity()),
            origin: Origin::Package(index),
            dist: Some(format!("{} sha256:{}", p.identity(), p.sha256)),
        })
    }

    /// How a module file from a directory is named in messages: relative
    /// to the project root when it is under it, else as found.
    fn display_dir_file(&self, p: &Path) -> String {
        let root = &self.cfg.root;
        if *root != Path::new(".") {
            if let Ok(rel) = p.strip_prefix(root) {
                return rel.display().to_string();
            }
        }
        p.strip_prefix("./").unwrap_or(p).display().to_string()
    }

    /// Loads module `name` (and, recursively, what it uses); returns its
    /// index.
    fn load(&mut self, name: &str, adverbs: &[UseAdverb]) -> Result<usize, String> {
        let found = self.find(name, adverbs)?;
        if let Some(&i) = self.by_name.get(name) {
            let m = &self.modules[i];
            if m.file != found.file {
                return Err(format!(
                    "{name} resolves to two files in one program: {} (loaded by {}) and {} (here); MicroRaku links one file per module name",
                    m.source_name,
                    m.chain.join(" -> "),
                    found.source_name
                ));
            }
            return Ok(i);
        }
        if let Some(pos) = self.stack.iter().position(|(n, _)| n == name) {
            let mut cycle: Vec<&str> = self.stack[pos..].iter().map(|(n, _)| n.as_str()).collect();
            cycle.push(name);
            return Err(format!(
                "Circular module loading detected trying to load {name} ({})",
                cycle.join(" -> ")
            ));
        }
        if self.stack.len() >= MAX_DEPTH {
            return Err(format!("use nested more than {MAX_DEPTH} modules deep"));
        }
        let src = read_module(&found.file).map_err(|e| format!("{}: {e}", found.source_name))?;
        let chain = self.chain();
        self.stack.push((name.to_string(), found.origin));
        let mut ctx = ParseContext::new();
        let r = ctx.parse_with_hook(&src, self);
        self.stack.pop();
        let unit = match r {
            Ok(u) => u,
            Err(e) => {
                if self.error.is_none() {
                    self.error = Some(ModError {
                        file: found.source_name.clone(),
                        line: e.span.line,
                        message: e.message,
                        chain,
                    });
                }
                return Err(format!("Error while loading {name}"));
            }
        };
        let exports = compiler::module_exports(&unit);
        self.modules.push(Module {
            name: name.to_string(),
            file: found.file,
            source_name: found.source_name,
            unit,
            exports,
            dist: found.dist,
            chain,
        });
        let i = self.modules.len() - 1;
        self.by_name.insert(name.to_string(), i);
        Ok(i)
    }

    /// The chain of `use`s down to the module being loaded now.
    fn chain(&self) -> Vec<String> {
        let mut c = vec![self.program.clone()];
        c.extend(self.stack.iter().map(|(n, _)| n.clone()));
        c
    }

    /// The terms and operators module `i` exports for `args`.
    fn decls(&self, i: usize, u: &UseStmt) -> UseDecls {
        let mut d = UseDecls::default();
        let Ok(args) = compiler::import_args(u.args.as_ref()) else {
            return d;
        };
        for e in &self.modules[i].exports {
            if !args.selects(&e.tags) {
                continue;
            }
            if e.term {
                d.terms.push(e.name.clone());
            }
            if let Some((op, traits)) = &e.operator {
                d.operators.push((op.clone(), traits.clone()));
            }
        }
        d
    }

    fn builtin(&self, name: &str, adverbs: &[UseAdverb]) -> Result<(), String> {
        if !adverbs.is_empty() {
            return Err(format!(
                "Could not find {name}{} in:\n    (MicroRaku's built-in {name} has no version, auth or api)",
                adverb_text(adverbs)
            ));
        }
        if matches!(self.origin(), Origin::Program | Origin::Dir) {
            let rel = Self::rel_path(name);
            for d in self.dirs() {
                for ext in EXTENSIONS {
                    let p = d.join(&rel).with_extension(ext);
                    if p.is_file() {
                        return Err(format!(
                            "{} would shadow the built-in module {name}",
                            p.display()
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}

/// A module file found.
struct Found {
    file: PathBuf,
    source_name: String,
    origin: Origin,
    dist: Option<String>,
}

impl UseHook for Loader {
    fn used(&mut self, u: &UseStmt, _span: Span) -> Result<UseDecls, String> {
        if u.is_version || u.kind == UseKind::No {
            return Ok(UseDecls::default());
        }
        let name: &str = &u.module;
        if name == "lib" {
            self.use_lib(u)?;
            return Ok(UseDecls::default());
        }
        if compiler::PRAGMAS.contains(&name) {
            return Ok(UseDecls::default());
        }
        if BUILTIN_MODULES.contains(&name) {
            self.builtin(name, &u.adverbs)?;
            return Ok(UseDecls::default());
        }
        if u.kind == UseKind::Import {
            return Ok(match self.by_name.get(name) {
                Some(&i) => self.decls(i, u),
                None => UseDecls::default(),
            });
        }
        let i = self.load(name, &u.adverbs)?;
        Ok(match u.kind {
            UseKind::Use => self.decls(i, u),
            _ => UseDecls::default(),
        })
    }
}

/// Whether a locked package satisfies `:ver`/`:auth`/`:api` adverbs
/// (Rakudo's matching).
fn matches_adverbs(p: &LockedPackage, adverbs: &[UseAdverb]) -> Result<bool, String> {
    for a in adverbs {
        let Some(v) = a.value.as_deref() else { continue };
        let ok = match &*a.name {
            "ver" => VersionSpec::parse(v)?.accepts_rakudo(&p.version),
            "auth" => p.auth == v,
            "api" => {
                let api = p.api.clone().unwrap_or_else(|| Version::parse("0").expect("0"));
                VersionSpec::parse(v)?.accepts_rakudo(&api)
            }
            _ => true,
        };
        if !ok {
            return Ok(false);
        }
    }
    Ok(true)
}

fn adverb_text(adverbs: &[UseAdverb]) -> String {
    let mut s = String::new();
    for a in adverbs {
        s.push(':');
        s.push_str(&a.name);
        if let Some(v) = &a.value {
            s.push('<');
            s.push_str(v);
            s.push('>');
        }
    }
    s
}

/// Reads a module source: a regular file of at most [`MAX_MODULE_BYTES`],
/// UTF-8.
fn read_module(p: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(p).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err(String::from("not a regular file"));
    }
    if meta.len() > MAX_MODULE_BYTES {
        return Err(format!("larger than {} bytes", MAX_MODULE_BYTES));
    }
    let bytes = std::fs::read(p).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_MODULE_BYTES {
        return Err(format!("larger than {} bytes", MAX_MODULE_BYTES));
    }
    String::from_utf8(bytes).map_err(|_| String::from("not UTF-8"))
}

/// Parses and links a program with its modules into one image: the
/// common path of `microraku FILE`, `--compile` and `--board`. Errors are
/// rendered `===SORRY!===` reports.
pub fn compile_program<'a>(
    cfg: SearchConfig,
    name: &str,
    src: &str,
    env: &'a dyn Globals,
    opts: &'a CompileOptions,
    eval: Option<&'a mut dyn Evaluator>,
) -> Result<Linked, String> {
    let mut loader = Loader::new(cfg);
    let mut ctx = ParseContext::new();
    let unit = loader.parse(&mut ctx, name, src)?;
    loader.link(Some(&unit), env, opts, eval)
}

#[cfg(test)]
mod tests;
