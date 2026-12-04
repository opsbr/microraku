 the `our` subs of a package block (`module X { }`) are installed when its statement runs (a call before that dies), not at compile time; a REPL line's new modules run before the line, in an image of their own, and when one of their mainlines dies the line's new modules are all forgotten (the next `use` runs them again);# The Pico profile

MicroRaku implements a defined subset of Raku, the way mruby relates to Ruby.
Only tests inside this profile are expected to pass. Changing the boundary needs
an ADR (`docs/adr/`).

| Status | Feature | Approach |
| --- | --- | --- |
| In | sub, blocks, closures, pointy blocks | As in Raku |
| In | class, attributes, methods, roles | Roles flattened at compile time |
| In | multi dispatch | Resolved at compile time where types are known |
| In | Native types (int8–int64, uint8–uint32, num32/num64; `int`, `byte`, `num`) | Every store into a native variable, attribute or parameter wraps to the width (`num32` rounds through f32); reads are Ints/Nums; natives default to 0/0e0. Native type names are only declared types, not values (ADR 0011) |
| In | `repr('MMIO')` (MicroRaku extension) | Register maps of 32-bit `uint32`/`int32` registers, `is address`, `is offset`; one bus access per access, through the board's HAL (ADR 0011) |
| In | Array, Hash, Map, Pair, Range, given/when, junctions, hyper operators | Simplified smartmatch; a Map is an immutable Hash (`.Map`, `Map.new`, `%` constants; ADR 0016) |
| In | try/CATCH, string interpolation | — |
| In | Failure, X:: exceptions | Failures throw when sunk; only the exception classes the profile needs |
| In | gather/take, start/await, react/whenever | One coroutine mechanism |
| In | GC control: `VM.request-garbage-collection`; the `GC` module (MicroRaku extension) | `GC::collect`, `GC::info`, `GC::threshold`, `GC::idle`, `GC::trace`, `GC::trace-log` (ADR 0015 D5) |
| In | Modules: `use`, `need`, `import`; `unit module`/`class`/`role`, `module X { }`, `package X { }`; `our` names reachable fully qualified, or relative to an enclosing package (`Inner::f()` inside `Outer`); `is export` on subs, multis (and protos), classes, roles, constants, `our` variables and enums, with `:DEFAULT`, `:MANDATORY`, custom tags and `:ALL`; `use M ()` and positional arguments (MANDATORY only); exported operators with their precedence; `:ver`/`:auth`/`:api` on `use` | The host compiler finds modules (`use lib`, `-I`, the project's `lib/`, packages in `microraku.lock`) while it parses, and links the program and its modules into one image; mainlines run once, depth first, before the program; imports are lexical, apply to the whole block and are not transitive; the later import of a name wins; circular `use` is a compile error (ADR 0013) |
| Simplified | Int | 31-bit small Int unboxed, boxed 64-bit beyond it; past 64 bits throws `X::Numeric::Overflow` (bignum would be a build option, not implemented) |
| Simplified | Num | double on every board; there is no float32 build. On the RP2040 (from M6) the boot ROM does double arithmetic and flushes subnormal results to zero (subnormal operands take the IEEE path; ADR 0014) |
| Simplified | Str | UTF-8, codepoint-level (no NFG); `.chars` counts codepoints |
| Simplified | Regexes, grammars | Compiled to matcher bytecode by the compiler crate, which runs on the host and, from M4, on the board: a regex literal behaves the same in both, there is no board dialect; the VM has a small matcher (ADR 0012; the regex compiler is estimated at +10-20 KB of board flash, grammars are not estimated yet). Not implemented yet: a regex literal is a compile error everywhere that points to `.contains`, `.index`, `.starts-with`, `.split(Str)`, `.subst(Str, Str)` |
| Simplified | BEGIN, constant | Evaluated at compile time via the compiler's `Evaluator` trait; Ints, Nums and Strs and Lists, Seqs, Maps and Pairs of them are stored in the image, which the program reads in place (an Array or a Hash is stored as content and copied into the heap once when the program starts); other values (objects, enums, type objects, code, Ranges, lazy lists) are computed once more at run time (once per run, also inside blocks and routines); compile-time code sees the unit's earlier constants and top-level subs, not its variables or modules (they make the constant run at run time, and `--disasm` says why), and cannot use devices; programs compiled for a board (`--board`, `--install`, the tethered REPL) evaluate it on the computer, against the prelude (not the tethered REPL's earlier lines), and get the values: an installed table lives in flash; a `BEGIN` in statement position, and code that declares globals, run on the board there, and a RAM run whose tables exceed the board's `max_ram_image` computes them on the board; sigils coerce as in Rakudo (`@`: a Positional is kept, anything else `.cache`d; `%`: an Associative, a Pair too, is kept, anything else becomes a Map; `$` and sigilless: never itemized); a REPL line's constants are visible on later lines (ADR 0016) |
| Simplified | Unicode properties | ASCII and Latin-1 only |
| Simplified | Module loading | Mainlines run when the program starts, not at compile time (a dying mainline is a run-time error); compile-time code (`BEGIN`, `constant`) sees only the prelude, not the modules; `use lib` takes string literals, is not lexical and maps names to files (`Foo/Bar.rakumod`, `.pm6`, `.pm`; no META6.json `provides`); the project's `lib/` is searched without `-Ilib` (a MicroRaku extension); every package a module file declares is named as the module is used or inside it; one file per module name in a program; `:ver`/`:auth`/`:api` match only packages (ignored for directories, an error on `Test`, `Board` and `GC`); an imported multi does not merge with another multi of its name (an error); `is export` on a method is an error; on the board's standalone REPL `use` finds the prelude's modules and those linked into the installed program, without `use lib` or adverbs, and qualified names are not checked against what was loaded (ADR 0013) |
| Later | Rat, FatRat | Optional module |
| Later | `uint64`/`uint`, `atomicint`, native arrays and hashes, Buf/Blob, MMIO register arrays and 8/16-bit MMIO access | Compile errors that name an alternative (ADR 0011) |
| Later | EVAL on the board | The compiler runs on boards built with the standalone REPL from M4 (ADR 0012; a tethered-only board has none, ADR 0014); EVAL itself is later |
| Later | `require`, `sub EXPORT`, module type objects as values (`say Foo::Bar`), `is export` on methods, `use` of modules stored on the board | Compile errors that name the alternative (ADR 0013) |
| Out | Slangs, macros, full MOP introspection | — |
| Out | Precompilation, `CompUnit::*`, `$*REPO`, `%?RESOURCES`, `$?DISTRIBUTION` | The linked image replaces precompilation; `no precompilation` is accepted and ignored (ADR 0013) |

## Milestones and their roast files

The milestone list in `docs/milestones.md` gives exit criteria. Roast files per
milestone are listed in `roast-whitelist.txt` with a `# M<n>` section header.
