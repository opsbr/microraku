# The Pico profile

microraku implements a defined subset of Raku, the way mruby relates to Ruby.
Only tests inside this profile are expected to pass. Changing the boundary needs
an ADR (`docs/adr/`).

| Status | Feature | Approach |
| --- | --- | --- |
| In | sub, blocks, closures, pointy blocks | As in Raku |
| In | class, attributes, methods, roles | Roles flattened at compile time |
| In | multi dispatch | Resolved at compile time where types are known |
| In | Native types (int8–uint32, num32/num64) | Wraparound semantics |
| In | Array, Hash, Pair, Range, given/when, junctions, hyper operators | Simplified smartmatch |
| In | try/CATCH, string interpolation | — |
| In | Failure, X:: exceptions | Failures throw when sunk; only the exception classes the profile needs |
| In | gather/take, start/await, react/whenever | One coroutine mechanism |
| Simplified | Int | 31-bit small int; bignum is a build option; overflow throws without it |
| Simplified | Num | double or float32, chosen at build time |
| Simplified | Str | UTF-8, codepoint-level (no NFG); `.chars` counts codepoints |
| Simplified | Regexes, grammars | Compiled to bytecode on the host; the board has a small matcher |
| Simplified | BEGIN, constant | Evaluated at compile time via the compiler's `Evaluator` trait |
| Simplified | Unicode properties | ASCII and Latin-1 only |
| Later | Rat, FatRat | Optional module |
| Later | EVAL on the board | Once the compiler runs on the board |
| Out | Slangs, macros, full MOP introspection | — |

## Milestones and their roast files

The milestone list in `docs/milestones.md` gives exit criteria. Roast files per
milestone are listed in `roast-whitelist.txt` with a `# M<n>` section header.
