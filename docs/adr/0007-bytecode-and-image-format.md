# ADR 0007: Bytecode instruction set and image format

Status: accepted (2026-12-02); amended for format 1.1 (2026-12-02, see
"Format 1.1" below)

## Context

`docs/design.md` makes the bytecode format (`bytecode` crate) the contract
between the compiler and the VM: images are compiled on the host and run
unchanged on the host and the board, in place from flash (XIP) or from RAM.
They must be read-only and position independent (mutable state lives in RAM
side tables), versioned so a host compiler and a board VM of different
versions fail cleanly, and verified at load time so the interpreter can
trust them. ADR 0002 fixes the value words (including *image references*:
segment id in the top 3 bits, 26-bit byte offset) and ADR 0003 the heap.

## Decision

### Instruction set

A register machine in the style of Lua 5.x / mruby. Every instruction is one
little-endian `u32` with the opcode in the low byte; some instructions carry
one extension word.

| Layout | bits 0–7 | 8–15 | 16–23 | 24–31 |
| --- | --- | --- | --- | --- |
| `ABC` | op | A | B | C |
| `ABx` / `AsBx` | op | A | Bx (16 bits, unsigned / signed) | |
| `sAx` | op | sAx (24 bits, signed) | | |
| extension | `Kx` (16 bits: a string constant) | | `Cx` (16 bits: an inline-cache slot or immediate) | |

* Registers are per code object, at most 255; frames are heap objects
  (`vm-core::interp`), so there is no operand stack and no Rust recursion
  per call.
* Jump offsets are relative to the instruction after the jump (after its
  extension word). Conditional jumps have 16-bit range, `JMP` 24-bit.
* Calls place the callee (or invocant) in `R[A]`, positional arguments in
  `R[A+1..]` and named arguments as (name, value) register pairs after them;
  the result replaces `R[A]`. Calls with slips (`|@a`) use the flat forms
  (`CALLV`/`CALLMV`: a positional List and a named Hash).
* Method calls (`CALLM`, `CALLMV`) and attribute access (`GETATTR`,
  `SETATTR`) name a per-call-site inline-cache slot `Cx`. The cache is a RAM
  side table per loaded image (`(class, generation) → method/slot`), so the
  image stays read-only. Multi candidates will plug into the same method
  table entries without changing call sites.
* Routines with only positional parameters (the common case) get their
  arguments copied straight into `R0..` (`code::F_SIMPLE`); others receive
  an argument object in `R0` and bind with the `ARG*` instructions in their
  prologue.

Format column: `R` register, `K` constant index, `G` global index, `U`
upvalue, `S` state slot, `I`/`s8`/`s16` immediates, `J` jump; `+ext` means
an extension word follows.

| Op | Mnemonic | Operands | Semantics |
| --- | --- | --- | --- |
| 0 | NOP | — | nothing |
| 1 | MOVE | R R | `R[A] = R[B]` |
| 2 | LOADK | R K | `R[A] = K[Bx]` (image references made absolute) |
| 3 | LOADI | R s16 | `R[A] = sBx` |
| 4 | LOADNIL | R | `R[A] = Nil` |
| 5 | LOADBOOL | R I | `R[A] = B != 0` |
| 6 | LOADEMPTY | R | `R[A] = EMPTY` (internal "no value") |
| 7 | GETGLOBAL | R G | `R[A] = G[Bx]` |
| 8 | SETGLOBAL | R G | `G[Bx] = R[A]` |
| 9 | GETUPVAL | R U | `R[A] = upvalue[B]` |
| 10 | GETUPBOX | R U | `R[A] = upvalue[B].value` (boxed capture) |
| 11 | SETUPBOX | R U | `upvalue[B].value = R[A]` |
| 12 | NEWBOX | R R | `R[A] = Scalar box holding R[B]` |
| 13 | GETBOX | R R | `R[A] = R[B].value` |
| 14 | SETBOX | R R | `R[A].value = R[B]` |
| 15 | GETSTATE | R S | `R[A] = state[B]` (EMPTY until first set) |
| 16 | SETSTATE | R S | `state[B] = R[A]` |
| 17 | CLOSURE | R K | `R[A] =` closure of code `K[Bx]` (a code object needing no upvalues/state is used as is) |
| 18 | ADDI | R R s8 | `R[A] = R[B] + sC` |
| 20–39 | ADD SUB MUL DIV IDIV MOD IMOD POW CONCAT REPEAT GCD LCM BAND BOR BXOR SHL SHR DIVISIBLE MIN MAX | R R R | `R[A] = R[B] op R[C]` (`IDIV` is `div`, `IMOD` is `mod`, `REPEAT` is `x`, `DIVISIBLE` is `%%`) |
| 40–51 | NUMEQ NUMNE NUMLT NUMLE NUMGT NUMGE STREQ STRNE STRLT STRLE STRGT STRGE | R R R | `R[A] = Bool` |
| 52–54 | CMP NUMCMP LEG | R R R | `R[A] = Order` (`cmp`, `<=>`, `leg`) |
| 55–59 | EQV IDENT SMATCH BEFORE AFTER | R R R | `eqv`, `===`, `~~` (calls `R[C]` when it is code; result not yet a Bool), `before`, `after` |
| 60–71 | NEG NOT TONUM TOSTR TOBOOL BITNOT SUCC PRED DEFINED ITEM DECONT SLIP | R R | unary: `-`, `!`, `+`, `~` (may call a user `Str`), `?`, `+^`, `++`, `--`, `.defined`, `$(...)`, `@(...)`, `\|` |
| 72–74, 82–84 | EQI NEI LTI LEI GTI GEI | R R s8 | `R[A] = R[B] op sC` |
| 75 | JMP | sAx | jump |
| 76–81 | JT JF JDEF JNDEF JEMPTY JNEMPTY | R s16 | jump if `R[A]` is true / false / defined / undefined / EMPTY / not EMPTY |
| 85 | CALL | A B C | call `R[A]` with B positionals and C named pairs |
| 86 | CALLM | A B C +ext | method `K[Kx]` on `R[A]`, cache slot `Cx` |
| 87 | CALLV | R R | call `R[A]` with List `R[B]` and named Hash `R[B+1]` |
| 88 | CALLMV | R R +ext | method call with List `R[B]` (invocant first) and Hash `R[B+1]` |
| 89 | RET | R | return `R[A]` |
| 90 | THROW | R | throw `R[A]` (non-exceptions become `X::AdHoc`) |
| 91 | SINK | R | throw `R[A]` if it is an unhandled Failure |
| 95 | ARGPOS | R I | `R[A] =` positional argument B or EMPTY |
| 96 | ARGNAMED | R K | `R[A] =` named argument `K[Bx]` or EMPTY |
| 97 | ARGSLURPY | R I | `R[A] =` Array of positionals from B, flattened (`*@`) |
| 98 | ARGSLURPYHASH | R | `R[A] =` Hash of unbound named arguments (`*%`) |
| 99 | ARGCHECK | I I I | A ≤ positional count ≤ B (255: unbounded); C bit 0: extra named allowed |
| 100 | TYPECHECK | R R +ext | `X::TypeCheck::Binding` unless `R[A]` matches type `R[B]`; for `Positional`/`Associative` (the implied types of `@`/`%` parameters) a Seq also binds to `Positional`, and `R[A]` loses its item flag (binding decontainerizes) |
| 101 | ARGREST | R I | `R[A] =` List of positionals from B, not flattened (`**@`) |
| 105–107 | NEWARRAY NEWLIST NEWHASH | R R n | build from `R[B..B+C]` (Slips flatten; one list argument initialises a Hash) |
| 108 | NEWPAIR | R R R | `R[B] => R[C]` |
| 109–112 | RANGE RANGEXL RANGEXR RANGEXB | R R R | `..`, `^..`, `..^`, `^..^` |
| 113 | INDEX | R R R | `R[A] = R[B][R[C]]` (slices for list indices) |
| 114 | SETINDEX | R R R | `R[A][R[B]] = R[C]` |
| 115 | KEY | R R R | `R[A] = R[B]{R[C]}` |
| 116 | SETKEY | R R R | `R[A]{R[B]} = R[C]` |
| 117 | VIV | R R R +ext | element fetch that first stores a new Array/Hash in an undefined element (ext bit 0: associative, bit 1: make a Hash) |
| 118 | STORE | R R | list assignment into the Array/Hash `R[A]` |
| 119 | ITER | R R | `R[A] =` iterator over `R[B]` (`for`) |
| 120 | NEXT | R R | `R[A] =` next value or EMPTY when exhausted |
| 121 | GETATTR | R R +ext | `R[A] =` attribute `K[Kx]` of `R[B]` |
| 122 | SETATTR | R R +ext | attribute `K[Kx]` of `R[A]` = `R[B]` |
| 123 | ITEMASSIGN | R R | scalar assignment: `R[A] = R[B]` itemized, `Nil` becomes `Any` (1.1) |
| 124 | TYPEASSIGN | R R +ext | typed scalar assignment: `Nil` in `R[A]` becomes the type object `R[B]`, a value not of type `R[B]` throws `X::TypeCheck::Assignment` naming the variable `K[Kx]` (1.1) |
| 125 | RWPARAM | R R +ext | prologue of an `is rw` parameter: `R[A]` must be a Scalar box, else the "expects a writable container" error naming `K[Kx]` (B = A) (1.1) |

Unassigned opcode values are rejected by the verifier.

### Image layout

All words are little-endian `u32`, everything 4-aligned, every reference a
byte offset from the image start. Sections are contiguous in this order:

| Offset | Content |
| --- | --- |
| 0 | header (16 words, below) |
| 64 | data area: string, number and code objects |
| `const_off` | constant table: one value word per constant |
| `globals_off` | globals table: (name string reference, flags) per entry |

Header words: `magic` (`"MRBC"`), `version` (`major << 16 | minor`, now 1.1),
`flags` (`FLAG_NUM32`: Num is f32; `FLAG_LIBRARY`), `length` (bytes),
`checksum` (CRC-32 of the whole image with this word read as zero),
`header_words` (16), `data_off`, `data_len`, `const_off`, `const_count`,
`globals_off`, `globals_count`, `main` (reference to the main code object or
0), `ncache` (inline-cache slots to allocate in RAM), `source` (reference to
the source-name string or 0), reserved (0).

Data objects start with a header word `kind:8 | size_words:24`:

* **STR** `[hdr, byte_len, char_count, bytes.. (zero padded)]` — valid UTF-8;
  the codepoint count makes `.chars` O(1). String literals are used in place.
* **NUM** `[hdr, f64 low, f64 high]` — Num literals need no heap.
* **CODE** `[hdr, shape, closure, counts, lines, name, code.., upvalue
  descriptors (u16 pairs), exception table (2 words each), line table]`:
  `shape = nregs:8 | nreq:8 | nopt:8 | flags:8` (`F_SIMPLE`, `F_METHOD`,
  `F_ROUTINE`, `F_SLURPY`, `F_MAIN`, `F_WHATEVER` (1.1: a WhateverCode,
  so `.WHAT` says WhateverCode)), `closure = nupvals:16 | nstates:16`,
  `counts = ncode:16 | nexc:16`, `lines = nlines:16`. Upvalue descriptor:
  bit 15 set = the parent's upvalue, else the parent's register. Exception
  entry: `start:16 | end:16`, `handler:16 | reg:8` — a throw at a pc in
  `start..end` stores the exception in `reg` and jumps to `handler`
  (innermost entries first). Line entry: `pc:16 | line:16`.

Constants use ADR 0002 value words: small Ints, immediates, and image
references with segment id 0; the VM adds the image's base when loading a
constant (`LOADK`, `CLOSURE`), so the image itself is never patched.

Globals: entries with `DEFINE` create a VM global slot (with `EXPORT` the
name becomes visible to images loaded later); entries without import an
existing exported name. The VM links them at load time into a RAM table
(index → slot); an unresolved import fails the load with a clear message.
Top-level lexicals of a program, REPL line or library are such globals,
which is how REPL lines see earlier lines and how programs see the prelude.

### Segments

ADR 0002 gives image references a 3-bit id. The VM treats it as a
*segment*: the first seven loaded images get segments 0–6 to themselves;
later images (typically REPL lines) share segment 7 at increasing virtual
bases (16-byte aligned), and a reference in segment 7 is resolved by binary
search over those bases. The 64 MiB per segment is shared by them.

### Versioning

Major version mismatch, or a minor version newer than the VM's, fails with
"bytecode format version X.Y is not supported by this VM (expects A.B);
recompile the program with a matching compiler". Older minor versions are
accepted (minor bumps only add opcodes or flags). Unknown flags are
rejected, so an f32-Num image cannot run on an f64 VM.

### Verification

`Image::from_bytes(&[u8]) -> Result<ImageView, VerifyError>` borrows the
bytes (no copy) after checking, without panicking on any input: length,
magic, version, checksum, flags, section bounds; every data object's size
and kind, UTF-8 validity and codepoint counts; every constant (small Int,
known immediate, or a reference to the start of an object); every global
entry; `main` (a code object without upvalues or state); and per code
object: known opcodes, register operands below `nregs` (including call
register ranges and list-builder ranges), constant/global/upvalue/state/
cache indices in range, every inline-cache slot used by at most one
instruction (a method cached by a `CALLM` must never be read as the
attribute slot of a `GETATTR`), constant kinds (`CLOSURE` needs code, names need
strings; `LOADK` of code that needs upvalues is refused), jump targets and
exception-table entries on instruction boundaries, the last instruction a
terminator (`RET`, `THROW`, `JMP`), `ARG*` only in code with an argument
object, and `CLOSURE` capturing only registers/upvalues its parent has.

Values loaded from registers are still type-checked dynamically by the VM
(for example the operands of `CALLV`/`CALLMV` must be a List and a Hash at
run time, and an attribute slot read from an inline cache must lie inside
the instance)
(a verified image cannot make it read outside the heap or the image), and a
fuzz test runs thousands of mutated images through the verifier and
checks with an independent oracle that nothing invalid is accepted.

## Consequences

* An image is one flat byte string: flash it, mmap it, or send it over USB.
  Strings, numbers and code are used in place; only globals, caches and
  heap objects need RAM.
* Every image is verified once at load; the interpreter's hot path has no
  per-instruction validation beyond Rust's bounds checks.
* Registers are limited to 255 per routine, conditional jumps to ±32K
  words and code objects to 65,535 instruction words; the compiler reports
  these as errors.
* Adding opcodes is a minor version bump; changing an existing encoding is
  a major one.
* Images live as long as the VM (`'static`); unloading images (for long
  REPL sessions on a board) needs a scan for references into them first and
  is not implemented.

## Format 1.1

A minor version bump (1.0 images still load; a 1.0 VM rejects 1.1 images
with the version message):

* `ITEMASSIGN`, `TYPEASSIGN` and `RWPARAM` (opcodes 123–125) implement
  container semantics the compiler cannot express with `ITEM`: assigning
  `Nil` resets a container to its default (`Any`, or the declared type),
  typed scalars check assignments, and `is rw` parameters receive the
  caller's Scalar container (the caller boxes the variable, passes the box
  and copies the value back after the call; only subs declared in the same
  unit are known to have `is rw` parameters).
* `TYPECHECK` with `Positional`/`Associative` writes the decontainerized
  value back to `R[A]` and accepts a Seq for `Positional`, as Raku binding
  does (`for @rows -> @r`, `sub f(@a)` called with `.words`).
* Code flag `F_WHATEVER` (32).
* The verifier requires each inline-cache slot to belong to exactly one
  call or attribute site.

## Format 1.2 and 1.3

* 1.2 (ADR 0011): the `INT` data object (64-bit Int constants) and the
  `NCOERCE`, `MMIOREAD`, `MMIOWRITE` instructions.
* 1.3 (ADR 0016 D2): the `LIST` (5), `MAP` (6) and `PAIR` (7) data
  objects, constant tables written parent first (a reference from a
  container to a container always points forward), and the C and I flags
  in image references (ADR 0002 as amended by ADR 0016 D3). `LOADK` is
  the only instruction that takes a container constant.
* From 1.3 the builder writes **the lowest minor whose features the image
  uses** (1.2 unless it holds a 1.3 object; before, every image declared
  the newest minor), and the verifier refuses a `LIST`, `MAP` or `PAIR`
  in an image that declares a minor below 3. ADR 0016 has the layouts and
  the added verifier rules.
