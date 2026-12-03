# The Pico profile

microraku implements a defined subset of Raku, the way mruby relates to Ruby.
Only tests inside this profile are expected to pass. Changing the boundary needs
an ADR (`docs/adr/`).

| Status | Feature | Approach |
| --- | --- | --- |
| In | sub, blocks, closures, pointy blocks | As in Raku |
| In | class, attributes, methods, roles | Roles flattened at compile time |
| In | multi dispatch | Resolved at compile time where types are known |
| In | Native types (int8–int64, uint8–uint32, num32/num64; `int`, `byte`, `num`) | Every store into a native variable, attribute or parameter wraps to the width (`num32` rounds through f32); reads are Ints/Nums; natives default to 0/0e0. Native type names are only declared types, not values (ADR 0011) |
| In | `repr('MMIO')` (microraku extension) | Register maps of 32-bit `uint32`/`int32` registers, `is address`, `is offset`; one bus access per access, through the board's HAL (ADR 0011) |
| In | Array, Hash, Pair, Range, given/when, junctions, hyper operators | Simplified smartmatch |
| In | try/CATCH, string interpolation | — |
| In | Failure, X:: exceptions | Failures throw when sunk; only the exception classes the profile needs |
| In | gather/take, start/await, react/whenever | One coroutine mechanism |
| Simplified | Int | 31-bit small Int unboxed, boxed 64-bit beyond it; past 64 bits throws `X::Numeric::Overflow` (bignum would be a build option, not implemented) |
| Simplified | Num | double or float32, chosen at build time |
| Simplified | Str | UTF-8, codepoint-level (no NFG); `.chars` counts codepoints |
| Simplified | Regexes, grammars | Compiled to matcher bytecode by the compiler crate, which runs on the host and, from M4, on the board: a regex literal behaves the same in both, there is no board dialect; the VM has a small matcher (ADR 0012; the regex compiler is estimated at +10-20 KB of board flash, grammars are not estimated yet). Not implemented yet: a regex literal is a compile error everywhere that points to `.contains`, `.index`, `.starts-with`, `.split(Str)`, `.subst(Str, Str)` |
| Simplified | BEGIN, constant | Evaluated at compile time via the compiler's `Evaluator` trait |
| Simplified | Unicode properties | ASCII and Latin-1 only |
| Later | Rat, FatRat | Optional module |
| Later | `uint64`/`uint`, `atomicint`, native arrays and hashes, Buf/Blob, MMIO register arrays and 8/16-bit MMIO access | Compile errors that name an alternative (ADR 0011) |
| Later | EVAL on the board | The compiler runs on the board from M4 (ADR 0012); EVAL itself is later |
| Out | Slangs, macros, full MOP introspection | — |

## Milestones and their roast files

The milestone list in `docs/milestones.md` gives exit criteria. Roast files per
milestone are listed in `roast-whitelist.txt` with a `# M<n>` section header.
