# ADR 0016: Constant tables in the image

Status: Accepted (2026-12-03); implementation steps 1-8 landed 2026-12-03
and step 9 (budgets and hardware) on 2026-12-04, with the merge into the
GC track ("M7 status notes" at the end). Part of milestone M7 "Real-time runtime"
(GC pauses and flash-resident constant tables; ADR 0015 covers the GC
side). Amends ADR 0002 (two flag bits in image references, one
combination reserved), ADR 0007 (bytecode format 1.3: `LIST`, `MAP` and
`PAIR` data objects, and the lowest-minor rule for the version word),
ADR 0012 (the board writes compile-time values straight into the line's
image), ADR 0013 (exported container constants), ADR 0014 D7 (a trailing
`HELLO` field, `max_ram_image`), and PROFILE.md's `BEGIN, constant` row.

## Context

The lead found that `constant @w = (^32).map({ $_ * 2 })` is not a
compile-time table: `microraku --disasm` shows the `map` running at
program start, so on a board the list is built in the GC heap; the image
has only `STR`, `NUM`, `CODE` and `INT` data objects
(`crates/bytecode/src/image.rs`); and `@w.WHAT` prints `(Seq)` where
Rakudo prints `(List)`. PROFILE.md says "BEGIN, constant: evaluated at
compile time via the compiler's `Evaluator` trait".

Why it matters now: the RP2040 has about 82-84 KB of GC heap free for
programs after M6's boot-RAM cuts (ESTIMATE, ADR 0014 D3), and the
idiom MicroRaku wants to make natural is Raku++'s "the computer runs the
Raku, the board gets the numbers" (ash/rakupp,
`docs/dev/plans/ARDUINO-PLAN.md`: lookup tables, fonts and pin maps
computed at build time). A table computed by a constant should cost
flash, not RAM, and no start-up time.

Scope: the program's own constant data, and the run-time semantics of
`constant` that the probes below showed to be wrong. ADR 0015 (its
"Boot objects in flash" option) hands the VM's boot objects in flash
(the builtin classes and method tables, ≈ 50 KB of GC heap at boot) to
"the flash-resident constant tables ADR". This ADR does not decide
that; "Boot objects in flash" below says what it would take and why it
is not M7.

Labels as in ADR 0014: **measured**, **ESTIMATE** (arithmetic on
measured inputs or a stated assumption), **UNVERIFIED** (not checked
here). Code read at 0cdb029 (M6 step 2) and re-checked at 58b6bc3 (M6
step 4) for the files the review relied on (`value.rs`, `decl.rs`,
`tether/src/front.rs`, `tether/src/client.rs`, `verify.rs`,
`runtime/src/compile.rs`); the M6 working-tree changes to the tether
protocol and the QEMU port are not relied on.

Evidence: probe programs in the session scratchpad
`/tmp/claude-1000/-home-riywo-riywo-microraku/2d472285-7358-4022-8087-759d205c2eb4/scratchpad/`:
`ca/` (the author: `a.raku` to `e.raku`, the `*256.raku`, `font96.raku`,
`map4096.raku`, `l200.raku`, `pins.raku`), `cc0/` and `cc1/` (the two
critics). All run with a release `port-host` built at 0cdb029
(`target/agent-const-author/release/microraku`) and Rakudo 2026.09 from
the flake.

### What the code does today

The compiler has three places where a constant can get a value:

| Context | Evaluator | What happens to `constant @w = (^32).map(...)` |
| --- | --- | --- |
| `microraku file.raku`, `--compile -o`, the host REPL (`port-host`) | `HostEval`: the run VM itself, `hal-fake` with MMIO off | evaluated at compile time, then **thrown away** and evaluated again at run time (F2) |
| `microraku --board`, `--install`, the tethered REPL (`tether::FrontEnd`) | none (`front.rs`: "Compile-time code ... is not evaluated on the host") | evaluated at run time on the board, in program order |
| The board's standalone REPL (`board-runtime`, ADR 0012) | `BoardEval`: the session VM, MMIO off | as on the host: evaluated, copied into the Rust heap, thrown away, evaluated again |

Findings (measured unless marked):

* **F1. Only scalars are image constants.** `ConstVal` has a `List`
  variant (`crates/compiler/src/lib.rs`), and both evaluators produce
  it, but `const_word` returns `None` for it (`decl.rs`), so
  `declare_constval` fails and the initialiser is compiled to run at run
  time.
* **F2. List initialisers run twice.** `constant @x = do { note "init";
  (1, 2) }` prints `init` twice on the host (`ca/b.raku`). Rakudo prints
  it once. The same happens to any initialiser whose value is not a
  scalar (Pairs, Hashes, objects).
* **F3. Sigils do not coerce as in Rakudo** (`ca/c.raku`, `ca/d.raku`,
  `cc0/q2.raku`, `cc0/y1.raku`, `cc0/s1.raku`):
  * `@`: a value that is not Positional is `.cache`d in Rakudo (a Seq
    becomes a List, `5` becomes `(5)`; a Range or an Array stays).
    MicroRaku: `(Seq)`, `(Int)`.
  * `%`: a value that is not Associative becomes a `Map` (`constant %h =
    a => 1, b => 2` is a Map, `constant %c = [a => 1]` too); a single
    Pair stays a Pair (`constant %p = led => 25`); a Hash stays a Hash.
    MicroRaku has no Map (`.Map` returns a Hash), gives a mutable Hash,
    and **whole-container assignment `%h = (c => 3)` succeeds silently**
    (`cc0/w2.raku`; Rakudo: "Cannot modify an immutable Map").
  * A Map prints as `Map.new((a => 1, b => 2))` in Rakudo; MicroRaku
    prints `{a => 1, b => 2}`.
  * `$` and sigilless: no coercion, and **not itemized**: `constant $l =
    (1, 2, 3); for $l { .say }` runs three times in Rakudo. MicroRaku
    itemizes on every path: `for $l` runs once, `constant $r = 1..3; for
    $r` prints `1 2 3` as one item, and `constant $p = (P.new, P.new);
    for $p { .x }` dies with "No such method 'x' for invocant of type
    'List'".
  * `.cache.WHAT` says `Seq` in MicroRaku.
* **F4. Installed programs evaluate nothing at compile time.** The
  tethered front end passes no evaluator, so every constant that does
  not fold runs on the board: exactly the path a table is meant to
  avoid.
* **F5. Compile-time code cannot see the unit.** The evaluator compiles
  the initialiser alone (`Compiler::evaluate` → `compile_stmts` with a
  fresh compiler): an earlier constant or one of the unit's own subs is
  an unknown name, the compile fails, and the constant silently runs at
  run time (`ca/e.raku`). On the host REPL, earlier *lines* are visible:
  `sub sq` on one line, `constant Q = sq(4)` on the next runs at compile
  time (probe below).
* **F6. Long list literals do not compile**, with or without
  `constant`: "expression needs more than 255 registers". `(...)`,
  `[...]` and bare comma lists fail at 201 elements (bisected): the `>
  200` branch of `Compiler::list` keeps two registers for the list and
  its temporary and then two per element through `append_value`, which
  never releases them, so it can never succeed. Word lists `<...>` have
  no incremental branch and fail at 253 words (`cc1/c252.raku` compiles,
  `cc1/w253.raku` does not; with or without `constant`). A 256-entry table cannot be written out by
  hand today.
* **F7. Board compile-time values are expensive.** `BoardEval`'s
  `to_const` copies the value into a `ConstVal` tree in the Rust heap,
  charged against a tenth of the free Rust heap (`CONST_COPIES = 10`,
  `runtime/src/compile.rs`); `ConstVal` is 16 B per element on a 32-bit
  target (ESTIMATE: `String`/`Vec` are 12 B, an `i64` payload aligns the
  enum to 8), so a 256-Int table costs 4,096 B of budget, four times its
  data.
* **F8. The value walk recurses.** Both `to_const` copies (`port-host`,
  `ports/common/runtime`) recurse up to depth 16, on the board inside a
  compile whose stack is already counted (`EVAL_STACK`).
* **F9. Folded constants vanish on the next REPL line.** `constant N =
  5;` then `say N` on the host REPL: "Undeclared name: N". A folded
  constant is `Loc::Const`, local to its line's image; only a constant
  evaluated at run time gets a global that later lines see (`constant
  @T = (^4).map(* * 2)` then `say @T` works today). The same for `Q`
  above. Every table constant would take the `N` path once F1 is fixed.
* **F10. Run-time constants inside blocks run on every entry**
  (`cc0/z1.raku`): an object constant inside `for ^3` prints `init`
  three times and is a new object each time (`$prev === $o` is False;
  Rakudo: once, True); `sub f { constant R = do { note "r"; 1..3 } }`
  called twice prints `r` three times (compile time once, then each
  call). `sub f($x) { constant C = $x * 2; C }` returns 2 then 10, a
  constant that changes per call (`cc0/p1.raku`; Rakudo: 0 and 0, with
  an uninitialised-value warning).
* **F11. Compile-time order is not source order** (`cc0/o4.raku`):
  `BEGIN note "begin1"; constant X = do { note "const"; 3 }; BEGIN note
  "begin2"` prints `const begin1 begin2`; Rakudo prints `begin1 const
  begin2`. Top-level constants are evaluated in the declaration pre-pass
  (`predeclare_constant`, `decl.rs`) before any `BEGIN`.
* **F12. MicroRaku accepts forward references at compile time** that
  Rakudo refuses (`cc0/o1.raku`, `cc0/s2.raku`): `constant Q = sq(4);
  sub sq ...` and `constant A = B + 1; constant B = 2` are "Undeclared
  routine" errors in Rakudo and work in MicroRaku (they fall back to run
  time).

### Measurements

GC heap on the host, `MICRORAKU_GC_STRESS=1` (a collection before every
allocation, so "live" is exact), relative to a one-line program (49,792
B live after boot). "Run time only" runs the `--compile`d image with
`--run-image`: what a board pays today, since installed programs are
not evaluated at compile time (F4). The image column is the `.mrbc`
size today; the last column is the data the proposed encoding (D2)
would add instead of the code that computes the table. Critic 1
reproduced the 4096 and font peaks (+49,344 B, +7,744 B).

| Program | Live heap added | Peak heap added (run time only) | Allocations at run time | Image today | Proposed table data (ESTIMATE) |
| --- | --- | --- | --- | --- | --- |
| `constant @w = (^256).map({ $_ * 2 })` | 1,056 B | 3,264 B | 268 | 320 B | 1,032 B |
| the same with `* 2.5e0` (Nums) | 5,152 B | 7,360 B | 529 | 336 B | 4,104 B (256 × 12 B Num objects) |
| 256 pairs `($_ * 2, $_ * 3)` | 9,248 B | 11,456 B | 785 | 332 B | 5,128 B |
| font, 96 × `(^8).map(...).List` | 6,560 B | 7,744 B | 2,218 | 428 B | 4,232 B |
| `constant @w = (^4096).map(...)` | 16,416 B | **49,344 B** | 4,108 | 320 B | 16,392 B |
| 200 literal Ints `(0, 2, ...)` | 832 B | 1,568 B | 2 | 1,028 B | 808 B |
| `constant %PINS = led => 25, btn => 15, sda => 4, scl => 5` | 80 B | — | — | — | ~112 B (4 key strings ≈ 64 B + a 48 B map with its index) |
| `my @w = (^256).map(...)` (for comparison) | 1,056 B | — | — | — | — (a variable stays on the heap) |

With the host's evaluation included (`microraku file.raku`), the 256
table peaks at +4,320 B and allocates 536 times: both evaluations of F2.

On the Pico 1's ≈ 82 KB (ESTIMATE), the 4096-entry table holds 20% of
the free heap live and needs 60% of it while it is built; the 96-glyph
font holds 8%. For installed programs these are the numbers this ADR
takes to zero.

## Decisions in one table

| # | Question | Decision | Key number |
| --- | --- | --- | --- |
| D1 | Which values go into the image | Int, Num, Str, Nil, Bool, and Lists, Seqs, Maps (Str keys) and Pairs of them, nested to depth 16; Arrays (holes allowed) and Hashes as content copied once (D5); everything else (objects, enums, type objects, code, Ranges, lazy lists) is unstorable | covers tables, fonts, pin maps |
| D2 | Encoding | Data objects `LIST` (5), `MAP` (6, insertion order plus a sorted u16 index), `PAIR` (7); format **1.3**, written only by images that contain one (lowest-minor rule, enforced by the verifier); container references point forward (acyclic); element words may be itemized containers | LIST 8 + 4n B, MAP 8 + 10n B (+2) |
| D3 | Values at run time | **Image references are the values** (no heap object); ADR 0002 gains I and C bits in image references, I only with C, and I=1,C=0 reserved; accessors with cold image paths; deterministic asserts instead of silent misses | 0 B of GC heap per installed table |
| D4 | Sigils and run-time semantics | `@`: Positional kept, else `.cache`; `%`: `~~ Associative` kept (Pair too), else `.Map`; `$`/sigilless never itemized, on every path; a heap Map (`HF_MAP`) that refuses all writes, printed `Map.new((...))`; Rakudo's mutation messages | fixes F3 |
| D5 | Arrays and Hashes | Stored as content, copied into the heap once when the image starts, into a global the constant names; compile-time code that names one runs in place | one object, as in Rakudo |
| D6 | Compile-time evaluation | As today, plus: textually earlier constants (scalars folded, containers **mirrored** into the evaluation image and mapped back, never recomputed) and earlier top-level subs, transitively; no devices; run-time constants inside blocks are once-guarded; unstorable values run once more at run time (recorded); `--disasm` says why a constant runs at run time | each initialiser runs once at compile time |
| D7 | Evaluator interface | `Vm::write_const` writes straight into the image being compiled (two passes, explicit stack, byte budget as an upper bound); `ConstVal::Word` carries its builder's id; `Unavailable` falls back to run time | board: 1,032 B instead of ~4,096 B of budget for 256 Ints |
| D8 | Where it runs | Host as today; **tethered compiles get a host evaluator** against the prelude environment and the unit (not earlier tethered lines), except on a prelude mismatch or a `num32` target; a `BEGIN` whose value is used runs there too; RAM runs over `max_ram_image` fall back to run-time tables | F4 fixed |
| D9 | Modules, REPL lines, `?abi` | Exported and REPL-line constants (scalar or container) are also globals set by `LOADK` at the start of the unit; importers and later lines fold scalars and read globals for containers; `?abi` unchanged | F9 fixed |
| D10 | Testing | Deterministic `heap_ref` assert; stress mode (literal lists, Pairs, `.Map` of literals become image objects) for spec and difftests in `just test-host`; a method-table test over every Native on image and heap receivers; spec, diff and three-REPL tests; `[qemu]`/`[hw]` budgets including the RAM-placed loop | the GC-stress pattern |

## D1. What becomes an image constant

### Options

| Option | Covers | Against |
| --- | --- | --- |
| Flat lists of Int only | `(^256).map` tables | no Num/Str tables, no fonts as nested lists, no pin maps |
| **Lists, Maps and Pairs of scalars, nested** (chosen) | tables, fonts (lists of lists or of Strs), pin maps (`%PINS`, a list of Pairs), message tables | three data kinds instead of one; every container kind needs VM accessors (D3) |
| Also enums, type objects, Ranges | `constant @C = (red, green)`, `constant R = ^256` | enum values and type objects are heap objects made at run time (their class descriptors live in the GC heap, ADR 0015's territory); a Range rebuilt at run time is one 16 B object, cheap to keep in code |
| Also arbitrary objects (Rakudo serializes everything) | `constant $p = Point.new(...)` | an object's class exists only after the image's class code ran; serializing instances is precompilation, which PROFILE.md lists as Out |

### Decision

A value is **storable** when it is, recursively:

* a small Int, a 64-bit Int (`INT`), a Num (`NUM`), a Str (`STR`), `Nil`,
  `True` or `False`;
* a List or Seq (eager, finite) of storable values;
* an Array of storable values or holes (`EMPTY` slots, `@x[3] = 1`),
  copied once at run time (D5);
* a Map or Hash whose keys are Str and whose values are storable (Hash
  copied once, D5), with at most 65,535 entries (D2's u16 index);
* a Pair of a storable key and a storable value;

nested at most 16 deep (today's limit, "constant nested too deeply").
`.is-lazy` values are not storable (they may be infinite). A pending but
finite lazy list (a `map` not yet consumed) is reified at compile time
(D6). Anything else is **unstorable**: an explicit `Any` or other type
object in an Array (`[1, Any]`) included, since only holes are stored.

## D2. Encoding: format 1.3

### Data objects

Header word as every data object (`kind:8 | size_words:24`):

| Kind | Layout | Size |
| --- | --- | --- |
| `LIST` (5) | `[hdr, flags, e0 .. e(n-1)]`; `n = size - 2` (0 is the empty list) | 8 + 4n B |
| `MAP` (6) | `[hdr, flags:8 \| n:24, k0, v0, ..., k(n-1), v(n-1), idx0..idx(n-1) as u16, padded to a word]`; `size = 2 + 2n + ⌈n/2⌉` | 8 + 8n + 2n B, +2 B when n is odd |
| `PAIR` (7) | `[hdr, key, value]` | 12 B |

`LIST` flags: bit 0 `SEQ` (the value was a Seq, at any depth: `constant
@d = (1, (2, 3).map(* + 1)); @d[1].WHAT` is `(Seq)` as in Rakudo;
`@`-coerced top levels are Lists by D4), bit 1 `ARRAY` (D5); at most
one of them. `MAP` flags: bit 0 `HASH` (D5). Other bits must be 0.

Element words (list elements, map values, pair keys and values) are
ADR 0002 words as in the constant table: a small Int; `NIL`, `TRUE` or
`FALSE`; or an image reference (segment 0, as everywhere in an image) to
the start of an object. A reference to a container has the C bit
(D3) and may have the I bit: the value was itemized where it was stored
(`((1, 2), $(3, 4))`, `a => $(1, 2)`, an Array inside a List), so
`.flat` and `for` keep Rakudo's answers (`constant @l = ((1, 2), $(3,
4)); say @l.flat.elems` prints 3, `cc1/p1.raku`). Map keys are
references to `STR` objects. `EMPTY` (0) is allowed only as an element
of an `ARRAY` list (a hole); `EMPTY_SLIP` and references to `CODE` are
never allowed.

**Map order.** Entries are stored in **insertion order** (the order the
heap Hash or Map had, `vm-core/src/hash.rs`), followed by a u16 index of
the entries sorted by key bytes (UTF-8 byte order is code point order).
Iteration (`.keys`, `.kv`, `for`) uses insertion order, so a `%`
constant iterates the same way whether it was stored or computed at run
time; lookup is a binary search through the index; `.gist` and `.raku`
walk the index, which is the sorted order MicroRaku's heap Hash already
prints (`{a => 2, b => 1}` for keys inserted `b, a`) and Rakudo's Map
gist uses. Rakudo leaves Map iteration order unspecified.

### Writing order and acyclicity

*Amended 2026-12-04 (M7 review; "M7 status notes"): containers are
written **children first**, and every container reference points to a
**lower** offset. Parent first could not hold an earlier constant's
container (D6's mirror word is always earlier).*

The writer (D7) emits containers **parent first** and patches each
parent slot when the child is written, so **a reference from a container
to a container always points to a higher offset**. Leaf objects
(`STR`, `NUM`, `INT`) may be anywhere: they are deduplicated
(`ImageBuilder` already shares strings and numbers) and have no
references of their own. That makes every image value a finite acyclic
graph the verifier checks in one pass without extra memory. Containers
are **not** deduplicated: Rakudo's `constant @s = (1, 2, 3); constant
@t = (1, 2, 3); say @s === @t` prints `False`, and so does MicroRaku.
The same object reached twice (`constant @B = @A`, D6's mirror) is one
object, written once.

### Version

`LIST`/`MAP`/`PAIR` are new data kinds, which ADR 0007 makes a minor
bump: **1.3**. Older VMs refuse 1.3 images with today's version message;
1.3 VMs load every 1.x image. ADR 0011 wrote the newest minor into every
image; from 1.3 the builder writes **the lowest minor whose features the
image uses** (1.2 unless it contains a 1.3 object). ADR 0015 keeps the
format at 1.2, so 1.3 is this ADR's alone.

The verifier enforces the rule: **`LIST`, `MAP` and `PAIR` require a
declared minor ≥ 3** (today it only checks `minor > VERSION_MINOR`,
`verify.rs`), so a builder bug that labels such an image 1.2 fails on a
1.3 VM with a verifier error instead of reaching M6 firmware as "unknown
kind".

In M7 the rule serves no tethered path: the tether client compares the
host's claimed minor with the board's and refuses an older board
(`tether/src/client.rs`), and the build ids differ anyway. Its value is
for M10 Distribution (a released image without container constants
keeps loading on older released firmware); the per-image `HELLO` check
is Later work.

### Verifier rules (added to ADR 0007's list)

* `LIST`: `size ≥ 2`, known flags, not `SEQ` and `ARRAY` together.
  `PAIR`: `size == 3`. `MAP`: known flags, `size == 2 + 2n + ⌈n/2⌉` for
  the `n` in its second word, keys `STR` references, the index entries
  `idx[i] < n` and `key(idx[i]) < key(idx[i+1])` in byte order, and a
  zero pad half-word when n is odd. Since n index values below n name
  strictly increasing keys, they are distinct, so the index is a
  permutation and the keys are distinct: one pass, no memory.
* Every element word is a valid element (above); a reference to a
  `LIST`/`MAP`/`PAIR` has C set and an offset greater than the referring
  object's; a reference to anything else has C clear; **I only with C**;
  `EMPTY` only inside an `ARRAY` list.
* `LIST`, `MAP` and `PAIR` objects only in images declaring minor ≥ 3.
* Constant-table words may now also be container references (C set, I
  clear). Every other reference field (global names, code names, `main`,
  `source`, `K` operands) keeps its kind rule, which now also requires C
  and I clear. The combination I=1, C=0 is refused everywhere (reserved,
  D3).
* `LOADK` of a container constant is valid; no other instruction takes
  one as an operand kind.

Cost: one more `match` arm per kind and a linear scan, using the
verifier's existing object-start bitmap; no new allocation (the board
verifies installed images in place). The fuzz test's independent oracle
learns the same rules, and the fuzzer seeds include images with nested
containers, itemized elements, holes and odd-sized maps.

## D3. Image references as heap-free values

### Options (numbers from the measurements above)

| Option | GC heap: 256 table / 96-glyph font | VM change | Against |
| --- | --- | --- | --- |
| **A. The image reference is the value** (chosen) | 0 B / 0 B | list, hash and pair accessors learn image objects; every site that reads a container's heap words (≈ 40 `kind::LIST`, 26 `kind::HASH`, 12 `kind::PAIR` sites, 12 direct `LF_*` header reads, 15+ direct pair field reads, the hash internals, `list_items`; critic 1's count) uses accessors | every such site must be found (the safety net below) |
| B. A 16-byte heap List header whose buffer word points into the image | 16 B / ~1.9 KB (a nested list's elements are image words, so every inner list needs its own heap header and the outer spine must be on the heap) | `list_get`, `list_set_raw`, `list_reserve` and the direct reads of a list's buffer word; flags and class unchanged | not heap-free for nested data; a lexical constant inlined as `LOADK` would allocate a header per use, so it needs a per-image RAM cache of materialized headers |
| C. Data in the image, copied into the heap by `LOADK` (once, into the constant's global) | 1,056 B / 6,560 B (same live heap as today) | none in the VM | saves start-up time, code and the transient peak (3-49 KB above), not live heap |

A is the only option that makes a table cost nothing in RAM, and it is
what design.md already promises: "String literals, constants and code
are used in place without copying them to the heap, and the GC skips
image references." C stays the mechanism for Arrays and Hashes (D5).

### Value words (amends ADR 0002)

An image reference to a data object has its two low offset bits zero
(objects are 4-aligned), and those are word bits 3 and 4. They become
flags, exactly where a heap reference keeps its I flag:

| Bits | Image reference (`.010`) |
| --- | --- |
| 0-2 | `010` |
| 3 | **I**: itemized (`$(@W)`, `my $x = @W`); only together with C |
| 4 | **C**: the object is a `LIST`, `MAP` or `PAIR` |
| 5-28 | byte offset bits 2-25 (64 MiB per segment, as before) |
| 29-31 | image id / segment |

| C | I | Meaning |
| --- | --- | --- |
| 0 | 0 | a `STR`, `NUM`, `INT` or `CODE` object, as today |
| 1 | 0 | a container |
| 1 | 1 | an itemized container |
| 0 | 1 | **reserved** (refused by the verifier, never made by the VM); kept for a later U (type object) bit on flash-resident objects ("Boot objects in flash") |

Every 1.2 image already satisfies this. `image_off()` masks both bits.
`itemized()` sets I on heap references and on image references with C,
and leaves other image references unchanged (an image string is never
itemized, so string paths see the same words as today);
`is_itemized()` and `decont()` likewise. Rebasing (`LOADK`, segment 7's
virtual bases, which are 16-byte aligned) keeps both bits. Identity
stays "words equal after masking I". The GC predicate is untouched (an
image word is never a heap reference).

Why the C bit: `kind_of` is the VM's universal "what is this" and is
called with strings constantly (string literals are image references;
REPL-line strings live in segment 7, whose lookup is a binary search).
With C, `kind_of` tells a container from a string with one mask-and-
compare and looks up the kind only for containers. Without it, every
image string passing through `kind_of` would pay a segment lookup and
a header read (ESTIMATE 10-20 instructions, more in segment 7).

Why I: Raku itemizes. `my $row = @FONT[$c]; for $row { ... }` must loop
once, and `my @a = $row, 1` must have two elements (both checked against
Rakudo, `cc0/p5.raku`). Without a flag an itemized image list could only
be a heap copy, an allocation per assignment in exactly the loops tables
are read in.

### The VM's access layer

* `kind_of(v)` returns the **heap kind numbers** for image containers:
  `kind::LIST` for `LIST`, `kind::HASH` for `MAP`, `kind::PAIR` for
  `PAIR` (0 for other image objects, as today). Every site that already
  handles Lists, Hashes and Pairs then handles image ones *by default*
  with the right semantics (flattening, `.elems`, smartmatch, `eqv`,
  gist), instead of silently treating an unknown kind as an item.
* The accessors branch on the tag: `list_len`, `list_get` (reads the
  word, rebases an image reference, keeps its I bit), `hash_len`/
  `hash_used`/`hash_slot`/`hash_get`/`hash_exists` (binary search
  through an image Map's index), new `pair_key`/`pair_value` (pairs are
  read with `field(p, 0/1)` today, also in the six pair methods in
  `builtins/src/list.rs`, `sprintf.rs` and `str.rs`), and new
  `list_flags(v)` (`LF_SEQ` for a `SEQ` list, `LF_ARRAY` never) and
  `hash_flags(v)` (`HF_MAP`). Sites that read
  `heap.header(v.heap_ref()).flags()` after a kind check (`is_array`,
  `is_lazy_list`, `class_of`, `builtins::is_array`, the `kind::LIST if
  is_array` arms in `interp.rs`) switch to these.
* **Image branches are cold.** On the hot inlined paths (`kind_of`,
  `decont`, `itemized`, `list_len`/`list_get` on the `INDEX` fast path),
  each image branch is one compare plus a call to a `#[cold]
  #[inline(never)]` function. On the RP2040 `run_loop` runs from SRAM
  (`.data.ram_func.vm_run_slice`, 15,368 B on v6m, ADR 0014's
  measurement table), so inlined image code would cost SRAM, not only
  flash; D10 adds a ratchet on that section.
* Writers that can fail (`list_reserve`, `hash_set`) return the
  immutable error for an image value and for a heap Map (`HF_MAP`), so a
  missed refusal at a call site is still an exception, never a silent
  no-op. Infallible writers (`list_set_raw`, `hash_delete`,
  `hash_clear`, `set_field`, `heap.set_flags`, `set_scan`) `assert!` in
  release builds that their target is a heap reference: they are not
  hot, and a miss is then a deterministic panic instead of a write
  through an aliased word.
* `Value::heap_ref()` `debug_assert!`s `is_heap()`. This is the
  deterministic net: an image reference's word, masked to a heap
  offset, is a large offset for segments 1-7 (a bounds panic) but for
  segment 0 it lands inside the boot objects (critic 1: offset `o`
  becomes heap offset `o << 3 | 0x10`), where `Heap::header`'s
  live-object `debug_assert!` can pass by chance. With the assert, any
  site that still reads a heap word of an image value panics in every
  debug run, whatever the segment. Should an existing caller apply
  `heap_ref` to a non-heap word on purpose (UNVERIFIED; none is known),
  it moves to an unchecked variant in step 4.
* **The prelude holds no container constants** in M7 (segment 0 is the
  prelude's `core.raku`): the prelude build refuses one. A miss in a
  release build then panics (segments 1-7) instead of reading boot
  objects. Lifting the rule is Later work, after M7's field reports.
* `class_of`: `LIST` → List (or Seq with `SEQ`), `MAP` → Map, `PAIR` →
  Pair. An `ARRAY`/`HASH`-flagged object reached without its copy (only
  a hand-made image can do that) is a List or Map, read-only.

Cost (ESTIMATE, to be measured by D10's `[qemu]` benchmark): `kind_of`
+1-2 instructions for non-heap values; `list_get` +1 branch for heap
lists; reading an image element is the segment lookup (direct for
segments 0-6) plus one load and a rebase test, ~10-15 instructions more
than a heap element. Flash +1.5-3 KB on the VM; the RAM-placed loop
+0.1-0.3 KB with cold branches (ESTIMATE, measured in step 9). Reading
flash through XIP misses the 16 KiB cache on random access to large
tables; the cost per miss on the RP2040 and RP2350 is UNVERIFIED (D10
measures it).

### Mutation and other operations

Messages follow Rakudo 2026.09 (`cc0/r1.raku`, `cc0/m1.raku`,
`cc0/w2.raku`); the exception classes stay `X::AdHoc` in MicroRaku
(Later work: `X::Assignment::RO`, `X::Immutable`).

| On an image List / Map / Pair, or a heap Map | Result (message as in Rakudo) |
| --- | --- |
| `.push`, `.pop`, `.shift`, `.unshift`, `.splice`, `.append`, `.prepend` | "Cannot call 'push' on an immutable 'List'" (the method's name) |
| `@W[0] = 5` | "Cannot modify an immutable List ((0 2 4 6))" |
| `for @W { $_ *= 2 }` | "Cannot assign to an immutable value" (as MicroRaku says today) |
| `for @W -> $x is rw` | the writable-container error, as for a heap List today |
| `@W = ...` on an `@` constant | refused, "Cannot assign to an immutable value" (today's message, kept) |
| `%M<new> = 1` | "Cannot add key 'new' to an immutable Map" |
| `%M<a> = 1` | "Cannot change key 'a' in an immutable Map" |
| `%M<a>:delete` | "Can not remove values from a Map" |
| `%M = ...` on a `%` constant | "Cannot modify an immutable Map (...)" (today it succeeds silently, F3) |
| `my @a = @W`, `@W.sort`, `.map`, `.reverse`, `\|@W` in a list | new heap objects, as for heap Lists; elements stay image words |
| `@W[$i]`, `@W.elems`, `for @W`, `@W.kv`, `%M<k>`, `%M.keys`, `.raku`, `.gist`, `eqv`, `~~` | read in place, no allocation |
| `===` | identity: the same constant is the same word; two equal constants are different objects (no dedup, D2) |

## D4. Sigil coercions and run-time semantics

| Sigil | Rule (Rakudo 2026.09, probed) | MicroRaku after M7 |
| --- | --- | --- |
| `@` | Positional (List, Array, Range) kept; anything else `.cache`d: a Seq becomes a List, a lazy Seq a lazy List, `5` becomes `(5)` | the same, on both paths: the evaluation image (D6) and the run-time initialiser end with `&__const-positional` (prelude) |
| `%` | `~~ Associative` kept (Hash, Map, **Pair**: `constant %p = led => 25` stays a Pair and `%p<led>` is 25); anything else `.Map` | the same with `&__const-associative` (MicroRaku's Pair already does Associative, `vm-core/src/class.rs`); `.Map` returns a heap Map |
| `$`, sigilless | no coercion (a Seq stays a Seq); never itemized | the value is bound with I clear **whatever its location**: an image word (`Loc::Const`), a global (run-time constants, D5's globals, D9's globals) or a register. `for $l`, `for $r` (a Range), `for $a` (an Array), `for $p` (a List of objects) iterate the elements |

Two prelude subs rather than compiler special cases, because `.cache`
runs user code (a Seq's generator), which only the interpreter may do
("Rust never calls Raku code directly"). `.cache` is fixed to return a
List (it says `Seq` today).

**A heap Map.** Run-time `%` constants (no evaluator, or an unstorable
value) and `.Map` need an immutable Hash: a Hash header flag `HF_MAP`.
`class_of` answers Map; `hash_set` refuses it (D3), and so do whole-
container assignment, `:delete`, `.push`/`.append` and every other Hash
method that writes; `.clone` keeps `HF_MAP`. Without it, `constant %h`
would be a Map when evaluated at compile time and a mutable Hash
otherwise.

**Printing a Map** (image or heap): `say %m` and `.gist` print
`Map.new((a => 1, b => 2))`, `.raku` prints `Map.new((:a(1),:b(2)))`,
both sorted by key (`cc0/y1.raku`, `cc0/p6.raku`); `put`/`.Str` print
`a\t1\nb\t2` as for a Hash.

## D5. Arrays and Hashes in constants

Rakudo's `constant @a = [1, 2, 3]` is one mutable Array, created at
compile time (`@a[0] = 9` works, `constant @b = @a; @b.push(2)` changes
`@a`). An image cannot hold a mutable object, and re-running the
initialiser (today) runs it twice.

Decision: the content is written with `ARRAY`/`HASH` flags (holes as
`EMPTY`); the compiler gives such a constant a global (a `DEFINE`-only
one when it is neither `our` nor exported; lexical constants inside
routines too, so every use sees the same object) and initialises it at
the start of the image's main code with `LOADK` and a call of
`&__const-copy`, which copies, deep, every Array and Hash and every
List, Map or Pair on the path to one; subtrees without a mutable
container stay image words. The heap holds what Raku semantics require
to be mutable, nothing else. Each run of an installed program starts
from the image's content, which is what a Rakudo precompiled module
does too.

**Compile-time code that names a mutable constant runs in place** (at
run time, against the one global): `constant @a = [1]; BEGIN
@a.push(2); say @a` prints `[1 2]` as in Rakudo and today
(`cc0/o5.raku`), and `constant @b = @a` makes `@b =:= @a` (`cc0/x1.raku`).
A compile-time copy could do neither.

## D6. Compile-time evaluation

### What runs at compile time, and in which order

Unchanged: every `constant` initialiser that does not fold, and every
`BEGIN`, when an evaluator is present (D8). The evaluation image's
value is coerced (D4) and then made eager by `&__const-prep` (prelude):
pending finite lazy lists, including Seqs nested inside lists, are
reified to depth 16 by the interpreter; an `.is-lazy` value is left
lazy and so becomes unstorable.

Order: top-level constants are evaluated in the declaration pre-pass,
in source order, before the main pass runs any `BEGIN` (F11). This is
kept and recorded in `known-divergences.txt` (Rejected says why).
"Earlier" below means textually earlier, which the pre-pass order
respects.

### What compile-time code sees (fixes F5)

| Name | Today | M7 |
| --- | --- | --- |
| prelude, builtins | yes | yes |
| earlier REPL lines | yes on the host and the board's REPL | the same; **not** on the tethered REPL (D8: the computer's evaluator never ran those lines), where such a constant runs on the board as today |
| an earlier scalar constant of the unit | no (compile fails → run time) | yes, folded (the evaluating compiler gets the outer compiler's **scalar** constants only; container words never reach another builder, D7) |
| an earlier storable container constant of the unit | no | yes, **mirrored**: its object graph is copied from `out` into the evaluation image, and D7's writer maps every copied container back to its `out` word, so the initialiser runs once, `===` and `=:=` hold, and a table computed from a table with `rand` agrees with it (`cc0/x1.raku`, `cc0/v2.raku`, `cc0/p4.raku` match Rakudo) |
| an earlier mutable (Array/Hash, D5) or unstorable constant | no | no: the evaluation runs in place (D5) |
| a top-level `sub` declared **before** the constant, and the subs it calls, all declared before it | no | yes: compiled into the evaluation image as lexical subs, so the image defines no global |
| a later sub or constant (`constant Q = sq(4); sub sq ...`, `constant A = B + 1; constant B = 2`) | runs at run time (F12) | the same; Rakudo refuses these at compile time, MicroRaku keeps running them at run time (recorded) |
| the unit's `my`/`our` variables, classes, roles, enums | no | no |
| modules the unit uses | no (ADR 0013) | no (Later work) |

Collecting the dependencies is a walk over the initialiser's AST and the
bodies of the subs it names, against the unit's top-level declarations
that the pre-pass already lists. When it fails, the constant runs at run
time and `--disasm` says why: `; constant @T at run time: uses $v`,
`uses &sq (declared later)`, `uses @a (an Array constant)`, `value is a
Point (unstorable)`, `evaluator unavailable: <reason>`.

Recorded consequences, in `known-divergences.txt`:

* A sub compiled into an evaluation image has its own `state`: `sub g {
  state $n = 0; ++$n }; constant @A = (^3).map({ g() }); say g()` prints
  1 at run time, Rakudo 4 (`cc0/o6.raku`).
* A sub that closes over a unit variable runs the constant at run time,
  where the variable has its value (Rakudo: the uninitialised value,
  `cc0/o2.raku`).
* Container identity is kept within a unit only. A constant built from
  a constant of an earlier REPL line or of a module is a copy.

### What compile-time code cannot do

Compile-time code runs on the computer for host and tethered compiles,
so it must not observe the computer's simulated board as if it were the
target. MMIO is refused already (ADR 0011). M7 extends the refusal to
every device: `Pin.new`, PWM, UART and the HAL's other devices die with
"compile-time code cannot use pins: BEGIN and constant run while the
program is compiled", on the host, the tether and the board alike, so a
program behaves the same wherever it is compiled. `Board::chip()` and
`Board::name()` (ADR 0014 D6) answer for the **target**: the board's
`HELLO` values in a tethered compile, `rp2350`/`sim` for a host run, the
board itself on its REPL. `now`, `sleep`, `rand`, `say` and `note`
work and happen on the compiling side, as in Rakudo.

### Run-time constants

A constant that runs at run time (unstorable value, no evaluator, or a
dependency it cannot see) is evaluated **once per run**, as in Rakudo:

* At the unit's top level its statement runs once anyway.
* Inside a block, a loop or a routine (F10), the compiler gives it a
  hidden `DEFINE`-only global and a once-guard: the first time the
  scope is entered the initialiser runs and its value is stored; later
  entries read the global. No new opcode (the guard is a global read and
  a conditional jump; step 2 picks between testing for `EMPTY` and a
  hidden flag global). `z1.raku` then prints `init` once and `True`.
* A constant that depends on a variable takes its first run-time value
  (`f(1)`, `f(5)` both return 2); Rakudo uses the uninitialised
  compile-time value (0, with a warning). Recorded.

### Unstorable values

The compile-time value is dropped and the initialiser runs **once more
at run time**, so its side effects happen at compile time and once at
run time (F2). After D1 this is limited to objects, enum values, type
objects, code, Ranges and lazy values, and the `--disasm` reason names
the type. It goes into `known-divergences.txt`. Making it an error
would reject ordinary Raku (`constant $origin = Point.new(:x(0),
:y(0))`); a warning on every run would be noise for a correct program.

## D7. The evaluator writes into the image

### Interface

```rust
pub enum EvalError {
    /// The evaluator could not load or link the image (a name it does not
    /// have): the constant runs at run time, with this reason.
    Unavailable(String),
    /// The evaluation died: a compile error, as today.
    Died(String),
}

pub trait Evaluator {
    /// Loads and runs `image` (compiled in the same environment) and
    /// returns its value: scalars as `ConstVal`s, containers written into
    /// `out` (the image being compiled) as `ConstVal::Word`. `mirror`
    /// maps containers of `image` copied from `out` (D6) to their words
    /// in `out`, sorted by offset.
    fn eval(&mut self, image: Vec<u8>, out: &mut ImageBuilder, mirror: &[(u32, u32)])
        -> Result<ConstVal, EvalError>;
}
```

`ConstVal::List` is replaced by `ConstVal::Word { word, mutable,
builder }`: the constant-table word of an object already in `out`,
whether it holds an Array or Hash (D5), and the id of the
`ImageBuilder` it belongs to (a counter). `const_word` refuses a `Word`
whose builder is not the one it emits into (a compile error, never a
silent `LOADK` of an offset in another image), and the evaluating
compiler receives only scalar constants. `declare_constval` declares
containers as `Loc::Const` like scalars, and `LOADK` replaces
`load_constval`'s one-register-per-element `NEWLIST` (F1).

The walk lives once in `vm-core` (`Vm::write_const(v, out, mirror,
budget)`), replacing the two `to_const` copies (F8):

1. **Measure.** An explicit stack of at most 16 `(container, index)`
   frames (no Rust recursion, ~200 B of stack) visits the value, decides
   storable or not, and adds up an **upper bound** of the bytes the new
   objects and the builder's bookkeeping will take: object bytes, plus
   for each string or number not already in `out` its dedup entry (16
   B) and copy; duplicates inside the value are counted each time
   (detecting them would allocate). A container of the evaluation image
   that is in `mirror` counts 0 and is not entered. Nothing allocates,
   so nothing moves and nothing needs rooting. (*Amended 2026-12-04*:
   each container is visited once, through a sorted set of the visited
   containers on the Rust heap, allocated fallibly within the budget:
   counting every path made a 13-list value with 4^12 paths "too large",
   and the walk exponential.)
2. **Check.** Unstorable → `ConstVal::Runtime`; deeper than 16 → the
   existing "constant nested too deeply" error; more bytes than the
   budget → the existing "too large for the board's RAM" error, now with
   the size.
3. **Write.** `out` reserves the bytes once (fallibly), then the same
   walk writes parent-first and patches parents (D2); a mirrored
   container is emitted as its `out` word (I bit from the source); a
   container reached twice in the same value is written once (a small
   offset map, reserved in this step). Map entries keep their order and
   the sorted index is built in a reserved array.

The builder learns `begin_list(n, flags)`, `begin_map(n, flags)`,
`add_pair`, `set_slot`, `copy_from(&other, word)` (the mirror) and the
1.3 feature mark.

### On the board (amends ADR 0012)

`BoardEval` charges the measured upper bound, not a `ConstVal` tree: a
256-Int table costs 1,032 B of budget instead of ~4,096 B (ESTIMATE,
F7). `CONST_COPIES` (the budget is a tenth of the free Rust heap) was
sized for the tree and its copies; step 6 re-derives it from the new
path's measured peak (the data in `out`, `finish()`'s copy into the
image bytes, the dedup entries; ESTIMATE about three bytes of Rust heap
per table byte at the peak). The line's image lives in the Rust heap for
the session (as every REPL line's image does), so a REPL table costs
Rust heap instead of GC heap, counted against `repl_budget` /
`repl_heap_reserve` as before. Evaluation images are also kept for the
session (`BoardEval::eval` uses `load_owned`), and a mirror makes them
larger; D10 measures this, and freeing them is Later work. The builder's
string dedup is a linear search, so a 4096-string table does ~8M
comparisons on the board (ESTIMATE, a fraction of a second; UNVERIFIED).
The writer and the dependency walk run only in builds with the
compiler; a tethered-only firmware carries only the VM's readers.

## D8. Where compile-time code runs

| Path | Today | M7 |
| --- | --- | --- |
| `microraku file.raku`, `--compile -o`, host REPL | host run VM | the same, with D6's rules |
| `microraku --board file.raku`, `--install`, tethered REPL | nothing at compile time | **constants evaluated on the computer**: `port-host` builds a compile-time VM (builtins, the same prelude images the board has, `hal-fake` with no devices, the board's chip and name from `HELLO`) and passes it to `FrontEnd`, whose compile functions take an `Option<&mut dyn Evaluator>` like `compiler::compile` |
| board standalone REPL | session VM | the same, writing into the line image (D7) |

**Environment.** Tethered evaluation images are compiled against the
prelude environment plus the unit, not the session environment with
earlier lines' exports (`FrontEnd.env`), since the computer's VM never
ran those lines: a constant that names one runs on the board, with a
`--disasm` reason. Any load or link failure in the host evaluator is
`EvalError::Unavailable`, never the hard error "An exception occurred
while evaluating a constant or BEGIN" (`Compiler::evaluate`, `decl.rs`),
so valid tethered input never stops compiling.

**When the computer's answer is not the board's.** The `HELLO` build id
is a CRC of global names, not of code, so the computer evaluates with
its own build: the tables follow the host's checkout. The host does not
evaluate (the constant runs on the board, as today, with a reason) when
the board's prelude CRC differs from the host's (today only a warning,
`client.rs`) or when the target is `num32` (an M9 candidate whose Nums
are f32; none exists in M7). One known difference remains: on the
RP2040 the board's Num `+ - * /` go through the boot ROM and flush
subnormal results to zero (ADR 0014 D4), the computer's do not, so a
table of subnormal Nums differs. Recorded.

**BEGIN on the tether.** A `BEGIN` in statement position stays in place
on the board (its usual effects, declarations and globals, must exist
there), as `t/repl/begin.txt` records. A `BEGIN` whose value is used
(`my @t = BEGIN (^4096).map(...)`, a common Rakudo idiom for a
compile-time table) runs on the computer like a constant, unless its
evaluation image defines globals or D6's walk fails. An evaluation image
that defines globals (`constant C = do { our $q = 1; 2 }`) also runs in
place. Everywhere else compile-time output (`note` in an initialiser)
appears on the computer, before the program runs, as on the host.

This is the decision that delivers "the computer runs the Raku, the
board gets the numbers": an installed program's tables arrive as image
data, and the RP2040 never runs the code that made them. It also makes
the tethered-only size profile (ADR 0014 D3) lose nothing here.

**Programs run from RAM.** `microraku --board file.raku` (not
`--install`) sends a RAM image limited by `max_ram_image` (16 KiB on the
Pico 1, 32 KiB on the Pico 2, `ports/rp2/logic/src/boards.rs`), held in
the Rust heap. A 4096 table alone is 16,392 B, so refusing would
regress a program that runs today (it builds the table at run time:
+49 KB peak against ≈ 82 KB free, ESTIMATE). `HELLO` gains a trailing
`max_ram_image` field (appended under protocol 1, as ADR 0014 D7 did for
`chip` and `repl`); when a RAM image exceeds it, the host recompiles
with container constants left to run time (today's behaviour) and
prints a warning naming `--install`. (*Amended 2026-12-04*: any RAM
image the evaluator made larger than `max_ram_image`, whatever its
version, since a folded scalar can do it too; the recompile is used when
it is smaller.) For a RAM run the table moves from
the GC heap to the Rust heap at about the same size; the start-up peak
goes, the live cost does not. The saving in live RAM is for installed
programs.

## D9. Modules, REPL lines and `?abi`

* An `our` or exported container constant (ADR 0013
  `constant_globals`) sets its globals with `LOADK` + `SETGLOBAL` at
  module init instead of `load_constval`'s `NEWLIST`. Importers on the
  host fold only scalar constants (`SymInfo::Const` never records a
  `ConstVal::Word`, which names an object in one builder); for a
  container they read the global, as importers on the board already
  do. Programs and modules are linked into one image, so the object is
  in the same image either way.
* **REPL lines follow the module rule (fixes F9).** In a
  `UnitKind::Repl` unit every folded constant, scalar or container, is
  also an exported `DEFINE` global set by `LOADK` at the start of the
  line, and its `SymInfo` is recorded; later lines fold scalars and read
  the global for containers. The same on the host, standalone and
  tethered REPLs.
* Constants stay `my`-scoped by default (Rakudo: `our`, so
  `M::X` works for `module M { constant X = 5 }`; MicroRaku says
  "Undeclared name", `cc0/u1.raku`). Pre-existing, now recorded in
  `known-divergences.txt`; changing it is Later work with ADR 0013.
* Compile-time code still sees no modules (PROFILE.md, ADR 0013).
* `?abi` (ADR 0014 D7) is unchanged. Its prelude CRC now also identifies
  the prelude that computed the program's tables; a firmware with
  another prelude still runs them, as the data does not depend on the
  builtins.
* `?mmio` is unaffected: compile-time code cannot reach MMIO.

## D10. Testing

* **Deterministic asserts** (D3): `heap_ref` in debug, the infallible
  writers in release, the fallible writers' errors.
* **Image-object stress mode** (`MICRORAKU_IMAGE_LISTS=1`, a
  `CompileOptions` flag): the compiler turns, in rvalue positions, every
  list literal whose elements are all literals (`(1, 2, 3)`, `<a b c>`,
  nested) into an image `LIST`, every literal Pair into an image `PAIR`,
  and every `.Map` of a literal list of Pairs into an image `MAP`. The
  whole spec suite and the difftests run in this mode in `just
  test-host`, next to the GC-stress run, in a debug build. (*Clarified
  2026-12-04*: the GC-stress run of the whole suite is `just
  spec-stress`, outside `just gate` as before M7; the gate runs
  `t/spec/constant-gc.raku` under GC stress, with and without this mode,
  in `crates/port-host/tests/cli.rs`.) Expected
  divergences in the mode (a literal evaluated twice is now the same
  object for `===`) are listed in the test runner, not in
  `known-divergences.txt`.
* **Method-table test** (`vm-core`/`builtins` unit test): for every
  Native registered on `Bt::List`, `Seq`, `Map`, `Hash`, `Pair` and
  `Any`, call it with an image receiver and with the equivalent heap
  receiver (and an `HF_MAP` heap Map), with a fixed argument set per
  arity, and compare the result's `.raku` or the exception message.
  Exhaustive by construction, including the methods the stress mode
  cannot reach (`push`, `append`, `DELETE-KEY`, `keys`, `kv` on a Map).
* `t/spec/constants.raku`: F2-F12, every row of D3's mutation table,
  D4's sigil table (the Pair, Range, Array and List-of-objects `$`
  cases), D5 (`=:=`, `BEGIN @a.push`), D6's visibility table (mirror
  identity, a chain printing once, `rand` agreement, once-guarded
  constants in loops and routines), nested tables, holes, itemized
  elements (`.flat`), Maps (lookup, `:exists`, insertion-order `.keys`,
  sorted gist, mutation refused), Pairs, `$(@W)`, Nums and 64-bit Ints
  in tables, the 4096 table, 1,000-element literal and word lists (F6).
* `t/diff/constants.raku` against Rakudo: the same semantics, printed.
* `t/repl/constants.txt`: constants on the host, standalone and
  tethered REPLs (all three targets, unlike `begin.txt`), including F9
  (scalar and container constants used on a later line). Cases whose
  output differs by design between the REPLs (a tethered compile-time
  call of an earlier line's sub) stay out of it.
* `bytecode` unit tests and fuzz: hand-built images for every verifier
  rule (a backward container reference, unsorted or duplicate index
  keys, an index out of range, a C bit on a string, I without C, I in a
  constant word, `EMPTY` outside `ARRAY`, `ARRAY|SEQ`, a LIST in an
  image declaring 1.2).
* Budgets: `[qemu]` a `const-table` benchmark (icount of 10,000 reads,
  heap and image), a heap ratchet for the 256 table program (GC heap
  after boot + 0 B), and a ratchet on the size of the RAM-placed loop
  (`.data.ram_func.vm_run_slice`) for v6m and v8m; `[hw]` on the Pico 1
  and Pico 2: the 4096-entry table installed, GC heap free unchanged by
  it (±16 B), time to its first line, 10,000 random reads from flash
  versus from a heap copy (the XIP cost, UNVERIFIED above), and the
  board REPL's Rust heap after ten table-constant lines (evaluation
  images kept, D7).

## Implementation plan (M7, in order)

1. **Long literals (F6).** `Compiler::list` releases registers in its
   `> 200` branch; word lists get the same incremental branch.
   *Exit:* 1,000-element `(...)`, `[...]`, bare and `<...>` lists
   compile and run on the host (spec test); `just gate`.
2. **Run-time semantics, no format change.** `$`/sigilless constants
   bound without I on every location (F3); once-guarded run-time
   constants inside blocks (F10); REPL-line constants as globals (F9,
   D9); `&__const-positional`, `&__const-associative` (Pair kept); the
   `.cache` fix; `HF_MAP` with every write refused, `Map.new((...))`
   printing; Rakudo's mutation messages; the `known-divergences.txt`
   entries of D6 and D9.
   *Exit:* the run-time cases of `t/spec/constants.raku` and
   `t/diff/constants.raku` pass (`cc0/s1`, `z1`, `w2`, `q2`, `y1`
   probes match Rakudo or a recorded divergence); `t/repl/constants.txt`
   (F9 part) passes on all three REPLs; `just gate`; `just test-qemu`.
3. **`bytecode` 1.3.** The three kinds (MAP with its index, holes,
   itemized elements), the builder API (parent-first writing,
   `copy_from`, the lowest-minor rule), the I and C bits in the image
   reference helpers, the verifier rules including "minor ≥ 3",
   disassembly (`K3 ; List(256)`), fuzz oracle and seeds.
   *Exit:* a unit test per verifier rule; fuzz smoke run clean; every
   existing image (spec programs, prelude) is byte-identical and still
   declares 1.2.
4. **`vm-core` access layer.** The value bits (ADR 0002 amendment),
   `kind_of`, the accessors with cold image paths, `list_flags`/
   `hash_flags`, `class_of`, the fallible writers' errors and the
   release asserts, `heap_ref`'s `debug_assert!`, the prelude's
   no-container check.
   *Exit:* unit tests over hand-built images; `just gate` with the
   `heap_ref` assert live (no existing caller trips it); the RAM-placed
   loop's size delta reported for v6m.
5. **Safety net.** The stress mode (lists, Pairs, `.Map` of literals)
   in `just test-host`; the method-table test; fix every site they find.
   Only then is A relied on.
   *Exit:* spec suite and difftests green in the mode in a debug build;
   the method-table test green for every registered Native.
6. **The writer.** `Vm::write_const`, `ConstVal::Word` with its builder
   id, the new `Evaluator` signature and `EvalError`; `HostEval` and
   `BoardEval` use it and both `to_const` copies go; `&__const-prep`,
   `&__const-copy`, D5's globals; `CONST_COPIES` re-derived.
   *Exit:* F1 and F2 fixed (`init` printed once); the 256 table program
   adds 0 B of GC heap at run time (`[qemu]` ratchet); the board REPL
   accepts a 256-Int table within its budget (QEMU tether test).
7. **Dependencies (D6).** Earlier scalar constants folded, earlier
   containers mirrored, earlier subs transitively, mutable constants in
   place, the `--disasm` reasons; the device refusal and the target's
   `Board::chip()`/`name()` at compile time.
   *Exit:* `cc0/x1`, `v2`, `p4`, `o5` print as in Rakudo; `o6`, `o2`,
   `o1`, `s2` print the recorded divergences; a `--disasm` test per
   reason.
8. **Tethered evaluator (D8).** The compile-time VM in `port-host` and
   `tether`; the prelude-plus-unit environment and `Unavailable`; the
   prelude-CRC and `num32` opt-outs; the `BEGIN` value rule; the
   `max_ram_image` `HELLO` field and the RAM fallback.
   *Exit:* `t/repl/constants.txt` passes on all three REPLs; on the
   QEMU tether, `--install` of the 4096 table yields image data and no
   table code in `--disasm`, and a `--board` run of it on a 16 KiB
   `max_ram_image` board definition falls back with the warning;
   line 1 `sub sq`, line 2 `constant Q = sq(4)` works on the tethered
   REPL.
9. **Budgets and hardware (D10).** On the Pico 2 and the Pico 1; flash
   ratchets re-based with the reason (VM accessors, writer, dependency
   walk: +3-5 KB with the compiler, +1.5-3 KB tethered-only, ESTIMATE).
   *Exit:* the `[qemu]` and `[hw]` keys of D10 recorded in
   `budgets.toml`; GC heap free unchanged (±16 B) by an installed 4096
   table on both boards; the XIP read cost and the REPL's evaluation-
   image retention measured and written into this ADR.

Docs when the code lands: PROFILE.md's `BEGIN, constant` row ("evaluated
at compile time; Ints, Nums, Strs and Lists, Maps and Pairs of them are
stored in the image, other values are computed once more at run time;
compile-time code sees the unit's earlier constants and subs, not its
variables or modules, and cannot use devices"), design.md
("Compile-time evaluation", "Value representation"), ADR 0002 and ADR
0007 (sections pointing here), `docs/board.md` (tables live in flash
when installed, in the Rust heap when run from RAM, run-time tables
over `max_ram_image`), `known-divergences.txt` (the entries named in
D6, D8 and D9).

## Rejected

* B (heap header, image buffer) and C (copy at load) as the general
  mechanism (D3): not heap-free for nested data, or not at all. C
  remains the Array/Hash path (D5).
* Looking up the kind of every image reference in `kind_of` instead of
  a C bit (D3): a segment lookup for every string literal.
* An FNV index in image Maps like the heap Hash (D2): the verifier
  would have to check it; a sorted index needs only adjacent
  comparisons.
* Sorted entries without an index (the proposed version): iteration
  order would depend on whether a `%` constant was storable; the index
  costs 2 B per entry.
* Deduplicating equal containers (D2): changes `===`.
* Recomputing earlier container constants in each evaluation that uses
  them (the proposed D6): runs an initialiser k(k+1)/2 times for a chain
  of k, breaks `===`/`=:=`, and makes a table built from a `rand` table
  disagree with it.
* Mapping `out`'s bytes as a read-only VM segment during an evaluation
  (critic 0's form of the fix): needs a raw-data segment API in the VM
  and a borrow of a buffer that `write_const` then grows (on the board,
  a reallocation under a live segment); the mirror copies only what the
  evaluation names, with builder operations only.
* Keeping compile-time values alive in the evaluating VM between
  evaluations: the board's session VM would hold a second copy of every
  table in the GC heap; the mirror needs no state between evaluations.
* Evaluating constants in source order with `BEGIN`s interleaved (F11):
  the pre-pass is what lets code compiled before a constant's position
  fold it; the order difference shows only in compile-time output.
  Recorded instead.
* Accepting later subs and constants at compile time (the proposed D6,
  "declared anywhere, as Raku subs are"): Rakudo refuses them, and an
  acyclic, textually-earlier closure is simpler to collect.
* A compile error or a run-time warning for unstorable constants (D6):
  rejects or nags ordinary Raku; `--disasm` gives the reason.
* Refusing RAM runs over `max_ram_image` (the proposed D8): regresses
  the Pico 1. Retrying after a "too large" reply instead of a `HELLO`
  field: needs a distinct error and a second upload.
* A new opcode to load image containers: `LOADK` already loads any
  constant word.
* Keeping a `ConstVal` tree for board compiles (D7): 16 B per element
  against a tenth of the Rust heap.
* Letting the board compile installed programs so constants evaluate
  there: the tethered-only Pico has no compiler, and the board's RAM is
  the resource this ADR saves.
* Making constants `our`-scoped by default in M7: changes ADR 0013's
  module rules; recorded instead.

## Boot objects in flash (not decided here)

ADR 0015 leaves "boot objects in flash" (≈ 50 KB of RAM on the RP2040)
to this ADR because flash objects need a new reference form. D3 gives
image references the pieces for *immutable* data (an I bit, a cheap
container test) and reserves the combination I=1, C=0, which can mean U
(type object) for a flash-resident object without 8-byte alignment or a
bit taken from the segment id. What it does not give, and why it is not
M7:

* **Boot objects are not immutable.** ADR 0015 measured the boot set
  (1,801 objects, 49,808 B after the prelude) as effectively immortal
  but written to: `Test`'s array, and `add_method` on a builtin class is
  possible; REPL redefinitions bump per-name generations (design.md,
  "Dispatch"). Flash objects would have to be split into a read-only
  part and a RAM part, per class.
* **Most of it is class descriptors** (VM builtin classes 32,304 B,
  Rust builtins 18,048 B, prelude images 9,632 B of the 59,984 B at
  boot; ADR 0014's memory report 1.3). `class_of` returns heap
  references and the method lookup reads heap words. Classes in flash
  would need a second method-table reader, a larger change than D3 and
  on hotter paths (every method call).
* **Its measure is different.** It saves fixed RAM per firmware, not per
  program; it would be built and measured against ADR 0015's immortal
  prefix, which already removes the boot set's mark cost.

Recorded as Later work; an ADR of its own would start from D3's value
bits and the reserved combination.

## Later work

* Enum values, type objects and Ranges in images; objects stay Out with
  precompilation.
* Compile-time folding of reads (`@W[3]`, `@W.elems`, `%PINS<led>`) into
  literals.
* Literal-only list literals as image constants outside constants (the
  stress mode as an optimisation), if the `===` difference is accepted.
* Packed tables: `Blob`/native arrays (PROFILE.md Later) as image data,
  1 B per byte: a 96 × 8 font is 768 B instead of 4,232 B as nested
  Lists.
* Modules visible to compile-time code (their mainlines would run on the
  computer); earlier tethered REPL lines visible to it.
* Container constants in the prelude (D3's segment-0 rule).
* Freeing board evaluation images after `write_const` when nothing can
  refer to them; a hashed dedup in `ImageBuilder` for large string
  tables on the board.
* Programs larger than `max_ram_image` run from the spare flash slot
  instead of RAM (ADR 0010's slots, without making it current), instead
  of D8's run-time fallback.
* `X::Assignment::RO` and `X::Immutable` instead of `X::AdHoc` for every
  immutable List and Map.
* The `HELLO` format check per image (with the lowest-minor rule, a
  newer host could drive an older firmware for images that do not need
  the newer minor); M10 Distribution decides.
* `our`-scoped constants by default (D9).
* Boot objects (builtin classes, method tables) in flash, starting from
  D3's value bits (above).

## Consequences

* An installed program's `constant` table costs flash and nothing in
  the GC heap; the 4096-entry table frees 16 KB live and 49 KB of
  start-up peak, and the RP2040 runs none of the code that computed it.
  A RAM run keeps its tables in the Rust heap (no peak) or, over
  `max_ram_image`, computes them at run time as today.
* Installed and `--board` programs evaluate constants on the computer;
  the tethered-only firmware gets the same tables as the standalone one.
* Constants behave as in Rakudo in the cases probed: each initialiser
  runs once at compile time, `@` constants are Lists, `%` constants Maps
  (or the Pair they were), `$` constants never itemized, mutation
  refused with Rakudo's messages, identity kept between constants of a
  unit, run-time constants once per run. Remaining differences are
  recorded: unstorable values run once more at run time, compile-time
  `state` is separate, forward references fall back to run time,
  pre-pass order, `my` scope by default.
* Folded constants are visible on later REPL lines.
* List literals of any length compile.
* The value word gains two image-reference flags and one reserved
  combination (ADR 0002); every existing image and constant word is
  unchanged.
* Images with container constants are format 1.3 and need M7 firmware;
  other images stay 1.2.
* The VM's list, hash and pair code has two representations behind one
  set of accessors, guarded by deterministic asserts, a stress mode and
  an exhaustive method test in the gate, at a small cost per access (to
  be measured, including the RP2040's RAM-placed loop).

## Open questions

None block M7. What only measurement can settle is marked UNVERIFIED
above (XIP cost per miss, the VM's flash and RAM-loop growth, the board
REPL's evaluation-image retention, the dedup time for large string
tables) and is measured in steps 4, 6 and 9.

## Review

Two critics (Raku semantics against Rakudo; bytecode, VM, GC,
versioning and board memory) reviewed the proposed version on
2026-12-03. Their probes were re-run for this revision
(`cc0/x1`, `z1`, `s1`, `o4`, `o5`, `o6`, `n1`, `q2`, `o1`, `s2`, `y1`,
`w2`, `p1`, `v2`, `p4`, `cc1/p1`, the `cc1/w*` word lists and the host
REPL), and the code claims checked (`value.rs`/`gc::ref_of` aliasing,
`Compiler::evaluate`'s hard error, `FrontEnd.env`, the tether client's
version and CRC checks, `verify.rs`, `max_ram_image`, `load_owned`,
`CONST_COPIES`, the RAM-placed loop size, ADR 0015's format). What
changed:

* **No recomputation (both critics, major):** earlier container
  constants are mirrored into the evaluation image and mapped back by
  the writer; each initialiser runs once, `===` and `=:=` hold, chained
  `rand` tables agree. Open question 6 closed.
* **Mutable constants at compile time (critic 0 m5):** code naming an
  Array/Hash constant runs in place; `BEGIN @a.push` and `constant @b =
  @a` behave as in Rakudo.
* **Run-time constants once per run (critic 0 M2):** once-guarded
  hidden globals inside blocks and routines; "twice" became "once more
  at run time"; the variable-dependent case is recorded.
* **`$` constants on every location (critic 0 M3):** bound without I
  whatever their `Loc`; Range, Array and List-of-objects cases tested.
* **REPL constants (critic 1 M1):** folded constants of a line, scalar
  or container, are globals for later lines (a bug today for scalars,
  now F9).
* **Itemized elements (critic 1 M3):** element words may carry I with
  C; `.flat` keeps 3 for `((1, 2), $(3, 4))`; I only with C, which
  frees I=1,C=0 as a reserved combination (open question 10 closed).
* **Tethered evaluation (critic 1 M4):** evaluation images compiled
  against the prelude and the unit; `EvalError::Unavailable` falls back
  to run time instead of a hard error.
* **Safety net (critic 1 M5):** the false "bounds-checked, never wrong"
  sentence replaced; `heap_ref` debug assert, release asserts in
  infallible writers, errors from fallible writers, no container
  constants in the prelude (segment 0), a stress mode that also makes
  Pairs and Maps, and an exhaustive method-table test. Open question 1
  answered: A, with these.
* **RAM runs (critic 1 M6):** a `max_ram_image` `HELLO` field and a
  run-time fallback instead of refusal; Consequences say "installed
  programs". Open question 7 closed.
* **RAM-placed loop (critic 1 M7):** cold image branches and a ratchet
  on `.data.ram_func.vm_run_slice`.
* **Format (critic 1 m1):** a verifier rule ties the new kinds to minor
  ≥ 3; ADR 0015 stays 1.2, so 1.3 is not shared; the rule's value is
  M10. Open question 8 closed.
* **Semantics fixes (critic 0 m1-m4, m6-m10):** `%` keeps Pairs; Maps
  print `Map.new((...))`; the mutation table uses Rakudo's messages and
  refuses whole-container assignment (silently accepted today); only
  textually earlier subs and constants are visible; pre-pass order
  documented; a used `BEGIN` value is computed on the computer; SEQ at
  any depth; Array holes stored; `state` and `my`-default scope
  recorded.
* **Board and builder (critic 1 m3-m9):** host evaluation skipped on a
  prelude mismatch or a `num32` target; tables follow the host build;
  the byte budget is an upper bound with dedup bookkeeping and
  `CONST_COPIES` is re-derived; evaluation-image retention measured;
  `ConstVal::Word` carries a builder id; Maps keep insertion order with
  a sorted index (open question 4 closed); holes allowed in `ARRAY`
  only.
* **Corrections:** F6 (word lists fail at 253, the `> 200` branch can
  never succeed); the `%PINS` estimate (112 B with the index); the
  opcode-site counts.
* **Answered without change:** the C bit is kept (open question 2);
  unstorable values keep the extra run-time evaluation, recorded, with a
  `--disasm` reason (3); the device refusal applies on host runs too (5;
  no test or example depends on it); Arrays and Hashes copied at
  start-up (9; no observable difference found once compile-time code
  naming them runs in place).

Rejected or changed from the critics' suggestions:

* Critic 0's segment mapping of `out` for M1: replaced by critic 1's
  mirror (no VM segment API, no borrow of a growing buffer); same
  result.
* Critic 0 m6's source-order evaluation with interleaved `BEGIN`s:
  documented and recorded instead (Rejected).
* Critic 0 m10's `our` default: recorded, not changed in M7.
* Critic 1 M4's options: both taken ((b) as the environment, (a) as the
  backstop), not one.
* Critic 1 M6's reply-based retry: the `HELLO` field instead.
* Critic 1 m5's exact dedup accounting: an upper bound (exact would
  allocate in the measure pass).

Still UNVERIFIED: the XIP cost per cache miss on both chips; the VM's
flash growth (+1.5-5 KB) and the RAM-placed loop's (+0.1-0.3 KB); that
no existing caller applies `heap_ref` to a non-heap word; the board's
string-dedup time for large tables; the evaluation-image retention on
the board REPL; the ≈ 82 KB free-heap figure for the Pico 1 (ADR 0014);
`ConstVal`'s 16 B per element; that the F6 fix is only the register
release (code reading, confirmed by arithmetic, not by a fix).

## M7 status notes

**2026-12-03, steps 1 and 2 landed** (branch `m7-constants`):

* **F6 (step 1).** The fix is more than the register release the ADR
  expected (UNVERIFIED above): releasing the registers alone makes a
  long list compile, but as one `__push-slip` method call per element
  (6 words of code and one inline-cache slot each). Lists of more than
  200 elements are built in chunks of 64 instead: one `NEWLIST` per
  chunk, appended as a Slip. Word lists and hash literals (`{...}`,
  `%(...)`) take the same path. The 1,000-element tests are in
  `t/spec/long-literals.raku` and `long-literals-bare.raku`, not
  `constants.raku`: four such lists make a 24 KB image, over the Pico's
  16 KiB `max_ram_image`, and the v6m tether lane runs every spec file
  with `--board`.
* **Run-time constants in blocks (F10, step 2).** The once-guard is a
  hidden flag global (`!const-init:NAME:offset`) next to the value's
  (`!const:...`), set after the initialiser finished: a constant may be
  Nil, so the value global cannot serve as the guard.
* **Mutation messages.** D3's table says `for @W { $_ *= 2 }` and `for
  @W -> $x is rw` keep "what MicroRaku says today"; measured, MicroRaku
  said "Cannot modify an immutable List" for both (the write-back of an
  aliased loop is an element assignment). The aliased loop now checks
  once whether it iterates an Array: over a List the topic's write-back
  dies with "Cannot assign to an immutable value" and an `is rw`
  parameter with Rakudo's writable-container error, before the body.
  `.splice` on a List and `.push`/`.append` on a Map say "Cannot call
  'splice' on an immutable 'List'", where Rakudo 2026.09 reports a failed
  dispatch; recorded with the other constant entries in
  `known-divergences.txt`.
* **REPL constants on the board (D9).** The board's compile environment
  had no `SymInfo`; it now keeps the names of earlier lines' constants
  (`ReplState::constants`, from the new `compiler::compile_with_info`), so
  a `$` constant of an earlier line is not itemized there either. It
  keeps no values: the board reads the global, the host and the tether
  fold scalars. A redeclaration records `SymInfo::Plain`, so a stale
  constant value is never folded.
* **`.cache`** returns a List for an eager Seq; a pending lazy Seq is
  still returned as it is (marked cached), so its class stays Seq.
  (*Changed 2026-12-04*, review fixes below: it is a List from then on.)
* **Costs measured for steps 1-2** (`just budgets`, 2026-12-03): VM
  flash +2,728 B (v6m +3,152), the tether firmware with the compiler
  +7,608 B (v6m +7,728), the Pico 2 firmware +6,136 B, the Pico's
  +6,212 B (tethered +2,944; built, not run on a Pico 1), the prelude
  +768 B; vm-boot +0.70%; the Rust heap at boot +36 B on both lanes
  (`RUST_HEAP_IDLE` 11,913 -> 11,949); GC heap free at boot on the
  Pico's split unchanged (79,264 B). The board REPL's deepest compile
  went down by 160 B and the v6m run path's stack peak by 2.4 KB (the
  formatter's Map arm out of line).

**2026-12-03, step 3 landed** (bytecode 1.3):

* The builder API is `begin_list(n, flags)`, `begin_map(n, flags)`,
  `add_pair(key, value)`, `set_slot(container, i, word)` and
  `copy_from(&other, word)`. `set_slot` refuses a backward or self
  container reference, a hole outside an `ARRAY` list, a key that is not
  a string and I or C on a leaf (`BuildError::BadContainer`), so a writer
  bug fails while compiling rather than at load. A `MAP`'s sorted index
  is built by `finish()`, which refuses duplicate keys
  (`BuildError::DuplicateKey`).
* `copy_from` copies the containers a value reaches **in their offset
  order in the source builder**: since every source reference points
  forward, the copies' references do too, also when a sub-container is
  reached twice (a diamond), which stays one object.
* Every spec, diff, example, `t/hw` and `t/qemu` program and the prelude
  compile to byte-identical images that declare 1.2 (131 images compared
  against main's build). The prelude blob's header (`MRPL`) declares the
  VM's version, now 1.3; its images are unchanged.

**2026-12-03, step 4 landed** (the `vm-core` access layer):

* `kind_of`, `list_len`, `list_get`, `list_items`, `list_cap`,
  `list_flags`, `hash_len`/`hash_used`/`hash_slot`/`hash_get`/
  `hash_exists`, `hash_flags`, the new `pair_key`/`pair_value` and
  `class_of` read image containers through `#[cold] #[inline(never)]`
  functions; `is_array`, `lazy_pending` and `is_lazy_list` test heap
  lists only (an image list is never an Array or lazy). `list_reserve`,
  `list_push`, `list_set_len` and `hash_set` return the immutable errors
  for an image value; `set_field`, `list_set_raw`, `hash_delete`,
  `hash_clear` and `set_map` assert in release builds. `heap_ref`
  `debug_assert!`s `is_heap()`; no existing caller tripped it (unit,
  spec and difftests in debug builds).
* **Deviation, the release assert.** It tests the two tag bits
  (`word & 3 != 0`: an image reference, a small Int or an immediate)
  instead of the full heap predicate: `set_field` is inlined at about two
  hundred sites, and the full test cost +1.4 KB of flash and +216 B of
  the RAM-placed loop on the Pico's build. It catches every image
  reference, which is what it is for; `heap_ref`'s debug assertion keeps
  the full test.
* **`heap_kind`.** Tests against kinds an image value never has
  (`kind_of(v) == kind::RANGE`, `FAILURE`, `SLIP`, instances, ...) use a
  new `heap_kind` without the image branch: −1.6 KB of flash and −224 B
  of the RAM-placed loop against using `kind_of` everywhere.
* **Segment 0.** The VM refuses a 1.3 image (one with containers, by the
  lowest-minor rule) as the first image it loads, whatever compiled it,
  instead of a check in each prelude build.
* **Measured** (the Pico's firmware, `tools/build-rp2 pico`, thumbv6m,
  against step 3): the RAM-placed loop (`.data.ram_func.vm_run_slice`)
  15,160 → 15,560 B (**+400 B**; ESTIMATE was +0.1-0.3 KB), the firmware's
  flash 699,128 → 707,104 B (**+7,976 B**; ESTIMATE +1.5-3 KB for the VM).
  Most of the flash is the image branch of `kind_of`, inlined at every
  call site, and `list_len`, kept `#[inline(always)]` for the `INDEX`
  path (as `#[inline]` it became a flash call from the RAM loop). The
  loop now calls six more flash functions, all cold or a panic
  (`ram-func-allow.txt` on both ports). The formatter's per-level frame
  grew by 8 B on ARMv6-M (64 levels: +504 B of the run path's stack
  peak); moving the Pair arm and the lazy-list reification out of
  `fmt_into` took it back to the step-3 size.

**2026-12-03, step 5 landed** (the safety net):

* **Stress mode** (`CompileOptions::image_lists`, `MICRORAKU_IMAGE_LISTS=1`
  read by `port-host` for programs and their modules; `just image-lists`,
  part of `just test-host`): a List literal whose elements are all
  literals (Int, Num, Str, folded constants, word lists, nested Lists,
  Pairs, `$(...)` of a List as an itemized element), a literal Pair and a
  `.Map` of literal Pairs with distinct Str keys become image `LIST`,
  `PAIR` and `MAP` constants. In the spec suite and the difftests that is
  610 constants in 60 of 95 files. All 64 spec files (1,537 tests) and
  all 31 difftests pass in the mode, also with `MICRORAKU_GC_STRESS=1`;
  no expected divergence needed listing (no test compares two
  evaluations of one literal with `===`).
* **Method-table test** (`crates/port-host/tests/image_methods.rs`): the
  75 natives in the method tables of List, Seq, Map, Hash, Pair and Any
  are read from the VM and bound to globals, then called through one
  generated program compiled twice (heap and image receivers) with five
  argument sets each; 853 calls, the `.raku` or exception message of
  every one agrees. A native is called with the receivers its class
  takes (List and Seq methods a List, Map and Hash methods a Map, Pair
  methods a Pair, Any methods all three): calling a List native with a
  Map panicked a debug build on a *heap* receiver too (`__push-slip`'s
  `list_len` of a Hash), which is no image question. Internal builders
  (`__push-slip`, `__rest-from`, ...) only get a fresh heap list from
  compiled code; on an image List they are called for a clean failure
  and not compared. `WHICH`, `WHERE`, `pick` and `roll` are skipped
  (identity, chance).
* **Sites found:** none beyond those step 4 changed (the pair reads, the
  flag reads, the formatter's Pair arm). The VM-level fuzz test gained
  two container programs (mutated 1.3 images run or are refused without
  a panic).

**2026-12-03, steps 3-5 measured together** (`just budgets` against the
step-2 budgets; the Pico figures from `tools/build-rp2 pico` against
step 3):

* `set_field` is `#[inline(always)]` since step 5: left to the compiler
  it became a flash call from the RAM-placed loop, which cost 0.6-2.5% of
  the `[qemu]` instruction counts (+228 B of the Pico's loop to inline).
* The stress mode's literal writer (`compiler::imagelit`) is behind the
  compiler's `image-lists` cargo feature, which only `port-host` enables:
  in firmware it cost 3,284 B and it can never run there.
* Final: the Pico's RAM-placed loop 15,160 → **15,788 B** (+628;
  ESTIMATE +0.1-0.3 KB), of which `kind_of`'s image branch is 332 B, the
  `set_field` assert 80 B and inlining `set_field` 228 B. Flash: VM
  (`vm_bytes`) **+8,952 B** (v6m +9,796), with the compiler +12,720 B
  (v6m +13,812), the Pico's firmware +13,336 B (tethered +9,568), the
  Pico 2's +12,160 B (ESTIMATE +1.5-3 KB for the VM). Instruction counts
  +0.2% to +1.1% on the M33 (vm-boot +1.02%), +0.1% to +1.4% on the v6m
  lane (vm-boot-v6m +1.41%); the GC-heavy and closure-heavy programs did
  not grow. GC heap free at boot on the Pico split (v6m lane) 79,264 →
  **78,768 B** (−496: the loop's growth in `.data` comes out of the GC
  heap); the run path's stack peak 22,492-22,500 B (unchanged); the Rust
  heap at boot unchanged (11,949 B). The RP2040 silicon figures are
  UNVERIFIED (no Pico 1).

**2026-12-03, step 6 landed** (the writer):

* `Vm::write_const(v, out, mirror, budget)` (`vm-core/src/constw.rs`)
  measures, then writes, as D7 says. A container reached twice in one
  value is written once: the write pass lists the distinct containers
  (sorted value words), orders them parents first (the reverse of a
  depth-first post-order: a heap value's sharing need not follow any
  offset order, so the "begin each child after its parent" walk alone
  could not keep a container reached from two parents), begins them in
  that order and then fills their slots. The bound counts 13 B of
  bookkeeping per container and the map index sort. A cyclic Array is
  "constant nested too deeply", as before.
* **Deviation, itemized values.** A top-level value that is itemized
  (`constant x = $(1, 2, 3)`; Rakudo iterates it once) has no
  constant-table form (I is refused in constant words, D2), so it is
  unstorable and runs once more at run time (recorded with the other
  unstorable values in `known-divergences.txt`).
* `ConstVal::Word { word, mutable, builder }` replaces `List`; the builder
  id is a counter in `bytecode` (a load and a store, not a
  read-modify-write, AGENTS.md; two builders made at the same instant on
  two host threads could share an id, which only weakens the check).
  `const_word` refuses another builder's word ("Internal: a constant
  container of another image"). Importers and later REPL lines record a
  container constant as `SymInfo::Const(Runtime)` and read its global.
* `EvalError::Unavailable` (a load failure in the evaluator) makes the
  constant run at run time; `Died` is the compile error as before.
* `&__const-prep` and `&__const-copy` are Rust natives (builtins
  `constant.rs`), not prelude subs: the copy needs the image flags
  (`ARRAY`, `HASH`), which no Raku-visible method shows, and the prep only
  asks the interpreter to reify (`Vm::need_all`), so it runs no Raku code
  itself. They are registered after every other native (the boot heap's
  earlier layout stays).
* **D5's globals.** A top-level Array or Hash constant gets its own
  global (or a hidden one), set by `LOADK` + `&__const-copy` at the start
  of the unit's main code (the declaration pre-pass emits it); inside a
  block or routine a hidden global behind a once-guard, set the first time
  the declaration runs (no code reads it earlier: the name is not visible
  before its declaration). A `BEGIN` whose value holds an Array or Hash
  gets the same once-guarded global.
* **`CONST_COPIES` re-derived.** Measured on the QEMU board (standalone
  REPL, a fresh session): a 2,000-Int table line (writer's bound 8,021 B)
  peaked 24,641 B of Rust heap above the same line with `my` (3.07 times
  the bound), a 256-Int one (bound 1,045 B) 3,713 B above (3.55): the
  data while the line image grows, `finish`'s copy, the rest. The ADR's
  ESTIMATE ("about three bytes per table byte") holds. Containers are now
  refused unless 5 times their bound fits (`CONST_COPIES = 5`: a fifth of
  the free heap). **Deviation:** a Str value keeps its own factor of 10
  (`STR_COPIES`, the old measured 6.6 copies): a Str still goes through
  `ConstVal::Str`, the compiler's constant maps and the builder's dedup
  copy; with 4 for strings too, tether check 18 reset the QEMU board on
  a 7,000-byte string constant.
* **Exits.** F1 and F2: `constant @x = do { note "init"; (1, 2) }` prints
  `init` once (`t/diff/constants.raku` prints it on stdout, as Rakudo);
  `--disasm` shows `LOADK ... ; List(n)` and no table code. The 256-table
  program (`t/qemu/const-table.raku`) leaves **0 B** of GC heap in use
  above the booted VM on both QEMU lanes (`[qemu] const-table-heap-added`
  = 0, a new kind of key: the suite's `heap` flag; `xtask budgets` takes a
  0 there as a budget); the same program with `my @w` leaves 5,328 B on
  the host. The board REPL accepts a 256-Int table within its budget
  (`t/repl/constants.txt` on the QEMU board's standalone REPL, both
  lanes, tether check 16).
* **Costs** (`just budgets`): VM flash +2,024 B (v6m +2,196: the two
  natives); with the compiler +10,900 B (v6m +11,464; the writer inlined
  into `BoardEval::eval`, 5,320 B on the Pico 2 with the scalar path);
  the Pico's firmware +11,020 B, tethered +2,092 B (no writer); vm-boot
  +0.13%; GC heap free at boot on the Pico split -32 B (78,736: the two
  natives); `.data` +4 B (the builder-id counter); RUST_HEAP_IDLE
  unchanged. The Pico 1 silicon figures are UNVERIFIED.

**2026-12-03, step 7 landed** (dependencies):

* `compiler/src/deps.rs`: the free names of the initialiser (and of the
  subs it calls, transitively) come from the AST walker (`scan.rs`, a new
  `param` event so parameters and placeholders count as the code's own),
  and are looked up in the unit's scopes. The pre-pass of the unit's
  top-level block records its top-level names and subs with their source
  offsets (only with an evaluator), so "declared later" is a reason.
  Scalars and containers are given to the evaluation image as constants
  of its main scope; containers through
  `ImageBuilder::copy_from_mirrored`, which records each copied container
  with its word in `out` (the mirror). Subs are compiled as lexical subs
  inside a `do` block around the code (export traits dropped).
* **Deviation, prelude modules.** Names imported from a module the
  evaluating VM has (`use Board`, `use Test`: `?mod NAME` is one of its
  globals) are visible to compile-time code, with the module's qualified
  names, so `constant C = Board::chip()` runs at compile time as D6's
  target rule needs. A file module's names (linked into the image, not
  loaded at compile time) stay a reason (`uses &f (from a module)`).
* **Reasons** (`microraku --disasm` prints `; constant NAME at run time:
  ...` before the listing, through a new defaulted
  `Evaluator::note`): `uses $v`, `uses &sq (declared later)`, `uses B
  (declared later)`, `uses @a (an Array constant)` / `(a Hash constant)`,
  `uses X (computed at run time)`, `uses &m (a multi sub)`, `uses &f (from
  a module)`, `uses Point` (a unit class), `value is a Range
  (unstorable)` (the part that cannot be stored, through the new
  `ConstError::Unstorable` and `Evaluator::unstorable`), `value is a lazy
  Seq`, `value is an item`, `cannot be compiled alone: ...`, `evaluator
  unavailable: ...`. A CLI test per reason (`crates/port-host/tests/cli.rs`;
  the unavailable one is a compiler unit test, nothing on the host
  produces it).
* **Devices.** `Vm::compile_time`, set by both evaluators: every pin native
  dies with "compile-time code cannot use pins: BEGIN and constant run
  while the program is compiled" (one check in `builtins`'s
  `pin_number`). MMIO stays refused by the HAL. `Board::chip()` answers
  for the target: `--compile --chip rp2040` evaluates with a board
  identity of that chip (no name, no named pins); the host's run and REPL
  keep the simulated board (`sim`, `rp2350`), the board's REPL itself;
  the tethered compile's `HELLO` values are step 8. The CLI test of M6
  that recorded the old answer (`Board::chip()` in a constant was the run
  board's) now expects the target's.
* **Exits.** `cc0/x1`, `v2`, `p4`, `o5` print as Rakudo (added to
  `t/diff/constants.raku`, and the spec in `t/spec/constant-tables.raku`);
  `o6` prints `1` for `g()` (Rakudo 4), `o2` 6 (Rakudo 0 with a warning),
  `o1` 16 and `s2` 3 (Rakudo: compile errors), as recorded in
  `known-divergences.txt` and checked by a CLI test.
* **Costs** (`just budgets`): VM flash +120 B (the pin check); with the
  compiler +10,352 B (v6m +10,776), the Pico 2's firmware +9,424 B, the
  Pico's +9,960 B, tethered +128 B. Together with step 6 the writer and
  the dependency walk cost about 21 KB with the compiler (ADR ESTIMATE
  +3-5 KB): `Compiler::evaluate` with the walk inlined (+4.5 KB), cloning
  the unit's subs into the evaluation unit (AST `Clone` code, ~2 KB),
  `copy_from_mirrored`, the writer (step 6). The board REPL's compile
  count +1.7% (`t/repl/constants.txt`'s constants now walk for their
  names; a line without a `constant` or `BEGIN` collects nothing).
  Stack peaks, the GC heap free at boot and the Rust heap at boot are
  unchanged on both QEMU lanes. The Pico 1 silicon figures are
  UNVERIFIED.

**2026-12-03, step 8 landed** (the tethered evaluator):

* **Where the VM lives (deviation).** The compile-time VM is
  `tether::ceval::CompileVm`, owned by `FrontEnd`, not built in
  `port-host` and passed in: the tethered REPL's transcript test and the
  tether's own tests drive `FrontEnd` directly, without `port-host`.
  `tether` therefore depends on `hal` and `hal-fake` (workspace crates;
  AGENTS.md's table). `port-host`'s `HostEval` and the tethered evaluator
  share `const_of` (moved to `tether::ceval`). The VM is built on the
  first evaluation after `set_board` (this build's builtins, the
  `FrontEnd`'s prelude images, a 1 MiB GC heap, `hal-fake` with MMIO off,
  `Vm::compile_time` while code runs, the board's name and chip from
  `HELLO` and no named pins), reused for the session, and dropped by
  `repl_reset` (`:new`) or after a compiler panic.
* **The interface.** `Evaluator` gains two defaulted methods: `env()`
  (the globals evaluation images are compiled against: the prelude's for
  a tethered compile) and `detached()` (the evaluator's VM is not the one
  that runs the program). With a detached evaluator, a `BEGIN` in
  statement position is compiled in place (`begin_block`'s new `stmt`
  flag; a `BEGIN` in an expression, `my @t = BEGIN ...`, is evaluated),
  and an evaluation image that defines a global other than a hidden `!` or
  metadata `?` one runs in place with the reason `defines $q`. A free name
  that the unit's environment has but the evaluator's does not, or that an
  earlier REPL line defined (`Globals::redefinable`), is the reason `uses
  &sq (from an earlier line)`, so the tethered REPL's line 2 `constant Q =
  sq(4)` runs on the board and prints 16 (in `t/repl/constants.txt`). A
  load, link or start failure in the VM is `Unavailable`; an exception the
  code throws stays a compile error, as on the host and the board.
* **Opt-outs.** `set_board` compares `HELLO`'s prelude CRC with the
  host's; on a mismatch every evaluation is `Unavailable` ("the board's
  prelude is not this host's", in `--disasm`). The `num32` opt-out is a
  field of the evaluator's target, set from nothing in M7: no firmware is
  f32 (ADR 0014 D4) and `HELLO` has no field for it, so it is
  unit-tested only (`tether::ceval`'s tests).
* **`HELLO` `max_ram_image`** (u32, appended under protocol 1, 0 when
  absent; `proto` tests cover M5, M6 and M7 replies). The runtime keeps
  its encoded `HELLO`, so the Rust heap at boot grew by **4 B** on both
  QEMU lanes (`RUST_HEAP_IDLE` 11,949 → 11,953, `rust-heap-idle-v6m`).
* **RAM fallback (deviation in scope).** A RAM image (`--board FILE` and,
  not only programs, every tethered REPL line) larger than `max_ram_image`
  that holds containers (format 1.3, the lowest-minor rule) is compiled
  again **without the evaluator**, the M6 behaviour, with a warning:
  `microraku: warning: table.raku with its constant tables is a
  16756-byte image, more than the 16384 bytes the board runs from RAM:
  its constants are computed on the board instead (`--install` keeps them
  in flash)`. Leaving only the containers to run time would run their
  initialisers twice (here and on the board); without the evaluator every
  constant runs once, on the board, and what the dropped compile printed
  is not shown. An image over the limit without tables is not recompiled
  (the board refuses it as before).
* **Compile-time output** is collected by the VM and printed before the
  program runs (`FrontEnd::take_printed`): on the terminal for `--board`
  and `--install`, in the REPL's output stream for the tethered REPL.
  `tether::session` compiles twice as before (a check before the
  handshake, then for the board); only the second evaluates.
* **`--disasm` with `--board`** (runs and installs) prints the `--disasm`
  notes and the listing of the image sent, on standard error: what the
  QEMU exit check reads.
* **Exits** (`tools/test-qemu-tether` check 14, both lanes): `--install
  --disasm` of the 4096 table shows `LOADK ... ; List(4096)` and no `map`;
  the RAM run prints `4096 8190 16773120`, without a warning on the M33
  lane (32 KiB images) and with the fallback warning on the v6m lane (the
  Pico's 16 KiB). Check 4 drops that one warning line before comparing
  stderr with the host's: on the v6m lane `t/spec/constant-tables.raku`
  (27,184 B with its tables) falls back. `t/repl/constants.txt` (now with
  the `sub sq` lines, a `note` in an initialiser that must print once, and
  a used `BEGIN` value) passes on the host, standalone (both splits) and
  tethered REPLs; `crates/tether/tests/consteval.rs` covers the table as
  data, the fallback, `BEGIN` and globals in place, the target's
  `Board::chip()`/`name()`, the device refusal, the prelude opt-out and
  the REPL's earlier lines.
* **Costs** (`just budgets`, 2026-12-03): the VM unchanged; with the
  compiler +560 B (v6m +652: the vtable calls of `env`/`detached`, the
  in-place and defined-global checks, the earlier-line check, all linked
  into board compilers that never use them), the Pico 2's firmware +464 B,
  the Pico's +684 B, tethered +104 B (the `HELLO` field only); the Rust
  heap at boot +4 B on both lanes. The board REPL's compile count +3.6%
  (v6m +4.1%) is `t/repl/constants.txt`'s five new lines: the step-7
  transcript measures 24,308,250 with this compiler (24,307,350 before).
  Stack peaks, the GC heap free at boot and the `const-table` counts are
  unchanged. Pico columns, measured on the v6m QEMU lane (the Pico's
  split): GC heap free at boot 78,736 B, run-path stack peak 22,500 B, REPL
  stack peak 27,736 B, Rust heap at boot 11,953 B; the RP2040 silicon
  figures are UNVERIFIED (no Pico 1). Step 9 (the `[hw]` keys on boards)
  is not done.
* **Docs** for the constants half: PROFILE.md's `BEGIN, constant` row,
  design.md ("Compile-time evaluation"; "Value representation" since
  step 4), ADR 0002 and ADR 0007 (step 3), ADR 0014 D7 (the appended
  field), `docs/board.md` ("Constant tables: computed here, stored on the
  board"), `docs/testing.md`, AGENTS.md (`tether`'s dependencies) and
  `known-divergences.txt` (D8: subnormal Nums on the RP2040, the tethered
  REPL's earlier lines, `BEGIN` in statement position, the RAM fallback).

**2026-12-04, merged with ADR 0015's GC track; step 9 landed** (budgets
and hardware, D10; on main):

* **The merge.** The constants track (steps 1-8) and the GC track (ADR
  0015 steps 1-4) were merged on main. The write paths keep both checks:
  `Vm::set_field` asserts in release builds that its target is a heap
  reference (D3) and stores through `Heap::set_word`, whose store check
  (ADR 0015 D7) tests the stored word with the heap-reference predicate,
  which an image reference never meets (its tag is `.010`): an image
  constant stored into a sealed boot object makes nothing dirty, and
  needs nothing, since the collector never traces image words. The heap
  copies of Array and Hash constants (D5, `&__const-copy`) are made when
  the program starts, after the seal, so they are young objects; stored
  into a sealed object they make it dirty like any other.
  `t/spec/constant-gc.raku` stores image constants, the heap copies and
  fresh copies of them into the Test module's sealed variables (`todo`'s
  reason box, `subtest`'s saved-state Array), grows the copies and
  collects; `crates/port-host/tests/cli.rs` checks its output (the TODO
  lines print what the sealed box holds) as it runs, under GC stress,
  in the image-object stress mode and under both. With the store check
  disabled (a probe build) the GC-stress run fails with `DanglingRef` and
  the plain run loses `subtest`'s saved state. The whole spec suite passes
  under `MICRORAKU_GC_STRESS=1 MICRORAKU_IMAGE_LISTS=1` (67 files) and so
  do the difftests. The prelude's no-container rule and the seal do not
  meet: segment 0 still refuses a 1.3 image, the seal marks heap objects
  only, and no prelude image declares a container constant.
* **The Pico's standalone REPL** holds about 1 KB less per session after
  the merge (`RUST_HEAP_IDLE` 12,973 B: the GC track's seal bitmaps +952,
  this track's +40), and `t/repl/constants.txt` no longer fit one session
  on the v6m lane's Pico split ("this REPL session has filled the board's
  RAM", 24,714 of the 24,576 B a session may use). It is split in two
  (`constants-eval.txt` holds the compile-time lines).
* **Found, host only (not fixed):** `microraku FILE` evaluates constants
  in the VM that then runs the program, and `Vm::last_result` (a root)
  keeps the last evaluation's value until the program's main returns: a
  4096-entry table keeps 16.5 KB of the host's GC heap live while the
  program runs. Images (`--compile`, every board path) are not affected.
* **`[qemu]` benchmark (D10).** `t/qemu/const-table.raku` now reads its
  256-entry image table 10,000 times at scattered indices and
  `const-table-heap.raku` a heap copy of it the same way. A read cost 438
  instructions on the M33 lane against 196 for a heap read (ARMv6-M 570
  against 254; ESTIMATE was ~10-15 more): `INDEX` took the image path
  through three cold calls (`kind_of`, `list_len`, `list_get`), each
  resolving the image again. **Changed:** `INDEX` on an image container
  now makes one cold call (`Vm::image_index`: one lookup, `None` sends the
  rare cases to `index_value`), and its heap path tests `heap_kind`
  instead of `kind_of`: 269 against 187 instructions on the M33 (v6m 365
  against 249). The RAM-placed loop (`ram-code-bytes`, tier 1) is 8 B
  larger on the M33 lane (14,304) and 84 B smaller as ARMv6-M (16,024);
  `image_index` joins both ports' `ram-func-allow.txt`.
  `const-table-heap-added` stays 0 on both lanes; the heap copy's is
  2,112 B.
* **RAM-placed loop ratchet (D10):** `[ram] <board>_ram_code_bytes`
  (`xtask budgets` from the ELFs, tools/run-hw test 2 on a board): the
  Pico 2's 14,002 B (v8m), the Pico's 15,996 B in both size profiles
  (v6m; ADR 0016 step 5 measured 15,788 before the GC track's store
  check).
* **`[hw]` on the Pico 2** (four `just test-hw` runs; tools/run-hw's new
  test "constant tables installed", `t/hw/install/const-table.raku`):
  * the 4096-entry table installed: image data, the program's GC heap at
    its start the same as with a 2-entry table (**0 B** apart; target
    within 16 B);
  * 10,000 random reads, microseconds per loop iteration: **flash 11.62-
    11.63, the same image in RAM 11.64-11.65, a heap copy 10.31-10.32**.
    The measured **XIP cost is nil** for this table: 16 KB fill the
    RP2350's 16 KiB XIP cache, and the interpreter loop runs from SRAM. A
    larger table, or code running from flash meanwhile, would miss
    (UNVERIFIED). The image path's own cost is ~1.3 us a read over a heap
    read, more than tier 1's 82 instructions (0.55 us at 150 MHz) suggest:
    `image_index` is a flash function called from the RAM-placed loop;
  * time to its first line: **577-597 us** for both table sizes (`:run`;
    at the reset 2.6 ms with a 2-entry table and 8.9 ms with the 4096
    one, while USB enumerates); built at run time, the same table takes
    **343.7-343.9 ms**;
  * evaluation-image retention: ten REPL lines each declaring a 256-entry
    table keep **18,667 B** of Rust heap (1,867 B a line: the line's image
    with its 1,032-byte table, its evaluation image, the REPL's records).
    On the Pico's split (the v6m QEMU board) a line keeps 1,825 B, and a
    session holds seven such lines: the eighth is refused as the session
    being full. A line `my @M = (^256).map(...)` keeps 362 B, a scalar
    constant line computed at compile time 560 B. Freeing evaluation
    images stays Later work.
  * The board's REPL compile maximum is now t/repl/constants.txt's
    `constant @W = (^256).map(* * 2)`: 40.8-40.9 ms (computed on the board
    while it compiles the line).
  * **Event latency:** every `.edges` figure is 10-20% slower than the GC
    track's alone (idle median 1,085 -> 1,205 us, under GC 1,127 ->
    1,350, `.edges` under GC max with 40 KB live 4.6 -> 6.9 ms) while the
    GC pauses did not move (2,694 against 2,698 us). An A/B with this
    track's firmware before the merge (M6's collector) reads the idle
    median 1,683 against M6's 1,566-1,575 (+7%): the cost comes with this
    ADR's image branches inlined at every `kind_of`/`list_len`/`set_field`
    site (flash +9-14 KB, tier 1 +0.85% for react-idle), where code lands
    in XIP flash; not fixed. ADR 0015's D10 bound (`.edges` under GC max
    <= 10 ms) still holds.
* **Pico column** (the v6m QEMU lane, the Pico's split; the RP2040
  silicon values are UNVERIFIED): GC heap free at boot 77,440 B with the
  4096 table installed or nothing installed; the program's GC heap at its
  start 0 B apart from the 2-entry table's; a RAM run of it (an 18,736-byte
  image) falls back to run-time tables with the warning, and then runs
  out of GC heap building its second run-time copy (expected: the program
  is meant to be installed); run-path stack peak 22,308 B, REPL stack peak
  27,536 B, Rust heap at boot 12,973 B; a read of an image table 365
  instructions, of a heap copy 249.
* **Costs at the merge** (`just budgets`, the sum of both tracks' changes
  since their common base against the merged tree): flash within -2.0 ..
  +0.3 KB of the sum (the VM 369,788 B, with the compiler 695,648, the
  Pico 2's firmware 727,064, the Pico's 758,696 in its 786,432-byte slot,
  tethered 464,032); the tier-1 counts -0.4% .. +1.4% of the sum
  (collections +1.1%, test-module +1.4%, gc-churn +1.2%; this track had
  left its own improvements untightened, so the sum overstates its side);
  vm-boot +0.5%. The flash ESTIMATE of step 9 (+3-5 KB with the compiler,
  +1.5-3 KB tethered-only) was exceeded at steps 4-8, as their notes say.

**2026-12-04, the M7 review's fixes** (on main, after the merge):

* **Writing order reversed (D2, D7; a decision changed).** Parent first
  contradicted D6's mirror: a mirrored earlier constant's word is always
  earlier in `out` than the container being written, so `constant @C =
  (@A, 3)`, `(a => @A)` or `(@A, @A)` failed to compile ("malformed
  constant table") on every path, a regression from M6. Containers are
  now written **children first** and every container reference points to
  a **lower** offset (`ImageBuilder::set_slot`, the verifier and the
  fuzzer's oracle); acyclicity holds the same way, the writer's begin
  order is its post-order, and the parent patching remains only as the
  slot filling after every container is begun. Format 1.3 was not
  released, so the number stays. `(@A, 3)` keeps `@C[0] === @A` as in
  Rakudo.
* **Shared containers visited once (D7).** The measure pass now keeps a
  sorted set of visited containers (Rust heap, fallible, 16 B a container
  in the budget) and records the write order itself; a container reached
  again is not walked again, and the depth rule holds through it (each
  container's height is kept: a shared 15-deep list under two levels is
  "nested too deeply"). A 13-list value with 4^12 paths was refused as
  "constant too large (67108880 bytes)"; it is now 13 objects.
* **`&__const-copy` copies a shared container once (D5).** It memoizes
  per image container (whether it is mutable, and its copy, which a heap
  list keeps alive): `(@a, @a)` keeps `@c[0] === @c[1]` and one Array
  as before M7, and a binary DAG of 13 levels no longer runs out of
  memory at start-up.
* **A non-`.is-lazy` infinite generator (D1, D6).** `&__const-prep`
  reifies a pending list to at most 65,536 elements (or a sixteenth of
  the free GC heap at 4 B each); one with more stays pending, so the
  value is unstorable and runs at run time, as before M7, instead of
  "Out of memory" at compile time. The generator ran that far at compile
  time (known-divergences.txt).
* **`@` and a gather Seq (D4).** `.cache` of a pending lazy Seq now marks
  the object a List (`constant @C = gen()`, `(1..Inf).map(...)`: `(List)`
  as in Rakudo); the Seq that was `.cache`d answers `(List)` too
  (known-divergences.txt).
* **RAM fallback (D8).** Any RAM image the evaluator made larger than
  `max_ram_image` falls back, whatever its version (`constant S = "x" x
  20000` made a 1.2 image of 20 KB that the board refused); the image
  compiled without the evaluator is used when it is smaller. The warning
  now says "with its constants evaluated".
* **`Pin.new('LED')` at compile time** says "compile-time code cannot use
  pins" on the tether too (`&__board-pin` checks first; the compile VM
  has no pin names).
* **Nits.** The tethered compile VM owns its evaluation images and frees
  them with the VM (a new REPL session); the host's evaluation images
  stay leaked, as they are loaded into the program's own VM for its life.
  The method-table test also covers a `SEQ` list, an itemized element and
  empty containers (the stress mode learned `(...).Seq`). Builder ids
  are still a load-then-store counter (no atomic read-modify-write on
  thumbv6m without a new dependency in `bytecode`): two host threads can
  share an id, which only weakens a debug check across threads.
* **Tier-2 figures.** The GC heap delta of the installed table is read as
  the least of five collections (one merge run read 48 B with a single
  reading, where the 2-entry control itself varied by 48 B; the "0 B in
  every run" above was not true of hw2). Six runs of the fixed firmware:
  0 B (208 B for both tables). The board REPL's compile
  maximum is split: `repl-const-compile-us-max` (lines that ran
  compile-time code, 41.3-41.6 ms for t/repl/constants.txt's table line)
  and `repl-compile-us-max` (the others, 15.1-15.2 ms). Reads 11.63-11.64
  us from flash and RAM, 10.31 from a heap copy; first line 596-604 us.
* **Attribution correction.** The `.edges` figures' rise at the merge is
  put down to this ADR's image branches above; the register-write lag
  (`edge_mmio_lag_median_us`, M6 223-225 -> 288-293) rose with the GC
  track alone (its own firmware 282, this track's 222). Its cause is not
  known (UNVERIFIED); found, not fixed.
* **Costs** (`just budgets`): the VM's flash +1,264 B (v6m +1,260), with
  the compiler +648 (v6m +756), the Pico 2's firmware +580, the Pico's
  +336 (tethered +1,108); the tier-1 suite +5,072 B (the new t/qemu
  program and spec cases); tier 1's counts -0.4% .. +0.19%. On the Pico
  2 the Num benchmarks and the `sleep` overshoot moved with the code
  layout (num_add 13.7 -> 28.4 us, num_to_str +44%, the overshoot median
  439-448 -> 500-507 us), as did two single-event maxima (the register-
  write lag max 363-437 us, PWM `.rising` under GC max up to 6.7 ms),
  with no change to that code and tier 1's counts unchanged: raised with
  the reason in budgets.toml (the XIP cache, UNVERIFIED).
