# ADR 0013: Modules and packages

Status: accepted (2026-12-03). Plans milestone M5 "Packages"
(`docs/milestones.md`) as two phases that two builders can work on in
parallel: **phase 1, modules** (`use Foo::Bar` resolved by the host
compiler and linked into one image) and **phase 2, `microraku pkg`**
(MicroRaku distributions from the zef ecosystem). The phases share only
the interface in "The interface between the phases". Amends PROFILE.md
(new rows, below) and, without changing them, relies on ADR 0007
(images, globals), ADR 0010 (install) and ADR 0012 (the standalone REPL).

Amended by ADR 0015 D5 (2026-12-03, M7): a third built-in module, `GC`
(`crates/prelude/raku/GC.raku`), with the same rules as `Test` and
`Board`: always the prelude's, a file `lib/GC.rakumod` is an error, `:ver`
on it is an error, and a package may depend on bare `GC`
(`BUILTIN_MODULES` in `modules` and `dist`). Where this ADR lists "`Test`
and `Board`" below, read "`Test`, `Board` and `GC`".

## Context

M5's exit criteria: `use Foo::Bar` resolved by the host compiler from
`lib/`, `use lib` and the package cache, with `unit module` and
`is export`, linked into one image (install path and verifier
unchanged); `microraku pkg add/install/update/remove/list/search` over
the zef ecosystem index filtered to `MicroRaku::` distributions
(META6.json `microraku` `min-version`, dependencies inside `MicroRaku::`
plus the built-in `Test` and `Board`, trust tiers by auth,
`microraku.lock` with checksums, a cache in the project); an offline
fixture index keeps the gate off the network; a sample `MicroRaku::`
package installed into a program runs on the Pico 2 under `just test-hw`.

The research for this milestone is the brief `m5-packages-brief.md` and
its two reports, `pkg-zef.md` and `pkg-models.md` (session scratchpad,
2026-12-03; their sources are pinned there: zef `a528911`, fez `5d12862`,
Zeco `78e4307`, Rakudo 2026.09 `9a94801`). The brief lists options O1-O11;
"Decisions on the research options" settles each.

What exists today (read on 2026-12-03, commit `2d8f2e3`):

* `use` statements parse (`parser::ast::UseStmt`: `use`, `need`,
  `import`, `no`); adverbs such as `:ver<1.2>` are parsed and dropped.
  The compiler's `use_stmt` ignores the pragmas `lib`, `MONKEY*`,
  `strict`, `nqp`, and `import_module` makes every global
  `<sigil>Module::name` a lexical alias (`&ok` → `&Test::ok`); any other
  module is "Could not find M in the prelude (modules other than the
  prelude's are not supported yet)". There are no export tags, no
  difference between `our` and `is export`, and `module Foo { our sub f
  {...} }; Foo::f()` is "Undeclared routine".
* `unit module`, `is export` and user-defined operators
  (`sub infix:<+++>`) already compile inside one unit; the prelude's
  `Test` and `Board` are `unit module` files with `is export` subs and
  classes, compiled as `UnitKind::Library`.
* An image's global table (ADR 0007) is the only by-name table: entries
  with `DEFINE` get a VM slot (one value word, plus one link word),
  `EXPORT` also puts the name into the VM's name map (a Rust-heap
  `String` per name), entries without `DEFINE` import an exported name.
  The board's REPL compiles against that name map (`compiler::Globals`).
* The board REPL seeds a session that continues after the installed
  program with the program's module imports (ADR 0012 R10,
  `program_uses`, which scans the image's import entries).
* The root workspace has no third-party crates except
  `critical-section`; `xtask` has a small JSON writer and a TOML subset
  reader of its own.

Constraints: core crates stay `no_std` + `alloc` and target-neutral; the
compiler never depends on `vm-core`; no new dependency crates (this ADR
adds none); the bytecode format, the verifier and the board's install
path do not change; images are verified before they run; tests never
touch the network; budgets are ratchets.

## Verified facts this ADR relies on

Rakudo v2026.09 (the flake's `raku`), run on 2026-12-03 in the session
scratchpad (`adr13/ex1`-`ex4`); outputs abbreviated:

| Program | Rakudo says | Used for |
| --- | --- | --- |
| `sub hello is export`; `Foo::Bar::hello(2)` | `Could not find symbol '&hello' in 'Foo::Bar'` | an exported `my` sub is not reachable qualified |
| `our sub ours() is export`, `class Point is export`, `constant ANSWER is export` | all reachable qualified and imported; `Foo::Bar::.keys` = `($counter &baz &get-priv &ours ANSWER EXPORT Inner Point)` | classes and constants are `our`; export markers |
| `EXPORT::DEFAULT::.keys`, `EXPORT::ALL::.keys` | `(&hello &ours ANSWER Point)`, `(&dbg &hello &ours ANSWER Point)` | ALL = every exported symbol |
| `use M; use N; sack()` (both export `&sack`) | `N sack`, no error | the later import wins |
| `sub sack {}; use M` and `use M; sub sack {}` | `Redeclaration of symbol '&sack'.` both ways | clash with a declaration |
| `use Two` where `lib/Two.rakumod` declares `module A` and `module B`, each exporting | both imported | (we restrict this, below) |
| `use M; $v = 7; say $M::v; $M::v = 9; say $v` (`our $v is export`) | `7`, `9` | an exported variable is one container |
| `import M` without loading | compile error | `import` needs a loaded or declared package |
| `need M; import M :night` | the tagged sub | `need` + `import` |
| `use M <sack>` (no `sub EXPORT`) | `sack` not imported, `:MANDATORY` imported, no error | positional arguments |
| `use M :nosuch` | `Error while importing from 'M': no such tag 'nosuch'` | unknown tag message |
| `use NoDef :DEFAULT` (no DEFAULT exports) | `no such tag 'DEFAULT'` | even predefined tags error when empty |
| `module Loc { our sub f is export }; import Loc; f(); Loc::f()` | `f f` | `import` of a package in the same file |
| `use Left` (which uses `Base`); `Base::x()` in main | `Could not find symbol '&x' in 'GLOBAL::Base'` | transitive packages are invisible |
| `{ need Q; Q::q() }; Q::q()` | the second is an error | `need` is lexical |
| `say "main"; use Boom` (mainline dies) | `boom mainline`, then `===SORRY!=== ... Boom failed at load` | mainline errors |
| `-Ilib` and `use lib 'other'`, both with `Foo` | `other/` | `use lib` before `-I` |
| `use lib 'lib'; use lib 'other'` and `use lib 'lib', 'other'` | `other/` both | the last added is searched first |
| `{ use lib 'other'; } use Foo` | found | `use lib` is not lexical |
| `cd sub; raku ../t.raku` with `use lib 'other'` | `Could not find Foo in: .../sub/other` | `use lib` is relative to the CWD |
| `use M:ver<1.2>`, `:auth<zef:x>`, `:ver<*>` with `-Ilib` (no META6.json) | all load `M` | adverbs are ignored for directories without metadata |
| `A` uses `B` uses `A` | `Circular module loading detected trying to precompile .../A.rakumod` | cycle message |
| `Version.new($c) ~~ Version.new($s)` table (numeric parts) | `1.2.3~~1.2` T, `1.2~~1.2.3+` F, `1.10~~1.2+` T, `1.10~~1.2.*` F, `2.0~~1.*` F, `1.2~~1.2.0` T, `1.2.1~~1.2.0` F, `1.2.0~~1.2.*+` T | Rakudo's prefix matching (below) |

The zef index: the copy of `https://360.zef.pm/` saved by the research
at 14:44 UTC the same day (11,022,733 B, ETag
`"3881d90c6c093ab362661b05596a775e-2"`; I did not fetch it again), read
with `jq`: one line; 8,749 entries; `version`, `auth`, `path` always
strings; `api` is `null` (6,369), a **number** (193: `0`, `0.1`, `1`, `2`)
or a string (2,187); escapes used are `\"`, `\\`, `\n` (no `\u`), raw
UTF-8 occurs; the deepest value path is 8; the largest entry is 80,254 B;
every `path` is relative, 3 or 4 components of `[A-Za-z0-9_.-]`, ending
in `<40 hex>.tar.gz`; one entry (`Marrow:ver<0.0.2>`) has **absolute**
`provides` paths (`/lib/API/Db/App.rakumod`); 27 versions are not
`N(.N)*` (`v0.0.1`, `1.0.0-beta.4`, `6.c`, `chou.1`, ...); 6 `depends`
array elements are objects; hash-form `depends` has `runtime` 256,
`build` 55, `test` 59 keys and `requires` 370, `recommends` 4; one auth
has a dot (`zef:amano.kenji`); 7 dist strings occur twice; no name is
`MicroRaku`, `MicroRaku::*`, `Board` or `Test`, and no entry has a
`microraku` key. zef's dependency matcher pads the shorter of spec and
candidate with zeros and then smartmatches
(`Zef::Distribution::DependencySpecification`, `!version-matcher`, read
in the research clone).

## Decisions on the research options

| Option | Decision | Reason |
| --- | --- | --- |
| O1 Where modules live | **One image**: the program and every module it uses, each module's mainline an init routine called once, depth first, before the program's statements | ADR 0010's atomic A/B install stays the only install path; one image uses one segment (ADR 0007 has seven private ones); no partial installs (mip's failure); Rakudo's observed init order |
| O2 What packages ship | **Source** (`.rakumod`/`.pm6`), compiled by the host compiler when the program is compiled | fez tarballs are source; no per-format build farm; the image format can change without republishing packages |
| O3 Index | **`https://360.zef.pm/`** with ETag revalidation, filtered on download to MicroRaku entries and cached per user; REA and 42.zef.pm fallbacks are later work | what zef uses; 304 costs 0 B; filtering keeps the cache small |
| O4 Trust | **Tiers**: official `zef:microraku`; auths the project trusts (`microraku.trust` in its META6.json); everything else refused. Candidates are filtered by trusted auth **before** the version is chosen | any account can upload any name (57 names already have two auths); zef ignores auth unless asked |
| O5 Dependencies | `MicroRaku::` names plus bare `Test` and `Board`; string, hash-spec and `runtime.requires` forms; `from`, `any` and everything else are errors; zef's padded version matching | below, "Dependency rules" |
| O6 Lock | `microraku.lock`, a strict TOML subset like `Cargo.lock`: identity, `path`, `sha1` (= the path's basename), our `sha256`, `min-version`, resolved `depends`, `provides`; any mismatch is a hard error | below, "microraku.lock" |
| O7 JSON, hashes, HTTP | Hand-written JSON reader/writer, SHA-1 and SHA-256 in the host-only crate `pkg`; `curl` and `tar` as subprocesses with argument arrays; **no new dependency crates** | keeps the zero-dependency policy; both tools ship on Linux, macOS and Windows 10+ |
| O8 Extraction | Fresh temporary directory, name pre-check, size and time limits, `lstat` walk rejecting links and special files, then **copy only `META6.json` and the `provides` files** into `.microraku/dists/<sha256>/` with one atomic rename | GNU tar still creates outward symlinks; copying regular files only removes every link, mode and stray file |
| O9 Rakudo users installing MicroRaku dists | **Nothing** in M5; `docs/packages.md` says `MicroRaku::` dists target MicroRaku | the `Board`-dependency and `from<bin>` tricks are untested against zef and fragile |
| O10 CLI | `microraku pkg add / install / update / remove / list / search / check`; publishing stays `fez upload` | `check` catches what fez does not check for our key |
| O11 Later | frozen packages in the prelude blob, littlefs modules for the standalone REPL, installing over Wi-Fi, `pkg list --board` | "Later work" |

Beyond the brief:

* **Search order** `use lib` dirs (latest first) → `-I` dirs → the
  project's `lib/` → packages in `microraku.lock`. The milestone text
  lists `lib/` first; Rakudo searches `use lib` before `-I` (verified),
  and the project's `lib/` plays the part of `-Ilib`, so parity wins.
  Both orders put local code before packages.
* **Export tables are global names** (below): the board REPL, the host
  REPL and the program compile all find them through `compiler::Globals`,
  exactly as they find the prelude's today, with no format change.
* **Package metadata in the image** is a handful of `DEFINE`-only
  globals with reserved names (`?dist`, `?use`, `?src`), which the
  verifier already accepts and the VM only gives a slot each.

---

# Phase 1: modules

## Language rules

These follow Rakudo except where marked **(Simplified)**; PROFILE rows
are in "PROFILE.md".

**Loading.**

* `use M`, `need M`, `import M` take a static name. `use` = `need` +
  `import`. `need M` makes `M`'s `our` names reachable fully qualified in
  the enclosing lexical scope and imports nothing. `import M` imports
  from a package that is visible here: one loaded by `use`/`need` in an
  enclosing scope, or a `module`/`package`/`class` declared in the same
  unit; otherwise "import M: M is not loaded here (use or need it
  first)".
* `require` (static or `::($name)`) is **Later**: a compile error "require
  is not supported: MicroRaku links modules when the program is compiled;
  use `use` or `need`".
* A module is loaded once per compile however often it is used; each
  module's mainline (its top-level statements) runs **once**, at program
  start, in depth-first post-order of first `use`/`need` in source order
  (Rakudo: `Base`, `Left`, `Right`, then main), before the program's
  first statement. **(Simplified)** Rakudo runs mainlines at the user's
  compile time; observable differences: a program's `BEGIN` output comes
  before module mainline output, and a dying mainline is a run-time error
  (exit 1, backtrace into the module) instead of `===SORRY!===`. Both go
  into `known-divergences.txt`.
* Circular `use`/`need` is a compile error at the `use` that closes the
  cycle: `Circular module loading detected trying to load Foo::A
  (Foo::A -> Foo::B -> Foo::A)`. (Rakudo errors under precompilation
  and hangs without it.)
* Missing: `Could not find Foo::Bar in:` followed by one line per place
  searched (each `use lib` dir, each `-I` dir, the project's `lib/`,
  `microraku.lock (N packages)`), as Rakudo prints its repository chain.
  With adverbs: `Could not find Foo::Bar:ver<2+> in: ...` and, when a
  locked package provides the name at another version, a last line
  `microraku.lock has Foo::Bar 1.0.0 (MicroRaku::Foo:ver<1.0.0>:auth<zef:microraku>)`.
* `:ver<>`, `:auth<>`, `:api<>` on `use`/`need`: matched against packages
  from `microraku.lock` with **Rakudo's** semantics (`VersionSpec::
  accepts_rakudo`, below); ignored for modules found in directories
  (`use lib`, `-I`, `lib/`), which have no metadata (Rakudo, verified).
  Other adverbs (`:from<...>`) are compile errors.
* Pragmas, as today, plus `precompilation` (`no precompilation;` is
  accepted and ignored, so modules shared with Rakudo compile).

**`use lib`** **(Simplified)**: a host directive. Arguments are string
literals (one or a comma list); each path is relative to the current
directory (Rakudo, verified) or absolute; it applies to every later
`use` in the whole compile, also inside blocks (Rakudo: not lexical) and
in modules loaded later; the last one added is searched first. A
directory is searched by name mapping only (`Foo::Bar` →
`Foo/Bar.rakumod`, then `.pm6`, then `.pm`, Rakudo's order); a
`META6.json` in it is not read (Rakudo would use its `provides`; when
the lookup fails and the directory has one, the message adds "MicroRaku
reads no META6.json here: use lib '<dir>/lib'"). `use lib` in a module
file is a compile error ("use lib is only allowed in the program; a
package declares its dependencies in META6.json"). On the board REPL it
is an error ("use lib is a host directive").

**Packages and names.**

* `unit module X;`, `unit class X;`, `unit role X;`, `module X { }`,
  `package X { }` declare packages; `unit grammar` stays unsupported.
* **(Simplified)** A module file declares at most one top-level package,
  and it must be named as the module was used: `use Foo::Bar` loading a
  file that declares `unit module Other` is "lib/Foo/Bar.rakumod
  declares Other, but was loaded as Foo::Bar: MicroRaku needs a module
  to declare the package it is used as". A file without a package
  declarator is allowed; its `is export` symbols belong to the use-name
  and `our` declarations at its top level are an error ("declare `unit
  module Foo::Bar;` to use `our`"). Rakudo allows both (verified with
  `use Two`); fez packages name their files after their packages.
* `our` declarations (subs, multis, variables `$ @ %`, classes, roles,
  constants, which are `our` by default, nested packages) are reachable
  fully qualified: `Foo::Bar::baz()`, `$Foo::Bar::counter`,
  `Foo::Bar::Inner.new`. `my` declarations (and subs without a scope
  declarator) are private to the file.
* Qualified names of a module package are visible only where the module
  was loaded (`use`/`need` in an enclosing lexical scope), inside the
  module itself, and for packages the unit declares; anything else is
  `Could not find symbol '&x' in 'Foo::Bar'` (Rakudo's message for both
  cases above). Builtin qualified names (`X::AdHoc`) are unaffected. The
  host compiler enforces this for every module package it knows (linked
  modules and the prelude's `Test` and `Board`); the board REPL does not
  (it knows names only).
* **(Simplified)** Module type objects as values (`say Foo::Bar`,
  `Foo::Bar.^name` for a `module`) are **Later**; a `unit class` is a
  class and works as today.

**Exports.**

* `is export` on subs, multis (the dispatcher is exported), classes,
  roles, constants and variables (`my`/`our`, `$ @ %`) directly in the
  module's top-level package (or the file's top level); `is export`
  inside a nested package is an error ("is export must be at the top
  level of module Foo::Bar").
* Tags: `is export` = `:DEFAULT`; `is export(:a, :b)` = tags `a` and `b`
  only; `:MANDATORY` is imported by every `use`, even `use M ()`, never
  by `need`; `:ALL` selects every exported symbol (implicit, as in
  Rakudo).
* Import arguments (literal colonpairs and lists only):
  `use M` = DEFAULT + MANDATORY; `use M :a, :b` (or `:a :b`) = a + b +
  MANDATORY; `use M :ALL` = all; `use M ()` = MANDATORY; positional
  arguments (`use M <x>`, `use M 'x'`) = MANDATORY only, as Rakudo does
  without `sub EXPORT` (verified); a tag no symbol has (DEFAULT
  included) is "Error while importing from 'M': no such tag 'x'". Other
  argument forms (`:!a`, expressions) are compile errors.
* `sub EXPORT` is **Later**: a compile error in the module ("sub EXPORT
  is not supported yet; use is export"). (Rakudo silently ignores it
  after `unit module`, a trap `pkg check` also reports.)
* Imports are lexical (block scoped) and not transitive. A later import
  of the same name silently wins (Rakudo); importing a name the scope
  already declares, or declaring a name the scope imported, is
  `Redeclaration of symbol '&sack'.` (Rakudo, both orders).
* An exported variable is one container: the alias and the qualified
  name are the same global slot (Rakudo's `$v`/`$M::v`).
* Exported operators (`sub infix:<+++> is export`) are In for programs
  compiled on the host (the `use` hook below declares them, with their
  `is tighter/looser/equiv` traits, for the rest of the importing
  parse). The board REPL cannot recover their precedence from names, so
  importing one there is an error naming it.
* `BEGIN` and `constant` in modules run through the `Evaluator` like the
  program's. **(Simplified)** The evaluator sees only the prelude (and,
  in a REPL, earlier lines): an initialiser that calls a module's code
  runs in place when the module's mainline runs, as one that calls the
  unit's own subs already does today.

## Finding modules (host)

**Project root:** start at the directory of the program file (the
current directory for `-e`, the REPL and the tethered REPL) and walk up
to the first directory containing `microraku.lock` or `META6.json`; stop
without a match at a directory containing `.git` or at the filesystem
root, and then use the start directory. (`dist::find_project_root`, see
the interface.)

**Order** for a `use` in the program, in a module from `lib/`/`-I`/`use
lib`, or in the host REPL:

1. built-in modules (`Test`, `Board`, `GC` since ADR 0015, and pragmas):
   always the prelude's;
   a file for a built-in name in a search directory is an error ("lib/
   Test.rakumod would shadow the built-in module Test");
2. `use lib` directories, the last added first;
3. `-I DIR` directories (new `microraku` option, repeatable, in order;
   accepted by `--compile` and `--board` too);
4. `<project root>/lib`;
5. packages in `<project root>/microraku.lock`: the package whose
   `provides` has the name (at most one, `pkg` guarantees it), file
   `<project root>/.microraku/dists/<sha256>/<provides path>`; a locked
   package whose directory is missing is "MicroRaku::Led 1.0.0 is in
   microraku.lock but not installed: run `microraku pkg install`".

For a `use` inside a **package's** module the order is: built-ins, then
the package's own `provides`, then the `provides` of the packages in its
locked `depends` (no project `lib/`, `-I` or `use lib`: a package uses
only what its META6.json declares). Anything else is "MicroRaku::Led
uses Foo::Bar, which is not one of its dependencies (META6.json
depends)".

Module files are read as UTF-8, at most 1 MiB each; a nested `use`
depth over 64 is an error. A parse or compile error in a module names
that module's file (`===SORRY!=== Error while compiling
lib/Foo/Bar.rakumod`, as Rakudo does) and the `use` chain that loaded it. A module is identified by its resolved file
(directories) or by (package sha256, module name), so two `use`s of one
file load it once.

## The `use` hook (parser)

A `use` must change how the rest of the importing unit parses (exported
constants and sigilless names are *terms*: `ANSWER + 1` is not
`ANSWER(+1)`; exported operators are new operators), so loading happens
while parsing, as in Rakudo.

* `UseStmt` keeps its adverbs (`ver`, `auth`, `api` as strings; others
  kept for the error) instead of dropping them.
* `parser::ParseContext` gets a parse entry point taking
  `&mut dyn UseHook`; when a `use`/`need`/`import` statement has been
  parsed, the parser calls the hook, which returns the terms and
  operators to declare for the rest of the parse (an error aborts the
  parse at the statement). Without a hook (today's callers, the board),
  nothing changes.
* The host hook (crate `modules`) resolves the name, reads and parses the
  module with a fresh context and the same hook (recursion = depth-first
  loading; a module on the loading stack is the cycle error), caches the
  AST, computes the module's export table from its AST
  (`compiler::module_exports`, so parser and compiler agree), and
  returns the requested terms and operators. It also records `use lib`
  directories as the parser meets them.
* The board REPL's hook (`ports/common/runtime`) answers from names:
  sigilless exported names become terms; an exported operator is the
  error above.

## Compiling and linking (one image)

`compiler` gains `UnitKind::Module` and an entry point that compiles a
list of parsed modules (in init order) plus an optional program into
**one image** (one `ImageBuilder`, one global table):

* Each module unit compiles to an **init code object** (its top-level
  statements, no parameters). The program's main code starts by calling
  each init once, in order (`CLOSURE` + `CALL`), then runs the program.
  With no program (the host and tethered REPLs loading new modules), the
  main code only calls the new inits: a *module bundle image*.
* Per-unit compiler state (lexical scopes, aliases, the current package,
  the name → global map of unqualified names, prealloc tables) is reset
  for each unit, so no unit can reach another's private names.
* `?src` (below) records where each unit's code objects start, so
  run-time errors and backtraces name the module's file
  (`vm-core::Vm::trace_info` consults it; the image's `source` header
  stays the program's name).

**Global names** (U = the module's use-name, P = the package; for a
module U = P by the rule above; `sigil` is `&`, `$`, `@`, `%` or none
for types and constants):

| What | Global name | Flags | Holds the value |
| --- | --- | --- | --- |
| `our` symbol of package P | `<sigil>P::name` (`&Foo::Bar::baz`, `Foo::Bar::Inner`) | DEFINE, EXPORT | yes |
| exported `our` variable | `<sigil>U::EXPORT::<tags>::name` | DEFINE, EXPORT | no: a marker; the value lives in `<sigil>U::name` |
| exported sub, class, role, constant, enum value | `<sigil>U::EXPORT::<tags>::name` | DEFINE, EXPORT | yes (a copy of the `our` global's value when it is also `our`; changed in phase 1, see "Phase 1 as built") |
| module-private top-level lexical | `!U!<sigil>name` | DEFINE | yes |
| program top-level lexical | `<sigil>name` (as today) | DEFINE, EXPORT | yes |
| image metadata | `?dist ...`, `?use ...`, `?src ...` | DEFINE | never set |

`<tags>` is the symbol's tag set, sorted (ASCII) and joined with `,`
(`DEFAULT`, `DEFAULT,debug`, `MANDATORY`); tags are identifiers, so
`,` and `::` never occur in them, and everything after the tags'
`::` is the name (operator names such as `infix:<+++>` included). One
symbol therefore has exactly one value slot, which keeps variable
exports one container. **Importing** `use U :t` scans
`each_with_prefix("<sigil>U::EXPORT::")` for every sigil, keeps the
entries whose tag set meets the request, and aliases `<sigil>name` to
`<sigil>U::name` when that global exists, else to the marker entry
itself. The prelude's `Test` and `Board` compile under the same rules
(their names become `&Test::EXPORT::DEFAULT::ok`, `Board::Pin` plus the
marker `Board::EXPORT::DEFAULT::Pin`), so prelude modules, linked
modules and REPL-loaded modules are imported by one code path, on the
host and on the board.

**Image metadata** (DEFINE-only, so no name-map entry and no Rust heap;
one value word and one link word of RAM each; names in flash):

* `?dist <identity> sha256:<64 hex>` for every package that contributed a
  module, identity in canonical form
  (`MicroRaku::Led:ver<1.0.0>:auth<zef:microraku>`, `:api<X>` appended
  when set). Later, `INFO` can report the installed program's packages
  (`pkg list --board`) and a host can skip re-installing an identical
  image.
* `?use <Name>[ <args>]` for each top-level `use` of the program, with
  its import arguments as written in canonical form (`?use Board`,
  `?use Foo::Bar :debug`, `?use Foo::Bar ()`). The board's
  `program_uses` reads these instead of guessing modules from import
  entries (which fails for linked modules and multi-part names).
* `?src <offset> <path>` once per unit: the data-area offset at which
  the unit's objects begin (decimal) and its source name; a code object
  belongs to the entry with the greatest offset not above its own.
  Source names are never absolute host paths: project-relative for
  project files, as given for `use lib`/`-I`, and
  `<provides path> (<identity>)` for packages.

The verifier already accepts all of this (names are UTF-8 strings,
`DEFINE` is a known flag), so the format stays 1.1 and the install path
is unchanged.

## REPLs and the board

* **Host REPL and tethered REPL:** a line's `use` of a module not loaded
  in the session compiles the new modules into a module bundle image,
  loads and runs it (on the host VM, or sends it to the board like any
  REPL image), adds its exports to the session `Env`, then compiles the
  line. `use` persists across lines (ADR 0012); `CompileOptions::imports`
  becomes a list of (module, import arguments).
* **Standalone REPL on the board:** `use`/`need`/`import` find only the
  prelude's modules and the modules linked into the program image that
  the session's VM has loaded, i.e. in the session that continues after
  the installed program (ADR 0012 R10, seeded from `?use`). In a fresh
  session (`:new`, after `exit`) only the prelude's modules exist; the
  error says "Foo::Bar is not linked into this session: on the board,
  use finds the prelude's modules and those of the installed program
  (after it ran)". `use lib`, `:ver/:auth/:api` adverbs and exported
  operators are errors on the board. Compiling modules stored in littlefs
  is later work.

## Tests (phase 1)

* Unit tests: parser (adverbs kept, the hook called with the right
  statement, hook errors located), compiler (names table above, tags,
  MANDATORY, `()`, positional arguments, unknown tag, redeclaration both
  orders, later import wins, lexical scope of imports and of `need`,
  qualified visibility, transitive invisibility, exported variable is one
  slot, private names not reachable across units, init order, metadata
  globals, `?src`), `modules` (project root walk, search order and
  shadowing, built-in shadow error, extension order, cycle error text,
  missing-module text, package search restricted to depends, lock with a
  missing directory), `vm-core` (`trace_info` with `?src`), board
  runtime (`program_uses` from `?use`, the board hook's errors).
* Spec tests `t/spec/modules/*.raku` with fixtures in
  `t/spec/modules/lib/` (the implicit project `lib/` of those files) and
  one hand-made package project (`t/spec/modules/pkg-app/` with a
  `microraku.lock` and a committed `.microraku/dists/<64 hex>/` tree; the
  compiler never checks the sha256, so it need not be real).
* Difftests against Rakudo: `t/diff/modules-*.raku` with `use lib
  't/diff/lib'` (difftest runs both implementations from the repo
  root): tags, MANDATORY, `()`, positional args, `need`/`import`,
  qualified `our`, exported class/constant/variable, init order with a
  diamond, later-import-wins. Negative cases (transitive invisibility,
  unknown tag, redeclaration, cycles) need `EVAL` on Rakudo's side, which
  is out of profile, so they are spec tests that expect the compile error.
  Rakudo writes `.precomp/` next to the modules: `.gitignore` gets
  `.precomp/`.
* QEMU: `t/qemu/modules.raku` with `t/qemu/lib/` (exercises `--compile`
  of a linked image and init order on the M33; its icount is a new
  budget).
* REPL transcripts (`t/repl`): `use` of a lib module on the host and
  tethered REPLs; on the board, a transcript that uses a linked module
  after the installed program (targets: board) if the runner can arrange
  it, else a `crates/tether` end-to-end test on the simulated board.
* Budgets (dated 2026-12-03 comments): the prelude blob (the Test/Board
  renames add roughly 0.5 KB of names), the booted VM's Rust heap (longer
  exported names in the name map), the new QEMU icount.

## Phase 1 as built (2026-12-03)

Implemented in `parser` (adverbs kept, `UseHook`, `use M :a :b`),
`compiler` (`module.rs`: names, imports, `compile_linked`), `modules`
(new), `vm-core` (`?src` in `trace_info`), `port-host` (`-I`, programs and
the REPL through `modules`), `tether` (the front end and the tethered REPL
through `modules`, `session::main_with` for `-I`) and the board runtime
(`?use`, the board's `use` hook). The bytecode format, the verifier and the
install path did not change; `ImageBuilder` gained a read-only
`data_end()` for `?src` offsets.

**Review recommendations adopted** (critic 1, module semantics; critic 2,
package manager, where it touches phase 1):

* *Multis* (c1 #1). `is export` on a proto or on any candidate exports the
  one dispatcher under the union of the tags (`module_exports` and the
  compiler agree). An imported multi that meets a visible routine of the
  same name (a builtin such as `abs`, an earlier import, a local multi) is
  a compile error, "Cannot import multi &abs from Abs: ... MicroRaku does
  not merge multi candidates from several places yet" (Simplified in
  PROFILE), never a silent shadow. Merging candidates across modules is
  later work.
* *Compile-time knowledge across units* (c1 #2). The compiler records a
  `SymInfo` per module global it defines (`Sub { rw, multi }`, `Const`,
  `Class` with its MMIO register map) and returns it with the image
  (`Linked::info`); a host keeps it in `Env` (`Env::add_info`,
  `Globals::info`). Importers fold exported constants (`Loc::Const`), so
  `is address(SIO-BASE)` with an imported constant compiles
  (`t/qemu/modules.raku`), pass containers to exported `is rw`
  parameters, and keep the static MMIO path of an imported MMIO class.
  Exported constants and enum values also get globals (qualified names,
  REPLs, the board). A board knows names only (`Globals::info` is
  `None`): there, imported constants are globals and `is rw` imports copy.
* *One file per module name* (c1 #3, c2 #4). A name that resolves to two
  files in one compile is an error naming both and the chain that loaded
  the first ("MicroRaku::Timing resolves to two files in one program").
  A Cargo-`[patch]`-style override is later work.
* *Difftest oracle* (c1 #4). References run with
  `RAKUDO_NO_PRECOMPILATION=1` (mainline output once, no `.precomp/`), and
  the reference cache key includes every file under the program's
  `t/diff/lib` (`xtask difftest`). `.precomp/` is in `.gitignore` anyway,
  for people running `raku -Ilib` by hand.
* *`my` variables* (c1 #5): `my $x is export` is Rakudo's error; a `my
  class` keeps its qualified `.^name` (`Shapes::Basics::Hidden`).
* *Several packages per file* (c1 #6) replace "at most one top-level
  package": every package a module file declares is named U or `U::...`,
  and U itself is declared unless the file declares no package (then the
  file is the package U and an explicit `our` is an error).
* *Nested `is export`* (c1 #7) exports to the unit's table, as in Rakudo;
  `method ... is export` is an error (Later).
* *When imports apply* (c1 #8). A block's `use`/`need` statements are
  handled before its other declarations: the imports apply to the whole
  block, statements before the `use` and the block's subs included, and
  the last import of a name wins (`t/diff/modules-later-wins.raku`
  matches Rakudo). Terms and operators still parse only after the `use`.
  `import` of a package the unit declares waits for its statement.
* *Tag errors* (c1 #9): only explicitly requested tags error, `:ALL`
  included when the module exports nothing.
* *Low items* (c1 #10): adverbs on `Test`/`Board` are an error ("Could not
  find Test:ver<1.2> in: ... has no version, auth or api"); `?use` records
  `need` (`?use need Foo`) and `import`; `no Foo` of a non-pragma is
  Rakudo's "Don't know how to 'no Foo' just yet"; a non-literal `use lib`
  says the project's `lib/` is searched automatically; `.pm` is accepted
  in `provides` by the phase-1 lock reader, as in directories (phase 2
  must agree); the implicit project `lib/` is a Simplified PROFILE row and
  a known divergence; parse-time terms are not lexical (`ParseContext`
  is flat), documented here.
* *Name-map cost* (c1 #10). Export entries of subs, classes, roles and
  constants hold the value (a copy when the symbol is also `our`, kept in
  step by the compiler's "mirror" stores), so only `our` variables need
  marker entries and the importer never looks a second name up.
* *The lock is untrusted input* (c2 #3, phase-1 side): before any path is
  joined, the lock reader checks that `sha256` is 64 lowercase hex digits,
  `sha1` is 40 hex digits and the `path` basename, `provides` keys are
  module names and their paths relative, `/`-separated, without empty,
  `.` or `..` parts, in `[A-Za-z0-9_./-]`, ending in `.rakumod`, `.pm6` or
  `.pm`; auths are `zef:NAME`; every `depends` identity is locked; no
  module is provided twice. Checking locked auths against the trust list
  is phase 2's (`pkg install`).
* *Project root walk* (c2 #10): `.git` stops the walk whether it is a
  directory or a worktree's file; so do `$HOME` and a directory the user
  does not own (Unix), and the implicit `lib/` of a root the user does not
  own is not searched (a shared `/tmp` cannot supply modules).

**Rejected or deferred:**

* Merging multi candidates across modules (c1 #1, "merge"): an error
  instead (above), because the prelude's dispatcher has no candidate
  ordering across closures yet.
* Verifying `.microraku/dists/<sha256>/` in the compiler (c2 #9): the
  compiler trusts the cache `pkg install` wrote; `?dist ... sha256:<hex>`
  records the tarball hash from the lock (what was installed), not a
  check of the files. A per-file manifest is phase 2's choice.
* The board's REPL refusing exported operators: it declares them instead,
  with their precedence, from a new `?op <U> <operator> [<rel> <other>]`
  global (DEFINE, EXPORT) per exported operator. Without it `1 ~~~ 2`
  parsed as `1 ~~ ~2` and ran silently (seen in the simulator); with it
  the board parses exactly as the host.

**Other changes from the text above:**

* `?mod <U>` (DEFINE, EXPORT) marks every module an image defines (also
  the prelude's `Test` and `Board`): `Globals::is_module` is how the
  compiler, on the host and on a board, knows a module exists, decides
  qualified-name visibility ("Could not find symbol '&x' in 'Base'", also
  for a loaded module without that `our` symbol) and accepts `use` of a
  module that exports nothing.
* A REPL line that uses new modules is itself the linked image (its
  modules' inits, then the line), not a separate bundle image;
  `compile_linked(.., None, ..)` still builds a bundle. *(Changed in
  "Review fixes": the line's new modules run first, as a bundle.)*
* `?use` holds canonical specs (`Foo`, `Foo :a :b`, `Foo ()`, `need Foo`);
  `CompileOptions::imports` stays a list of strings, now of these specs.
  The board seeds its continuing REPL's parse context from them (terms and
  operators), so the session after the installed program parses as the
  program did.
* The init calls are attributed to the program's first `use` line in
  backtraces; frames inside modules name the module file through `?src`.
* `dist` had not landed: `modules::project` implemented the subset phase 1
  calls with the same names (`find_project_root`, `Lock::read`,
  `LockedPackage::{identity, dir}`, `VersionSpec::accepts_rakudo`) and
  became a re-export of `dist` in the merge ("Both phases merged").
* On the board's REPL, qualified names are not checked against what the
  session loaded (unchanged from above), and `use` of a module whose
  exported operator lacks an `?op` (an image from before this change) is
  an error naming the operator.

**Measured** (2026-12-03, `just test-qemu` and `just budgets`; dated in
`budgets.toml`): the prelude blob +688 B (61,216; the estimate was about
0.5 KB); the booted VM's Rust heap 47,456 B, leaving 34,464 B free (above
the 32 KiB program headroom); vm-boot +0.7% instructions, programs +0.0%
to +1.7%; the tether firmware with the compiler +25,880 B (603,384 of the
768 KiB design ceiling: the board compiler's import machinery and the
REPL's `use` hook, far above the ADR's names-only estimate); the board
REPL's compile +7.2% instructions; `t/qemu/modules.raku` 215,407
instructions (new budget). The Pico 2 firmware was not rebuilt or
measured (tier 2).


---

# Phase 2: `microraku pkg`

## Phase 2 changes after review (2026-12-03)

The package-manager review (critique 2) found that two premises above were
wrong (a dist identity does not determine a tarball; GNU tar reads a `:`
in an archive path as a remote host) and that the lock and the trust
rules were under-guarded. The sections below are amended in place; this
list records what changed and why. Implemented in `crates/dist`,
`crates/pkg`, user guide `docs/packages.md`.

Adopted:

* **One identity, two tarballs.** 7 dist strings in the index have two
  `path`s (two different SHA-1s; Sparky's both download). Replaces "the
  first entry wins": such an identity is **not installable** unless
  `microraku.lock` pins one of its paths; an unchanged locked identity
  always keeps its locked path and sha256 (`update` warns if the registry
  now lists another tarball); a 404 for a locked tarball is "removed from
  the registry", and `update` warns about locked identities that vanished
  from the index.
* **tar reads the archive on stdin** (`tar -tzf -`, `tar -C DIR -xzof -`),
  for GNU tar and bsdtar alike; **curl gets `-q` first** (no `.curlrc`),
  `--speed-limit 1024 --speed-time 30` and a generous `--max-time 900`
  instead of a fixed 120 s, and `--` before the URL.
* **The lock is untrusted input.** `dist::Lock::parse` validates values,
  not only syntax: name, version, auth, api, registry path, `sha1` (40 hex,
  = the path's basename), `sha256` (64 hex), canonical `depends`
  identities that name locked packages, `provides` by the index rules,
  unique distribution and module names and sha256s. `pkg install` checks
  every locked auth against the project's trust list (an error, never a
  silent re-resolve) and checks the archive's `META6.json` against the
  lock's name, version, auth, api, `min-version`, `provides` and
  dependencies.
* **Module names belong to the distribution named after them**: a
  `provides` key is the dist name or starts with `<dist name>::`. A
  dependency resolves through names and `provides` together; more than
  one distribution is an ambiguity error. Without `:auth`, the official
  tier wins over project-trusted auths (zef's "groups" idea), so a trusted
  auth cannot hijack or block an official name; two project-trusted auths
  remain an ambiguity error. A non-default `MICRORAKU_PKG_INDEX` prints a
  warning that its auths are trusted as they are.
* **Versions keep their text.** `Version` compares padded but prints as
  written (`0.5` and `0.5.0` are equal and print differently); two
  candidates with equal versions and different text are an ambiguity
  error; leading zeros are rejected. `pkg add` writes `:api<A>` when the
  dist has an api. A `*` inside a `depends` spec (`1.2.*`) is an error,
  because zef's padding gives it a surprising meaning (`1.*` does not
  accept 1.2.3); `accepts_zef` still implements the padding and the
  Rakudo-generated table (`t/pkg/versions.tsv`, by
  `tools/pkg-versions-table.raku`) has those rows.
* **The index cache is one file** replaced atomically, with a schema
  number (a newer filter refetches without `If-None-Match`); a cache that
  does not parse is ignored. `add` and `update` always revalidate (a 304
  is free), `search` keeps the one-hour TTL, `install` with a good lock
  reads no index. A JSON or validation error inside one index element
  makes that entry not installable, not the whole index invalid.
* **Network default-deny in code.** The library takes a `&dyn Fetcher`;
  only the CLI builds the curl transport, which refuses `https://` when
  offline. The end-to-end tests set the index, mirror, cache, `HOME` and
  `XDG_CACHE_HOME` per command. The flake gains `curl` and `libarchive`
  (bsdtar); the extraction tests run with bsdtar too when it is on PATH;
  the curl test fails rather than skips without curl. Size, count and time
  limits are injectable (`pkg::settings::Limits`), so tests use small ones.
* **Installed files are verified.** Each `dists/<sha256>/` holds
  `.microraku-files` (SHA-256 and path of every stored file).
  `LockedPackage::verify_installed` checks it; `pkg install` repairs a
  damaged directory; the compiler may call it too.
* **Project root walk**: `.git` as a file (worktrees) stops it too; it also
  stops at `$HOME` and before a directory owned by another user than the
  start directory's owner (Unix).
* **Extraction details**: Zeco's root rule stated exactly; `provides`
  paths limited to `[A-Za-z0-9_./-]`, no Windows device names, no
  case-folded collisions; `.pm` allowed in `provides` (as in directory
  search); the `tar -t` check is called advisory, the `lstat` walk is the
  defence.
* **No automatic pruning** (it deleted another branch's packages): `pkg
  prune` is a new command.
* **CLI**: `--ver/--auth/--api` for `pkg add`; `--trust` is saved only when
  the command succeeds; `pkg update --dry-run`; `pkg check` takes an
  optional compile hook (`pkg::cli::main_with`) that port-host can wire to
  `modules` (not connected yet: see "Both phases merged").
* SHA-1/SHA-256 live in `dist` (not `pkg`), so the compiler side can verify
  installed files without the package manager.

Rejected:

* **curl `--remove-on-error`**: needs curl 7.83 (2022), newer than some
  supported systems' curl; `pkg` always downloads into its own temporary
  file and deletes it on any error, which has the same effect.
* **A reserved `source` key in the lock**: the lock's `version = 1` already
  gates format changes (a newer format is a clear "upgrade microraku"
  error), and writing a custom index's location into a committed file
  would leak local paths.
* **In-process gzip/tar instead of the `tar` subprocess**: the brief
  prescribes tar as a subprocess; with the archive on stdin and the walk
  after extraction it is safe on GNU tar and bsdtar (both tested). Kept as
  later work.
* **A per-user tarball cache now**: later work, as before.

## Project files

* **Manifest:** the project's own `META6.json`. `pkg` reads and writes
  `depends` and the `microraku` object; it keeps every other key, the
  key order and number spellings, and rewrites the file with two-space
  indentation and a final newline (atomically: temporary file + rename).
  `pkg add` creates a minimal one when none exists (`name` = the
  directory's name, `version` `0.0.1`, `description` `""`, `provides`
  `{}`, `depends` `[]`, `microraku` `{"min-version": <this version>}`)
  and says so.
* **`microraku` object:** `"min-version"` (required in a package, a
  version string, compared with this MicroRaku's version = the workspace
  version, `0.1.0` today); `"trust"` (root project only: a list of auths
  trusted besides the official one); unknown keys are ignored (`pkg
  check` warns).
* **Lock:** `<root>/microraku.lock` (below). Commit it.
* **Cache:** `<root>/.microraku/`: `dists/<sha256>/` (installed packages:
  `META6.json` and the `provides` files only), `tmp/` (staging on the
  same filesystem), `.lock` (an exclusive `File::lock` held by mutating
  commands), `.gitignore` containing `*` and `CACHEDIR.TAG`, both written
  by `pkg` so the directory ignores itself (advice in `docs/packages.md`:
  commit `META6.json` and `microraku.lock`, never `.microraku/`).
* **Index cache (per user):** `$MICRORAKU_PKG_CACHE`, else
  `$XDG_CACHE_HOME/microraku`, else `~/.cache/microraku` (macOS
  `~/Library/Caches/microraku`, Windows `%LOCALAPPDATA%\microraku`):
  `index/360.zef.pm.json`, one file replaced atomically: `{"schema",
  "url", "etag", "fetched" (UTC seconds), "entries"}` (the filtered
  MicroRaku entries, as the index has them). *(Changed: one file instead
  of three, with a schema number.)*

## Index, filtering, versions

* Source: `https://360.zef.pm/`. `add` and `update` always revalidate it
  with `If-None-Match` (sent only when the cache parsed and has the
  current schema); `304` keeps the cache. `search` revalidates only a
  copy older than one hour (zef's `auto-update`). `install` with a good
  lock never needs the index. *(Changed: the TTL applies to `search`
  only.)*
* Kept entries: `name` matches `MicroRaku::` + identifier parts, **and**
  `microraku` is an object whose `min-version` is a version string. Each
  kept entry is then validated; an invalid one is *not installable* (and
  `add`/`search --verbose` say why) rather than an error for the whole
  index: `version` matches `N(.N)*` (no `v`, no alpha, no `*`); `auth`
  matches `zef:[A-Za-z0-9._-]+`; `api` is absent, `null`, or a number or
  string that is a version (`1` and `"1"` are the same); `path` matches
  `[A-Za-z0-9_.-]+(/[A-Za-z0-9_.-]+)*/[0-9a-f]{40}\.tar\.gz` with no `.`
  or `..` component; `provides` is a non-empty object (at most 256
  modules) whose keys are `MicroRaku::` names (never a built-in) equal to
  the dist name or starting with `<dist name>::`, and whose values are
  relative paths of `[A-Za-z0-9_./-]` (`/`-separated, no empty, `.` or
  `..` component, no component starting with `-` or ending with `.`, no
  Windows device name, ending in `.rakumod`, `.pm6` or `.pm`, no two equal
  when case is ignored); `depends` follows the dependency rules. A JSON
  error inside one element (a duplicate key) makes that entry not
  installable. One identity listed with two different `path`s is not
  installable unless the lock pins one of them. *(Changed: the namespace
  rule, the path characters, `.pm`, and duplicates; was "the first entry
  wins".)*
* Download URL: mirror (default `https://360.zef.pm/`) + `path`.
* **Versions** (`dist::Version`): numeric parts without leading zeros;
  comparison pads with zeros (`1.2` = `1.2.0`); the text is kept as
  written and printed as written. **Specs** (`dist::VersionSpec`): parts
  that are numbers or `*`, optional trailing `+`, or a lone `*`; in
  `depends`, a `*` part inside a longer spec is an error.
  - `accepts_rakudo(v)` (source `use :ver<>`): for each spec part, `*`
    matches anything; otherwise compare with v's part (0 when v is
    shorter); the first difference decides: true only with `+` and v's
    part greater; all equal is true. (Matches the Rakudo table above.)
  - `accepts_zef(v)` (`depends`): a lone `*` accepts anything; otherwise
    pad the shorter of spec and v with zeros, then `accepts_rakudo`. So
    `1.2` accepts `1.2` and `1.2.0` but not `1.2.3`; `1.2+` accepts `1.2.3`
    and `2.0`; `1.*` does not accept `1.2.3` (zef's quirk: the spec becomes
    `1.*.0`).
  - `api` uses the same matchers; an absent spec api matches any; a spec
    api other than `*` does not match a dist without an api.
  - Both matchers are tested against `t/pkg/versions.tsv`, 483 rows plus
    225 `cmp` rows generated with Rakudo 2026.09 and zef's matcher code.

## Dependency rules

* Forms: an array of strings; a hash `{"runtime": {"requires": [...]}}`
  (only `runtime.requires` counts: `build`, `test`, `recommends` and the
  top-level `build-depends`/`test-depends` are ignored, since MicroRaku
  never builds or tests dependencies); an array element may be a spec
  object `{"name", "ver"|"version", "auth", "api"}`. `from`, `any`, and
  any other key or shape are errors.
* Spec strings: `Name(:key<value>)*`, keys `ver` (or `version`), `auth`,
  `api`; `from` is an error ("MicroRaku packages cannot depend on
  programs or native libraries"); other keys are errors.
* Allowed names: `MicroRaku::...`; `Test`, `Board` and `GC` (ADR 0015)
  are built in: accepted bare (adverbs on them are errors) and never fetched. Anything
  else: "MicroRaku::Foo depends on JSON::Fast, which is not a MicroRaku
  distribution: MicroRaku packages may depend only on MicroRaku::
  distributions and the built-in Test, Board and GC".
* A spec matches a candidate whose dist `name` equals it or whose
  `provides` has it (S22: `depends` names compilation units), considered
  together within the trust tier chosen (below); more than one
  distribution is an ambiguity error. *(Changed: names and `provides`
  together, so a trusted auth cannot take a module name over by
  publishing a dist named after it.)*

## Trust and resolution

* Trusted auths: `zef:microraku` (official) plus the root `META6.json`'s
  `microraku.trust`. Dependencies' own `trust` lists are ignored.
  `add`/`update` accept `--trust AUTH` (repeatable), which adds AUTH to
  `microraku.trust`. A spec naming an untrusted auth, or a name only
  untrusted auths publish, is "MicroRaku::Blinky: no trusted
  distribution matches (zef:mallory has 0.3.0; trusted: zef:microraku);
  rerun with --trust zef:mallory if you trust it". Trust applies to
  transitive dependencies too, with the dependency chain in the message.
* Candidates for a spec: matching name/provides → **trusted auths only**:
  the spec's `:auth` (which must be trusted), else the official tier when
  it has a match, else the project-trusted tier → `accepts_zef` on version
  and api → `min-version` ≤ this version (otherwise
  "MicroRaku::Blinky:ver<0.2.0>:auth<zef:microraku> needs MicroRaku 0.2.0
  or newer; this is 0.1.0") → highest api, then highest version (zef's
  order); equal versions with different text are an ambiguity error. Two
  project-trusted auths left for one name is an ambiguity error asking
  for `:auth<...>`. *(Changed: the official tier first.)*
* One version per dist name and one dist per module name in a project
  (they link into one image). Resolution is a deterministic fixpoint
  without backtracking: collect the constraints on each name, pick the
  highest candidate satisfying all of them, repeat until nothing
  changes (bounded; oscillation or an empty intersection is an error
  that lists the requirements and who made them).
* Locked versions are kept when they still satisfy the constraints
  (`add`, `install`); `update` releases them. A locked entry is never
  satisfied by another auth, and an unchanged locked identity keeps its
  locked tarball.
* `install` uses the lock as it is when every `depends` entry is met by a
  locked package, every locked package is reachable and fits this
  MicroRaku; otherwise it resolves again (`--frozen`: an error). A locked
  auth the project does not trust is always an error.

## `microraku.lock`

A strict TOML subset written only by `pkg` (`dist::Lock::to_text` is the
canonical writer; readers accept exactly: `#` comments, blank lines,
`key = "string"`, `key = ["string", ...]` on one line, `[[package]]`,
`[package.provides]`, quoted keys in `provides`; strings are TOML basic
strings with the escapes `\\ \" \n \t \uXXXX`; unknown keys, duplicate
keys and a `version` other than 1 are errors). Hashes are shortened with
`...` here; the file holds all 40 and 64 lowercase hex digits.

```toml
# microraku.lock: written by `microraku pkg`. Commit it; do not edit it.
version = 1

[[package]]
name = "MicroRaku::Blinky"
version = "0.2.0"
auth = "zef:microraku"
path = "M/IC/MICRORAKU_BLINKY/7b60...13.tar.gz"
sha1 = "7b60...13"
sha256 = "2b4f...41"
min-version = "0.1.0"
depends = ["MicroRaku::Timing:ver<1.0.1>:auth<zef:microraku>:api<1>"]

[package.provides]
"MicroRaku::Blinky" = "lib/MicroRaku/Blinky.rakumod"

[[package]]
name = "MicroRaku::Timing"
version = "1.0.1"
auth = "zef:microraku"
api = "1"
path = "M/IC/MICRORAKU_TIMING/8bf8...e7.tar.gz"
sha1 = "8bf8...e7"
sha256 = "9925...e5"
min-version = "0.1.0"
depends = []

[package.provides]
"MicroRaku::Timing" = "lib/MicroRaku/Timing.rakumod"
"MicroRaku::Timing::Ticks" = "lib/MicroRaku/Timing/Ticks.rakumod"
```

Packages are sorted by name; keys appear in the order shown (`api` only
when set); `depends` holds the canonical identities of the locked
packages this one depends on (sorted; with `:api<X>` when the dependency
has an api, as every canonical identity does); `provides` keys are
sorted. `sha1` must equal the `path` basename; `sha256` is over the
tarball bytes. Any mismatch between a download and the lock fails the
command and changes nothing. The reader validates every value (see
"Phase 2 changes after review"); the full example is
`t/pkg/lock/example.lock`. *(Changed: the example's `depends` gained
`:api<1>`; it was not canonical.)*

## Fetching and extracting

* **curl** (argument arrays, never a shell): `curl -q --fail --silent
  --show-error --location --max-redirs 5 --proto =https --proto-redir
  =https --connect-timeout 15 --speed-limit 1024 --speed-time 30
  --max-time 900 --max-filesize <limit> --write-out %{http_code}
  [--header "If-None-Match: <etag>"] --dump-header <hdr> --output <tmp> --
  <url>` (`-q` first: no `.curlrc`). The ETag is read from our own cache
  and used only if it is printable ASCII without CR/LF. Limits: index 64
  MiB, tarball 8 MiB (seen: 11-86 KB), both re-checked after the
  download. `file://` URLs (fixtures) use `--proto =file`; plain paths are
  copied without curl. A 404/410 is "removed from the registry". curl
  missing: "curl not found on PATH (needed to download packages)".
  *(Changed: `-q`, the speed limit instead of a 120 s total, `--`.)*
* **Verify before extracting:** `sha1(tarball)` = the path's basename,
  else "...: the download does not match its content address"; compute
  `sha256` and compare with the lock when there is one; the first bytes
  are the gzip magic; the gzip trailer's uncompressed size (ISIZE) is at
  most 64 MiB.
* **tar**, with the archive on stdin (a `:` in a path is a remote host to
  GNU tar): list first (`tar -tzf -`, stdout capped at 1 MiB): at most
  10,000 entries, no absolute name (also `C:`), no `..` component, names
  at most 1024 bytes; this check is advisory (GNU tar escapes names,
  bsdtar does not, links' targets are not listed). Extract into a fresh
  directory under `.microraku/tmp/` with `tar -C <dir> -xzof -` (`-o`: no
  ownership changes, in GNU tar and bsdtar), killed after 60 s or when the
  directory grows past 64 MiB or 10,000 entries (polled every 50 ms).
  Then walk it with `symlink_metadata` (never following links), the real
  defence: any symlink, hard link (`nlink > 1`, Unix only: std has no
  link count on Windows), device, FIFO or socket rejects the package
  ("...: the archive contains a symbolic link (dist/lib/x); refusing to
  install"), and size and count are checked again. `MICRORAKU_PKG_TAR`
  names another tar. *(Changed: stdin.)*
* **Locate and check:** `META6.json` is a regular file at the extracted
  root, or the root holds exactly one entry, a directory holding
  `META6.json` (Zeco's rule: fez's `dist/`, mi6's `Name-Version/`, flat);
  its `name`, `version` (as text), `auth`, `api`, `microraku.min-version`,
  `provides` and dependencies equal the index entry's (or agree with the
  lock); every `provides` path passes the rules above and names a regular
  file inside that root (checked component by component, no link
  followed).
* **Store:** copy `META6.json` and each `provides` file (regular files, at
  most 1 MiB each, written fresh with default permissions) into
  `.microraku/tmp/<random>/` with `.microraku-files` (`<sha256>  <path>`
  per file), then rename it to `.microraku/dists/<sha256>/`. An existing
  target is kept when its file list verifies, else replaced. The
  extraction directory is removed (made writable first: an archive can
  hold read-only directories; `remove_dir_all` does not follow links).
  Unreferenced `dists/<64 hex>/` directories are deleted only by `pkg
  prune`. *(Changed: the file list; no automatic pruning.)*

## JSON and hashes

* JSON (`pkg::json`): RFC 8259, strict (no comments, trailing commas,
  NaN), UTF-8 validated, `\u` escapes with surrogate pairs (a lone
  surrogate is an error), numbers kept as their source text (so `1.0`
  stays `1.0` when META6.json is rewritten), objects keep key order and
  reject duplicate keys, depth at most 64, a string at most 1 MiB. A
  pull reader walks the index's top-level array one element at a time,
  checking each element's syntax without building it and returning its
  source text; only elements whose text mentions `MicroRaku` (at most 4
  MiB each) are parsed, and kept when `name` starts with `MicroRaku::` and
  `microraku.min-version` is a string. A writer for META6.json and the
  filtered index cache.
* SHA-1 and SHA-256 (`dist::sha`, so the compiler side can verify
  installed files), FIPS 180-4, streaming, tested with the FIPS vectors
  (`""`, `"abc"`, the 448-bit message, one million `a`) and against
  fixture tarballs. *(Changed: in `dist`, not `pkg`.)*

## Commands

All take `--offline` (also `MICRORAKU_PKG_OFFLINE=1`: never download over
the network; `file://` URLs and paths still work; missing data is an
error, e.g. "no package index is cached ... and --offline is set").
Exit status 0 success, 1 failure, 2 usage. Mutating commands hold
`.microraku/.lock`, download and store first, and write `microraku.lock`
and `META6.json` last, so a failure changes neither.

| Command | Does |
| --- | --- |
| `pkg add SPEC... [--ver V] [--auth A] [--api A] [--trust AUTH]...` | resolve SPEC with the existing lock kept, fetch, write the lock, then add to `depends` `Name:ver<X+>:auth<A>` (plus `:api<N>` when the dist has one; X, A, N as resolved) unless SPEC gave its own adverbs, which are kept; `--ver/--auth/--api` add adverbs to a single SPEC without shell quoting; `--trust` is saved only on success |
| `pkg install [--frozen]` | make `.microraku/` match the lock (repairing damaged directories); if the lock is missing or does not satisfy `depends`, resolve and write it (`--frozen`: fail instead, for CI) |
| `pkg update [NAME...] [--trust AUTH]... [--dry-run]` | revalidate the index, re-resolve all (or NAME and what only it needs), write, install; warn about locked identities gone from the index; `--dry-run` prints the changes only |
| `pkg remove NAME...` | drop from `depends` and drop the lock entries nothing needs any more (no index needed) |
| `pkg prune` | delete `dists/<sha256>/` directories the lock does not name *(new)* |
| `pkg list` | the locked packages as a tree: name, version, auth, tier (official/trusted), `api` |
| `pkg search [TERM] [--all] [--verbose]` | MicroRaku entries whose name, description or tags contain TERM (case-insensitive), newest version per (name, auth), tier shown; `--all` includes untrusted auths, `--verbose` lists not-installable entries and why |
| `pkg check [DIR]` | for authors: DIR's META6.json as a publishable MicroRaku package: the name and `provides` rules, files present, `microraku.min-version` present and not newer than this version, `version` numeric, auth form, the dependency rules (warning for a `MicroRaku::` dependency without `:auth<>`), `sub EXPORT` after `unit module` |

**Environment** (tests and mirrors): `MICRORAKU_PKG_INDEX` (an `https://`
or `file://` URL or a path to an index JSON array; read directly, no
ETag cache), `MICRORAKU_PKG_MIRROR` (base URL or directory for tarball
`path`s), `MICRORAKU_PKG_CACHE`, `MICRORAKU_PKG_OFFLINE`,
`MICRORAKU_PKG_TAR`. The justfile exports `MICRORAKU_PKG_OFFLINE=1` for
every recipe, so a test that forgets the overrides fails instead of
reaching the network; the `pkg` library additionally never builds the
curl transport itself (tests pass a `&dyn Fetcher`).

## Publishing (`docs/packages.md`)

Authors publish with `fez upload` unchanged (fez checks `version` and
the auth; the server keeps our `microraku` key in the index verbatim).
The guide covers a package's `META6.json`:

```json
{
  "name": "MicroRaku::Blinky",
  "description": "Blink patterns for an LED",
  "version": "0.2.0",
  "auth": "zef:alice",
  "raku": "6.d",
  "license": "Artistic-2.0",
  "provides": { "MicroRaku::Blinky": "lib/MicroRaku/Blinky.rakumod" },
  "depends": ["Board", "MicroRaku::Timing:ver<1.0+>:auth<zef:microraku>"],
  "microraku": { "min-version": "0.1.0" }
}
```

and `pkg check`, testing a package locally (its tests find `lib/`
through the project root; `use lib '../MicroRaku-Blinky/lib'` from an
application), the trust tiers (users must `--trust zef:alice`), that a
release is permanent after 24 h, and that `MicroRaku::` dists do not run
on Rakudo. For users: `add`/`install`/`update`, what to commit, offline
use. The official `zef:microraku` org is the maintainers' to register
(agents never register accounts or upload); until it exists no package
is official, and if the name turns out to be taken, the official auth
constant changes before release.

## Tests (phase 2)

* Unit tests: JSON (RFC 8259 cases, hostile inputs: deep nesting, huge
  strings, lone surrogates, duplicate keys, invalid UTF-8, the streaming
  reader on a generated multi-megabyte index), SHA vectors, `Version` and
  `VersionSpec` against a table generated once with Rakudo (both
  matchers), identity parsing and printing, lock round trip and every
  reader error, index filtering and validation (each rule, including the
  real-world shapes above: numeric `api`, absolute `provides`, `v`
  versions), dependency rules, trust filtering before version choice,
  resolution (diamonds, conflicts, oscillation bound, locked versions
  kept), curl argument construction, extraction safety with hostile
  tarballs built in the test (`..` names, absolute names, symlink to
  outside, symlink to inside, hard link, FIFO, a gzip bomb by ISIZE and
  one that lies about ISIZE, too many entries, META6.json in two
  top-level dirs, `provides` escaping the root or through a link, name
  mismatch with the index), the atomic store and pruning.
* Fixtures: `t/pkg/src/<dist>-<version>/` (synthetic packages:
  `MicroRaku::Blinky` 0.1.0 and 0.2.0 using `Board` and depending on
  `MicroRaku::Timing`; `MicroRaku::Timing` 1.0.1 with `api` 1; a
  `zef:mallory` `MicroRaku::Blinky` 9.9.9; one needing a newer
  MicroRaku) and `t/pkg/app/` (an application: `META6.json`, `main.raku`
  that blinks GPIO 25 through `MicroRaku::Blinky` and prints a line per
  step). `pkg::fixture` writes deterministic `.tar.gz` files (a tar writer
  and gzip with stored deflate blocks, fixed mtime/owner/order, the
  same bytes on every platform) and the matching index JSON;
  `cargo run -p xtask -- pkg-fixtures --out DIR` runs it for scripts.
  Nothing binary is committed (`t/pkg/.gitattributes` keeps line endings,
  so the hashes are the same on every checkout). The fixture index also
  holds non-installable real-world shapes (another ecosystem's names, a
  `v` version, absolute `provides`, a non-MicroRaku dependency, a
  `from<bin>` alternative, an entry without the `microraku` key).
* Library tests (`crates/pkg/tests/commands.rs`, `extract.rs`): every
  command through `pkg::commands` with the offline transport; hostile
  archives with the real tar (and bsdtar when on PATH).
* End-to-end (`crates/port-host/tests/pkg.rs`): the CLI against the
  generated registry in a temp dir (`MICRORAKU_PKG_INDEX`/`MIRROR`
  paths), then `microraku main.raku` in the app using the installed
  package (it skipped itself until phase 1 landed; see "Both phases merged"); one
  test goes through curl with `file://` URLs (it fails without curl).
* Tier 2 (`tools/run-hw` step 7, done in the merge): copy `t/pkg/app` to a
  temp dir, `pkg install` from the generated registry, run `main.raku`
  on the host and with `microraku --board PORT main.raku` (same stdout
  and exit status, as for other programs), then `--install` it, check
  `--info` names it, and restore the board's previous program as the
  runner already does for `blink.raku`.

---

# Both phases merged (2026-12-03)

The two phases were built in parallel and merged into one tree; what
changed in the merge:

* `modules::project` is no longer a stand-in: it re-exports `dist`
  (`Lock`, `LockedPackage`, `Version`, `VersionSpec`, the file names) and
  keeps only two compiler-side helpers: `find_project_root` runs
  `dist::find_project_root` on the canonical start directory and
  expresses the result from the start (messages keep relative paths, as
  before), and `owned_by_me` guards the implicit `lib/`.
* The compiler calls `LockedPackage::verify_installed` before it reads a
  package's file (the `.microraku-files` list `pkg` writes, with each
  file's SHA-256) and opens the file with `dist::lock::regular_file_under`
  (no link followed). A changed or missing installed file is a compile
  error that names `microraku pkg install`, which restores it. The
  hand-made dists of `t/spec/modules/pkg-app` gained that file list.
* `crates/port-host/tests/pkg.rs` runs the whole path in the gate:
  `pkg install` from the fixture registry, the app on the host (also from
  a subdirectory), `--compile` (every locked package's `?dist` global), a
  simulated board with `--board` and `--install`, a changed file refused
  and repaired, a missing cache.
* Tier 2 (`tools/run-hw`, step 7) does it on a Pico 2 and adds what only
  a board shows: an installed program of the app autoruns after a reset
  and its package output reaches the console; the standalone REPL in its
  VM has the program's import, `use` of a linked module works, a module
  that is not linked, an adverb and (after `:new`) the program's module
  are refused, as "Standalone REPL on the board" above says.
* Found on the Pico 2: a program installed before this ADR (an install
  survives a firmware update) has no `?use` globals, so the REPL after it
  lost `use Board` (`Pin` undeclared in `t/repl/run-blink.txt`).
  `program_uses` now falls back, for such an image only, to the modules
  of the qualified names it imports, as the board guessed before
  (+344 B of firmware). Checked on the board with a `blink.raku`
  installed by the pre-M5 host tool.
* `tether`'s `board_oom` test read the Rust heap right after the board's
  prompt, which on a loaded machine still included a few hundred bytes the
  board thread was about to free; it now reads the count once it is
  stable (`settled_heap`), so the gate no longer fails on it under load.
* Not done: `pkg check`'s compile hook (`pkg::cli::main_with`) is still
  not connected to `modules` in port-host. A package's modules `use` their
  dependencies, which an author's checkout has only after `pkg install`
  in it, so the hook needs a rule for missing dependencies first.

# Review fixes (m5-fix, 2026-12-03)

Independent reviews of the merged tree (module semantics against Rakudo
v2026.09, hostile registries and repositories, the Pico 2) found these;
each has a regression test.

* **`.microraku` from a clone is untrusted (critical).** A repository
  could commit `.microraku/tmp` (or `.microraku`, or `dists`) as a
  symbolic link, and `pkg install`/`add`/`update`/`prune` then deleted
  files outside the project. `CacheDir::open` now creates `.microraku`,
  `tmp/` and `dists/` one level at a time and refuses each unless it is a
  real directory owned by the user; `.gitignore` and `CACHEDIR.TAG` are
  created with `create_new` (never through a link), a linked `.lock` is
  refused, `clean_tmp` removes only names `temp_path` makes, `store`
  never keeps a dist directory that is a link, and
  `LockedPackage::verify_installed` (the compiler's check) refuses links
  for `.microraku`, `dists/` and the dist. A failed first `pkg add`
  removes the `.microraku/` it created, and a command-line requirement is
  "required by pkg add" in messages.
* **One odd index element no longer breaks the index (major).** The
  index walk (`json::ArrayStream`) checks only what finds element ends
  (brackets, separators, strings, number shapes), iteratively; depth,
  string and number length and lone surrogates are the element parser's
  limits, so they reject one element. A kept entry nested deeper than the
  cache file can read back is rejected; a broken fresh index falls back
  to the cached copy with a warning.
* **Registry text is sanitised (minor).** Everything `pkg` prints goes
  through `pkg::text::clean` (C0/C1 controls, DEL, bidi controls);
  descriptions, `dist` names, archive metadata and tar/curl stderr lines
  are also cut to one line.
* **Nested packages (major).** The `our` subs, variables and classes of a
  `module X { }` block are reserved as globals before any hoisted sub of
  the enclosing block is compiled, so `Outer::f()` works in a sub declared
  before the block; a qualified name also resolves relative to the
  enclosing packages of its unit (`Inner::f()` inside `Outer`), as
  Rakudo finds the package lexically. (The subs themselves are installed
  when the block's statement runs: PROFILE.md, Simplified.)
* **Linked units never share a symbol (major).** A global that an earlier
  unit of the image defined is "Merging GLOBAL symbols failed: duplicate
  definition of symbol X" (Rakudo's message, plus which file defined it),
  and every package a module file declares, by its final qualified name,
  is the module's package or inside it, nested blocks included, so a
  module cannot replace another module's subs.
* **Board REPL operator precedence (major).** `BoardHook::used` declares a
  module's operators in dependency order (the one a precedence trait
  refers to first) instead of the sorted global-name order; a reference
  the parse does not know is an error for imported operators (host and
  board), never a silent default precedence.
* **Imports (minor).** A class, constant or variable imported into one
  scope from two different symbols is "Redeclaration of symbol 'X'."
  (Rakudo; "the later import wins" holds for `&` subs only). The values
  of an imported enum are reachable through it (`Color::Green`): an
  exported enum also exports each value as `U::EXPORT::<tags>::Color::Green`.
* **REPL modules whose mainline dies (minor).** A REPL line's new
  modules now run first, as an image of their own (host and tethered
  REPL; `FrontEnd::repl_feed` returns `ReplStep::Modules`): when a
  mainline dies the line is dropped and the modules forgotten, so the
  session has none of their imports and the next `use` runs them again,
  as in Rakudo's REPL. This replaces "A REPL line that uses new modules is
  itself the linked image" of "Phase 1 as built".
* **Messages and docs (minor).** A module that is not found points at
  `microraku pkg add` (a `MicroRaku::` name, or a project with a lock), or
  at `pkg add`/`pkg update` when the lock has it at another version;
  `docs/board.md` quotes the board's real messages for `use lib` and
  adverbs; `xtask budgets` measures flash after the QEMU group built the
  firmwares (a fresh target directory measured stale ELFs before).

---

# The interface between the phases

Phase 2 **writes** and phase 1 **reads** exactly these; nothing else is
shared (phase 1 never reads `META6.json`, the index or anything in
`.microraku/` except package files; phase 2 never compiles):

| Path | Written by | Read by the compiler (phase 1) |
| --- | --- | --- |
| `<root>/microraku.lock` | `pkg` | every `[[package]]`: `name`, `version`, `auth`, `api`, `sha256`, `depends`, `provides` (through `dist::Lock`) |
| `<root>/.microraku/dists/<sha256>/<provides path>` | `pkg` | the module source |
| `<root>/META6.json`, `<root>/microraku.lock` (existence only) | user / `pkg` | the project root walk |

The executable form of that interface is the small std crate **`dist`**
("distribution identities, versions, `microraku.lock`, the project and
cache layout"), **owned by phase 2 and delivered first**, with this API
(phase 1 may code against it before it lands):

```rust
pub const MANIFEST_FILE: &str = "META6.json";
pub const LOCK_FILE: &str = "microraku.lock";
pub const CACHE_DIR: &str = ".microraku";
/// The walk described in "Finding modules".
pub fn find_project_root(start: &std::path::Path) -> std::path::PathBuf;

pub struct Version { /* numeric parts */ }
impl Version { pub fn parse(s: &str) -> Result<Version, String>; }
// Ord, Eq (trailing zeros ignored), Display.
pub struct VersionSpec { /* parts: number or *, plus */ }
impl VersionSpec {
    pub fn parse(s: &str) -> Result<VersionSpec, String>;
    pub fn accepts_rakudo(&self, v: &Version) -> bool; // `use :ver<>`
    pub fn accepts_zef(&self, v: &Version) -> bool;    // `depends`
}

/// `Name(:ver<..>)?(:auth<..>)?(:api<..>)?`; parses any order, prints canonical.
pub struct Identity { pub name: String, pub ver: Option<String>,
                      pub auth: Option<String>, pub api: Option<String> }
impl Identity { pub fn parse(s: &str) -> Result<Identity, String>; }
// Display: canonical form.

pub struct LockedPackage {
    pub name: String, pub version: Version, pub auth: String,
    pub api: Option<Version>, pub path: String, pub sha1: String,
    pub sha256: String, pub min_version: Version,
    pub depends: Vec<String>,              // canonical identities
    pub provides: Vec<(String, String)>,   // module -> relative path
}
impl LockedPackage {
    pub fn identity(&self) -> String;      // canonical
    pub fn dir(&self, root: &std::path::Path) -> std::path::PathBuf; // root/.microraku/dists/<sha256>
}
pub struct Lock { pub packages: Vec<LockedPackage> }
impl Lock {
    pub fn parse(text: &str) -> Result<Lock, String>;
    /// Ok(None) when the project has no lock.
    pub fn read(root: &std::path::Path) -> Result<Option<Lock>, String>;
    pub fn to_text(&self) -> String;       // canonical writer
    pub fn write(&self, root: &std::path::Path) -> std::io::Result<()>; // atomic
}
```

Phase 1 calls `find_project_root`, `Lock::read`, `LockedPackage::dir`,
`VersionSpec::accepts_rakudo` and `Identity`'s `Display` (for `?dist`).

*(Phase 2, as delivered: the API above is unchanged. Additions phase 1
may use: `Lock::find_module(module) -> Option<(&LockedPackage, &str)>`
and `Lock::get(name)`; `LockedPackage::module_path(module)` and
`LockedPackage::verify_installed(root)` (its error for a missing
directory is the text of "Finding modules": "MicroRaku::Led 1.0.0 is in
microraku.lock but not installed: run `microraku pkg install`"; it also
detects changed files); `Version::as_str`/`parts`; `dist::rules` (name,
auth, path and `provides` rules, `MODULE_EXTENSIONS`, `BUILTIN_MODULES`),
`dist::sha`, `OFFICIAL_AUTH`, `DISTS_DIR`, `FILES_MANIFEST`.
`Version::parse` rejects leading zeros and letters; `VersionSpec::parse`
accepts leading zeros (Rakudo reads `1.02` as 1.2) and rejects Rakudo's
`-` suffix.)*
Shared fixture: the lock example above, as `t/pkg/lock/example.lock`
(phase 2), which `dist`'s tests parse and phase 1's hand-made
`pkg-app` lock copies.

## Crates

| Crate | Role | May depend on |
| --- | --- | --- |
| `dist` (new, std, host only) | Distribution identities, versions and matching, `microraku.lock`, the project and cache layout, SHA-1/SHA-256 | — |
| `modules` (new, std, host only) | Finding module sources (`use lib`, `-I`, `lib/`, `microraku.lock` packages), the host `use` hook, compiling a program and its modules into one image | `parser`, `compiler`, `bytecode`, `dist` |
| `pkg` (new, std, host only) | `microraku pkg`: index, trust, resolution, curl, tar, extraction, JSON, the CLI, test fixtures | `dist` |
| `port-host` | also `-I`, compiling through `modules`, `microraku pkg` | adds `modules`, `pkg`, `dist` |
| `tether` | its front end and tethered REPL compile through `modules` | adds `modules` |

No new third-party crates. The core crates change (`parser`, `compiler`,
`vm-core`) stay `no_std`.

## File ownership

| Phase 1 (modules) | Phase 2 (`pkg`) |
| --- | --- |
| `crates/parser/**` | `crates/dist/**` (**first**) |
| `crates/compiler/**` | `crates/pkg/**` |
| `crates/modules/**` (new) | `crates/port-host/src/main.rs`: only the hunk that dispatches `microraku pkg ...` to `pkg::cli::main` before option parsing, and its usage line; `crates/port-host/Cargo.toml`: the `pkg` dependency line; `crates/port-host/tests/pkg.rs` (new) |
| `crates/vm-core/**` (`trace_info`) | `crates/xtask/**` (`pkg-fixtures`) |
| `crates/port-host/**` except the phase-2 items | `t/pkg/**` |
| `crates/tether/**` | `justfile` (`MICRORAKU_PKG_OFFLINE=1`) |
| `ports/common/**` (`program_uses`, the board hook) | `tools/run-hw` (the package step; added in the merge) |
| `crates/prelude/**` (if the renames need it) | `docs/packages.md` (new) |
| `t/spec/modules/**`, `t/diff/modules-*.raku`, `t/diff/lib/**`, `t/qemu/modules.raku`, `t/qemu/lib/**`, `t/repl/*` additions | |
| `PROFILE.md`, `docs/design.md` (profile table, the open question now pointing here), `docs/testing.md`, `docs/board.md`, `AGENTS.md` (the crate table, all three new rows as in "Crates"), `known-divergences.txt`, `budgets.toml`, `.gitignore` (`.precomp/`) | |

`docs/milestones.md` (M5 status) and this ADR's "Implementation" notes
are the lead's after both land.

*(Phase 2, as delivered, also touched: `flake.nix` (`curl`,
`libarchive`), `tools/pkg-versions-table.raku` (new), `crates/xtask/
Cargo.toml` (the `pkg` dependency), the root `Cargo.toml` (members and
workspace dependencies `dist`, `pkg`), and `AGENTS.md` (the `dist` and
`pkg` rows only; phase 1 adds `modules`). `pkg` re-exports `dist`, so
port-host's tests use `pkg::dist` and port-host's `Cargo.toml` needed only
the `pkg` line. Not done yet: the `tools/run-hw` package step, which
needs phase 1.)*

## PROFILE.md

New rows (phase 1 adds them):

| Status | Feature | Approach |
| --- | --- | --- |
| In | Modules: `use`, `need`, `import`; `unit module`/`class`/`role`, `module X { }`; `our` names fully qualified; `is export` with `:DEFAULT`, `:ALL`, `:MANDATORY` and custom tags, `use M ()`; `:ver`/`:auth`/`:api` on `use` | The host compiler finds modules (`use lib`, `-I`, the project's `lib/`, packages in `microraku.lock`) and links the program and its modules into one image; mainlines run once, depth first, before the program; imports are lexical and not transitive; circular `use` is a compile error (ADR 0013) |
| Simplified | Module loading | Mainlines run when the program starts, not at compile time; `use lib` takes string literals, is not lexical and maps names to files (no META6.json `provides`); a module file declares at most one top-level package, named as it is used; `:ver`/`:auth`/`:api` match only packages; on the board's standalone REPL `use` finds the prelude's modules and those linked into the installed program, without `use lib`, adverbs or exported operators (ADR 0013) |
| Later | `require`, `sub EXPORT`, module type objects as values, `use` of modules stored on the board | Compile errors that name the alternative (ADR 0013) |
| Out | Precompilation, `CompUnit::*`, `$*REPO`, `%?RESOURCES`, `$?DISTRIBUTION` | The linked image replaces precompilation; `no precompilation` is accepted and ignored |

## Later work (recorded, not built in M5)

* **Frozen packages in the prelude blob:** link chosen packages into the
  prelude image so every program and fresh REPL session has them;
  about 64-68 KiB of the 128 KiB prelude region is free; needs a reflash.
* **littlefs modules for the standalone REPL:** store package sources (or
  compiled module bundle images) in littlefs and let the board's `use`
  find them, with an on-board search path; ADR 0012 leaves board files
  out.
* **Installing over Wi-Fi:** TLS with certificate verification on the
  board (never mip's `CERT_NONE`), the same lock and checksums.
* **`pkg list --board`:** `INFO` reports the installed image's `?dist`
  entries; a host can skip an install whose image is identical.
* Path and git sources for local development (`microraku.paths` in
  META6.json, git locked to a full commit), the REA and 42.zef.pm
  fallbacks for entries missing from 360, a per-user tarball cache for
  offline installs across projects, running a fresh REPL session's
  module inits on demand, in-process gzip/tar instead of the `tar`
  subprocess if the latter's portability bites.
* Wiring `pkg check`'s compile hook (`pkg::cli::main_with`) to `modules` in
  port-host, so authors get a compile check of every `provides` file.

## Consequences

* A program and its packages are one verified image, installed by the
  existing power-loss-safe path; no board code learns about packages
  except `program_uses` and the REPL's `use` errors.
* The prelude's module names get longer (export markers): a few hundred
  bytes of flash and of the booted VM's Rust heap, measured and budgeted
  by phase 1.
* Packages are trusted by auth, pinned by sha256 and verified against the
  registry's SHA-1 content address; a changed or tampered tarball fails
  the install instead of linking.
* Rakudo parity holds for module semantics in profile; the recorded
  divergences are compile-time vs run-time mainlines, one package per
  module file, `use lib` without META6.json, and visibility not enforced
  on the board REPL.
* The project depends on 360.zef.pm (one maintainer) for discovery only:
  a project with a lock and a filled `.microraku/` builds offline.
