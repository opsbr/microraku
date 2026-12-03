# ADR 0011: 64-bit Int, native integer types and `repr('MMIO')`

Status: accepted (2026-12-03), implemented (2026-12-03: sections 1–4 and
the tier-0/tier-1 tests of section 6; the board measurements of section 7
are M3's board work). Amends ADR 0002 (the Int range: small Ints stay as
they are, larger values are boxed), ADR 0005 (MMIO stays 32-bit; narrower
`repr('MMIO')` fields are compile errors), ADR 0007 (bytecode format 1.2:
an Int data object and three opcodes) and `PROFILE.md` (the Int,
native-type and MMIO rows). Two reviews changed the design before and
during the implementation: see "Review and implementation changes" at the
end, which takes precedence where the sections below were not rewritten.

## Context

M3 ("Interrupts and MMIO", `docs/milestones.md`) asks for `repr('MMIO')`
classes that describe peripheral register maps (`docs/design.md`, "HAL and
MMIO"), and for GPIO-edge and timer `whenever`s with a GC pause budget on
the board. The showcase in the design doc does not run today:

```raku
class SIO is repr('MMIO') is address(0xD000_0000) {
    has uint32 $.cpuid;
    has uint32 $.gpio-in;
}
```

Measured on 2026-12-03 (commands under "Measurements"; Rakudo v2026.09
is the oracle):

1. **Int is a 31-bit small Int (−2^30 … 2^30−1) and nothing else.** Larger
   literals fail to compile with `Integer literal out of range (31-bit Int;
   this build has no bignum support)`. Larger results throw
   `X::Numeric::Overflow`. The `bignum` Cargo feature of `vm-core` exists
   but does nothing. So the SIO base `0xD000_0000`, any 32-bit register
   value with bit 30 or 31 set, `1 +< 31`, `2**31` and `10**10` cannot be
   written or computed. The overflow message is also wrong: for `2**70` it
   reports `1073741824 does not fit in a 31-bit Int`.
2. **Native types parse but do nothing.** The compiler maps
   `int8`…`uint64` to `Int` and `num32`/`num64` to `Num`, so nothing wraps:

   | Program | Rakudo | MicroRaku now |
   | --- | --- | --- |
   | `my uint8 $b = 255; $b++` | 0 | 256 |
   | `my int8 $c = 127; $c = $c + 1` | -128 | 128 |
   | `my uint8 $e = 0; $e -= 1` | 255 | -1 |
   | `my uint16 $f = 70000` | 4464 | 70000 |
   | `my int16 $i = 1; $i +<= 15` | -32768 | 32768 |
   | `sub f(uint8 $x) { $x }; f(300)` | 44 | 300 |
   | `class A { has uint16 $.v is rw }; A.new(v => 70000).v` | 4464 | 70000 |
   | `class B { has uint8 $.v; method bump { $!v++ } }` from 255 | 0 | 256 |
   | `my uint8 $n; say $n` | 0 | (Int) |
   | `my uint8 $a = 5; $a = Nil` | dies: `Cannot unbox a type object (Nil) to an unsigned int.` | (Int) |
   | `my num32 $g = 16777217e0` | 16777216 | 16777217 |
   | `my num32 $f = 1e40` | Inf | 1e+40 |

3. **The HAL side exists but nothing reaches it from Raku.** `hal::Mmio` has
   `mmio_read32`/`mmio_write32`, with errors `BadAddress`, `Misaligned`,
   `AccessDenied` and `Unsupported`. `hal-fake` simulates the RP2350 SIO
   block (`CPUID`, `GPIO_IN`, `GPIO_HI_IN`, `GPIO_OUT` and its
   SET/CLR/XOR aliases) wired to its simulated pins. The Pico 2 port checks
   every access against `rp2350_logic::mmio` (SIO GPIO registers, IO_BANK0
   and PADS_BANK0 for GPIO 0–29, TIMER0's raw count). The QEMU HALs (suite
   and tether board) do not implement `Mmio`. No native or opcode calls it.

Rakudo's behaviour at the edges, which the decisions below follow or
diverge from on purpose:

| Program | Rakudo |
| --- | --- |
| `my int32 $h = 2147483647; say $h + 1` | 2147483648 (arithmetic is not native-width) |
| `my int32 $g = $h + 1` | -2147483648 (the store wraps) |
| `sub h(--> uint8) { 300 }; h()` | 300 (return types do not wrap) |
| `my uint8 $c = 250; my &f = { $c += 10 }; f()` | 4 |
| `my int8 $y = Less` / `my uint8 $x = True` | -1 / 1 |
| `my uint32 $x = 2**32 + 5` / `my int8 $x = 2**40 + 1` | 5 / 1 |
| `my uint8 $x = -300` | 212 |
| `my uint32 $x = -2147483648` (or any value below −2^31) | dies: `Cannot unbox negative bigint into native unsigned integer` |
| `my uint8 $x = 2**70` | dies: `Cannot unbox 71 bit wide bigint into native integer` |
| `my int $a = 2**62; say $a * 4` | 0 (native `int` arithmetic wraps at 64 bits) |
| `my $s = "12"; my uint8 $k = $s` | dies: `This type cannot unbox to a native unsigned integer: P6opaque, Str` |
| `my $n = 3.7e0; my int8 $k = $n` | dies (cannot unbox a Num) |
| `my $i = 1; my num32 $f = $i` | dies (cannot unbox an Int to a native number) |
| `my uint8 $k = 3.7e0` (a literal) | compile error: `Cannot assign a literal of type Num (3.7e0) to a native variable ($k) of type int` |
| `my num $n; say $n` / `my num32 $m; say $m.raku` / `my str $s; say $s.raku` | 0 / 0e0 / "" |
| `my uint8 @a; @a.push(300)` | [44] |
| `say 0xD000_0000.WHICH` | `Int\|3489660928` |
| `class SIO is repr('MMIO') { ... }` | `Lookup by name of unknown REPR: MMIO` |

The "negative bigint" error depends on MoarVM's storage: values that fit
in 32 bits are stored inline and wrap, larger ones are `mp_int`s and are
refused. It is an implementation artifact, not language semantics.

## Decision

### 1. Int: small Ints plus a boxed 64-bit Int, always on

**Representation (amends ADR 0002).** The value word does not change:
`...1` is still the small Int. An Int outside the small range is a
reference to a 64-bit two's-complement integer, in one of two places:

* **Heap `INT` object** (`vm-core` kind 25): payload `[lo, hi]`, `scan`
  0, flags 0. With the header it is 12 bytes, so it takes one 16-byte block,
  the same as a boxed Num.
* **Image `INT` data object** (bytecode data kind 4): `[hdr, lo, hi]`.
  Literals and folded constants live here, in place in flash, and need no
  heap. Num literals already work this way.

**Canonical form.** An `INT` object (heap or image) never holds a value in
the small range. `Vm::int_result(i64)` is the only constructor. It returns
a small Int when the value fits and allocates an `INT` object otherwise.
The verifier rejects an image `INT` whose value fits a small Int. So
"Int" means small Int, heap `INT` or image `INT`, each value has exactly
one form, and:

* `===` on Ints compares words for small Ints and `i64` payloads for two
  boxed Ints. A small Int and a boxed Int are never identical, which is
  correct because their values differ. `eqv` and `cmp` follow.
* Truthiness needs no change: a boxed Int is never 0.

**Range and overflow.** Arithmetic is done in `i64` with checked
operations (`checked_add/sub/mul/div/rem/neg/abs`, `i64::MIN div -1`
overflows, `i64::MIN % -1` is 0; before this ADR the operations were
plain and only safe because both inputs were 31-bit). A result outside
`i64` throws
`X::Numeric::Overflow`. The message names the operation and says what
limits it, instead of the made-up number it prints today: `Integer
overflow: 2 ** 70 does not fit in a 64-bit Int (this build has no bignum
support)`. Literals outside `i64` are compile errors (`Integer literal out
of range (64-bit Int; ...)`). One exception: `-9223372036854775808` folds
to `i64::MIN`, because the parser reads it as negation of a literal that
does not fit. `bignum` remains a possible build option. It would extend
`INT` with a limb count, keeping the 1-block form for values that fit
`i64`. The unimplemented `bignum` Cargo feature is deleted (a feature
that cannot be enabled breaks `--all-features` builds). This answers the
design doc's open question: bignum is not on by default.

**What must agree** (each is an implementation-plan item with tests):

* literals, constant folding, the `Evaluator`;
* `Str.Int`, `+"0xD0000000"`, `parse-base`, `Int.new`, `Num.Int`
  (finite values up to ±2^63);
* printing: `Str`, `gist`, `raku`, interpolation, `.base` (also for
  negative values), `.fmt` and `sprintf` with `%d %u %x %X %o %b`, width
  and zero padding;
* `.WHICH` is `Int|<value>` (today a heap value's `WHICH` is its heap
  offset, which is wrong for boxed value types; Num has the same bug and
  gets the same fix);
* hash keys are strings, so they need nothing beyond printing;
* `===`, `eqv`, `cmp`, `<=>`, `==`, smartmatch against `Int`, `.WHAT`,
  `TYPECHECK`/`TYPEASSIGN` (by `class_of`);
* bit operators on `i64`: `+&`, `+|`, `+^` (infix XOR and prefix NOT),
  `+<` (overflow past `i64` throws), `+>` (arithmetic shift); `.msb`,
  `.lsb`;
* `div`, `mod`, `%`, `%%`, `gcd`, `lcm`, `**`, `expmod`, `abs`, `sqrt`,
  `polymod`, `succ`/`pred`, `++`/`--`;
* Ranges and sequences with boxed endpoints
  (`0xD000_0000..0xD000_0003`, `0xD000_0000, 0xD000_0004 ... *`). The
  `INT_RANGE` iterator keeps small bounds. Bounds that do not fit use a new
  `INT64_RANGE` mode that steps with `int_result`.

**The fast path stays the same.** Every operator still tests
`Value::is_small_int()` first. Boxed values take the slow path through
`to_numeric`, which returns `Numeric::I(i64)` for them; `Vm::arith` sends
two Ints to `arith_int` before the Instant checks. Most natives
(`int_arg`, `Numeric::I` matches) already compute in `i64`. To make each
user-value site get looked at, `Value::is_int`/`to_int` are renamed to
`is_small_int`/`to_small_int`, and `INT_MIN`/`INT_MAX` to
`SMALL_INT_MIN`/`SMALL_INT_MAX`. `as_int` stays, for internal small-Int
fields, and debug builds (and so `test-fast`, which runs every spec)
assert that its argument is small and that `Value::int`'s fits.
`Vm::int_of` reads any Int. Counts and indices from `i64` saturate to
`0..=i32::MAX` through `ops::clamp_count` on every target, so `@a[2**32]`
cannot wrap to index 0 on the 32-bit board while the host sees 2^32.

**New GC hazard.** Up to now `int_result` never allocated. Now it can,
and so can every operator that produces an Int. Rust code that holds an
unrooted heap value across `int_result`, `numeric_value`, `f64_to_int`
or any arithmetic helper must root it (ADR 0003). Each of the 33 call
sites, and every native that builds results in a loop (`polymod`, ranges,
`sum`), is audited. The new spec tests also run under `just spec-stress`.

### 2. Native types: wrap on store

**Which types.** `int8`, `int16`, `int32`, `int64` (= `int`), `uint8`
(= `byte`), `uint16`, `uint32`, `num32`, `num64` (= `num`). `str` keeps
mapping to `Str`, with Rakudo's default `""`. **Out of the profile** and
compile errors with a message that names an alternative: `uint64`/`uint`
(their values exceed the 64-bit Int), `atomicint`, native arrays and
hashes (`my uint8 @a`, `has uint8 @.buf`; use an Int Array, or Buf once it
exists), and `is rw` native parameters bound to native variables of a
different width. Native arrays matter for buffers but need a packed heap
kind, so they wait for Buf.

**Where wrapping happens: only on a store into a native container.**
"Native container" means a variable, attribute or parameter declared with
a native integer type. The compiler knows which they are. The value in
the register is still an ordinary canonical Int (small, or boxed for
`int32`/`uint32`/`int64` values outside ±2^30). Reading a native gives an
Int (`.WHAT` is `(Int)`, as in Rakudo), and arithmetic is ordinary Int
arithmetic. Stores are coerced at these points:

| Store | Coerced | Rakudo agrees |
| --- | --- | --- |
| `my int8 $x = e`, `$x = e`, `$x op= e`, `++`/`--` (pre and post) | yes | yes |
| list assignment `($a, $b) = ...` and `my (int8 $a, $b) = ...` into native targets | yes | yes |
| natives captured by closures (`SETBOX`/`SETUPBOX` stores) | yes | yes (`$c += 10` → 4) |
| parameters `sub f(uint8 $x)` and `is copy` (at binding, after the Int check) | yes | yes (`f(300)` → 44) |
| `$!v = e`, `$!v++` in methods and role bodies | yes | yes |
| `.new(v => e)` / `bless`, attribute defaults | yes | yes (4464) |
| public `is rw` setter (`$o.v = e`, `$o.v++`) | yes | yes |
| `--> uint8` return types | **no**: Int type check only | yes (300) |
| `is rw` write-back (`sub f($a is rw) { $a = 300 }` on an `int8`) | yes, by the caller's variable | yes (44; `int8 $x is rw` on an `int16` gives 300) |
| `.=`, `max=`, `||=`, `&&=`, `//=` | yes | yes |
| native type names as values (`~~ uint8`, `say uint8`, `of`, `where`, multi candidates) | compile error suggesting `Int` or `Int where 0..255` | Rakudo has native type objects |

**Coercion `native_store(code, value, name)`**, the single place, used
by the opcode below, by `bless` and by MMIO writes:

* **Integer natives** take an Int (small or boxed), `Bool` (0/1) or an
  Int-valued enum (`Less` → −1). They wrap two's complement to the width:
  `u = (v as u64) & mask`; for signed types, values with the sign bit set
  become `u − 2^bits`. `int64` is the identity.
* **`num32`** takes a Num and rounds it through `f32` (`1e40` → `Inf`,
  `0.1e0` → `0.10000000149011612`). **`num64`** takes a Num unchanged. In
  the `num32` build Num is already `f32`, and both are the identity.
* **Anything else throws `X::TypeCheck::Assignment`.** That covers a Num
  or Str into an integer native, an Int into a num native (as Rakudo
  does), and Nil or a type object. The messages: Rakudo's for Nil and
  type objects (`Cannot unbox a type object (Nil) to an unsigned int.`),
  and `Type check failed in assignment to $k; expected uint8 but got Str
  ("12")` for other values. A Failure rethrows its exception. Literals the
  compiler can see are rejected at compile time with Rakudo's message
  (`Cannot assign a literal of type Num (3.7e0) to a native variable ($k)
  of type int`).
* **Defaults** without an initialiser: 0 for integer natives, `0e0` for
  num natives, also for attributes (`P.new.raku` → `P.new(a => 0, b => 0)`).

**Intended divergences** (go in `known-divergences.txt`):

* `int`/`int64` arithmetic that leaves `i64` throws `X::Numeric::Overflow`.
  Rakudo wraps native-int arithmetic at 64 bits. Stores into `int64`
  cannot see out-of-range values without bignum.
* Every Int wraps into unsigned natives. Rakudo refuses negative values
  below −2^31 ("negative bigint"), its storage artifact. Wrapping matters
  for MMIO masks: with `$m` a `uint32` above 2^31, `$reg = +^$m` stores the
  intended bits here and dies in Rakudo.
* Error texts for non-Int values (Rakudo: `This type cannot unbox ...:
  P6opaque, Str`, an `X::AdHoc`; ours: `X::TypeCheck::Assignment`).

**Encoding.** A new opcode `NCOERCE A B +ext` (format 1.2, new format
`RIName`) coerces `R[A]` in place to native type `B` (1 `int8`, 2 `int16`,
3 `int32`, 4 `int64`, 5 `uint8`, 6 `uint16`, 7 `uint32`, 8 `num32`, 9
`num64`; `bytecode::op::native`). `Kx` names the container for messages.
`R[A]` is always a temporary the compiler allocated for the stored value,
never a variable's register (a parameter prologue coerces the parameter's
own register, which is the container). The interpreter inlines the small-Int
case (wrap, result still small) and calls `Vm::native_store` otherwise.
Every store into a variable or `$!x` goes through one compiler helper,
`check_store`: `NCOERCE` for natives, `TYPEASSIGN` for other declared
types, at declarations, `=`, `op=` (including the short-circuit forms),
`++`/`--`, `.=`, list assignment and `my (int8 $a, $b)`, the `is rw`
write-back after a call, and stores into `is copy` parameters. Native
parameters are coerced in the prologue. Attribute descriptors get the
native code as a sixth argument of `&__class-attr`, so `bless` and
attribute defaults coerce, and synthesized setters and `$!attr` stores
emit `NCOERCE` before `SETATTR`. Declaration rules follow Rakudo: binding
(`:=`), `is default`, `our` and `@`/`%` natives are compile errors, and so
is a Num literal into an integer native or an Int literal into a num one.
Verifier: `B` in 1..=9, `Kx` a string constant, `Cx` 0.

### 3. `repr('MMIO')`

`repr('MMIO')` is a MicroRaku extension (Rakudo rejects the REPR), so
MMIO programs have no difftests. Their semantics are tested on all three
tiers instead (section 6).

```raku
class SIO is repr('MMIO') is address(0xD000_0000) {
    has uint32 $.cpuid;                                  # 0x000
    has uint32 $.gpio-in;                                # 0x004
    has uint32 $.gpio-hi-in;                             # 0x008
    has uint32 $.gpio-out     is rw is offset(0x010);    # gap at 0x00C
    has uint32 $.gpio-hi-out  is rw;                     # 0x014
    has uint32 $.gpio-out-set is rw;                     # 0x018
    has uint32 $.gpio-hi-out-set is rw;                  # 0x01C
    has uint32 $.gpio-out-clr is rw;                     # 0x020
    has uint32 $.gpio-hi-out-clr is rw;                  # 0x024
    has uint32 $.gpio-out-xor is rw;                     # 0x028
    method toggle(Int $pin) { self.gpio-out-xor = 1 +< $pin }
}
SIO.toggle(25);                       # one 32-bit write to 0xD000_0028
say SIO.cpuid;                        # one 32-bit read of 0xD000_0000

class Uart is repr('MMIO') {          # no address: one instance per UART
    has uint32 $.dr is rw;            # 0x000
    has uint32 $.fr is offset(0x018); # 0x018
}
my $uart0 = Uart.new(address => 0x4007_0000);
```

**Layout: declaration order with a 4-byte stride, and `is offset(N)` for
gaps.** Each `has` is a register at the previous register's offset + 4,
starting at 0. `is offset(N)` places a register at `N`, and the following
ones continue from `N + 4`. `N` must be a compile-time constant (folded;
`constant` names work), a multiple of 4, at most `0xFFFC`, and greater than
the previous register's offset. Overlaps and reordering are compile errors
because they are almost always copy-paste mistakes. Alternatives:

* **Every register carries `is offset`.** Explicit, but most blocks are
  contiguous, so it adds noise. It is still allowed: a generator writing
  every offset gets the same result.
* **CStruct-style packing by native width** (`uint8` = 1 byte). Familiar
  from NativeCall, but peripheral registers are 32-bit words. On the
  RP2350, byte writes to APB registers are replicated to all four byte
  lanes, so a `uint8` field would silently write the other three bytes.
* **A layout table** (`is layout(...)`). It puts the names in two places.

The SIO block itself has a gap at `0x00C`, which is why explicit gaps are
needed from day one.

**Widths.** Registers are `uint32` (or `int32`, a sign-extended view of
the same 32-bit access) because `hal::Mmio` is 32-bit only. Any other type,
or none, is a compile error that suggests the fix:
`` MMIO register $.ctrl: uint8 is not supported; registers are 32-bit
(declare it uint32 and mask with +& 0xFF) ``. ADR 0005 keeps "8/16-bit
access later" as an additive HAL change. This ADR does not need it.

**Access rules.**

* `has uint32 $.x` is a public **read** accessor. `is rw` adds a public
  **write** (`SIO.gpio-out = $v`). `$!x` private registers have no
  accessor and are read and written from the class's own methods. Whether
  a register can actually be read or written is the board's decision (its
  allow-list or simulated map), not the class's. A write-only register is
  declared `is rw` and simply never read.
* **Every access is exactly one bus access.** No caching, merging,
  reordering, hoisting or constant folding, now or in any future
  optimizer. Ports use volatile accesses (the Pico already does).
  `SIO.gpio-out +|= 1` is a read and then a write, and it is **not atomic**:
  the SET/CLR/XOR aliases exist for that. An assignment returns the value
  written, after wrapping. It is not read back, because a second access
  could have side effects. `$r++` returns the value read.
* **Writes** coerce like a store into a `uint32` native (wrap; Bool and
  Int enums allowed; Num, Str, Nil and type objects throw
  `X::TypeCheck::Assignment`). So `SIO.gpio-oe-clr = +^0` writes
  `0xFFFF_FFFF`. **Reads** return an Int. Values of 2^30 or more are boxed,
  which is 16 heap bytes per read. Masking early (`SIO.gpio-in +& 0xFF`)
  keeps results small.
* Reads at compile time (`constant`/`BEGIN`, through the `Evaluator`)
  throw: the compile-time VM's HAL has no MMIO, and the `Unsupported`
  message says why. Otherwise `constant ID = SIO.cpuid` would bake the
  host's value into a board program.

**Type objects and instances.**

* `is address(A)` (a compile-time constant, 4-aligned, below 2^32) lets
  the **type object** access registers: `SIO.cpuid`. Without it,
  type-object access throws `X::MMIO` ("Uart has no address: create an
  instance with Uart.new(address => ...)").
* **Instances** cover repeated peripherals (UART0/1, PWM slices) and
  register arrays: a class for one pad, plus
  `Pad.new(address => 0x4003_8004 + 4 * $n)`.
  `.new(address => A)` checks `A` (an Int, 4-aligned, `0 ≤ A ≤
  0xFFFF_FFFC`; `A` defaults to the class's address) and throws `X::MMIO`
  otherwise. Any other named argument dies ("MMIO classes take only
  :address; registers are written by assignment"), because silently
  ignoring `Uart.new(dr => 5)` would look like a write. The instance is a
  plain `INSTANCE` with one public attribute, `$.address` (an Int). The
  name `address` is reserved and cannot be a register.
* `.gist`/`.raku`/`.Str` use `Mu`'s defaults over the real attributes, so
  they show `Uart.new(address => 1074200576)` and **never read
  registers** (reading a UART's data register pops its FIFO).
  `.^attributes` lists only `$!address`. `===` is object identity and
  `eqv` compares addresses.
* MMIO classes are **final**: no `is Parent` (beyond the implicit `Any`),
  no subclasses (`&__class-parent` refuses a `CF_MMIO` parent at run time
  too, since the parent may come from another image), and no role
  attributes. Methods, subs and constants inside are fine. Being final is
  what makes static resolution below sound.

**Runtime representation.** Class flag `CF_MMIO` (in `cw::INFO`). The
class descriptor grows one word, `cw::REPR`. For MMIO classes it holds
`address >> 2` as a small Int (any 4-aligned 32-bit address shifted right
by 2 fits the positive small-Int range, so the word is never a heap
reference to the GC and never needs boxing), or `EMPTY` without
`is address`. A descriptor grows from 36 to 40 bytes and still takes three
16-byte blocks.

**How access is compiled.**

* **Static (the fast path).** When the compiler knows the invocant is an
  MMIO class's type object (`SIO.cpuid` with `SIO` declared in the same
  compilation unit), or the access is `self.reg` / `$!reg` inside an MMIO
  class's own methods (finality makes this exact), it emits:
  * `MMIOREAD A B C +ext`: `R[A]` = the 32-bit read at `base(R[B]) + Cx`;
    `C` bit 0 means sign-extend (`int32`); `Kx` is the string
    `"SIO.cpuid"` for messages.
  * `MMIOWRITE A B C +ext`: write `R[B]`, coerced as a `uint32` native
    store, to `base(R[A]) + Cx`; `R[B]` (a temporary) becomes the value
    written, as `int32` when `C` bit 0 is set.

  `base(v)` accepts an MMIO type object (its `cw::REPR` word) or an MMIO
  instance (its `$!address`) and throws `X::MMIO` for anything else. It
  does not check *which* MMIO class (the draft compared the class name
  with `Kx` on every access; that cost about 400 of 850 instructions per
  read on the M33 and protects nothing reachable: the static path is only
  emitted for the class's own type object or `self` in its own methods,
  bound natives live in that class's method table, MMIO classes are final
  and do no roles, and MicroRaku cannot borrow a method onto another
  invocant). The address is computed with overflow checks. The
  interpreter then makes exactly one `mmio_read32`/`mmio_write32` call.
  Verifier rules (format 1.2, new format `Mmio`): register operands below
  `nregs`; `C` in {0, 1}; `Kx` a string constant; `Cx % 4 == 0`. **The verifier does not decide which addresses are safe.** That is
  the HAL's job (allow-list on boards, the simulated map on the host),
  which is also what makes a hand-crafted image harmless.
* **Dynamic.** For other access (`my $p = SIO; $p.cpuid`, instances, REPL
  lines and modules whose classes the compiler has not seen), each public
  register is a method whose value is a **bound native**: a `NATIVE`
  object `[id, data, name]` (one 16-byte block) whose `data` is a small
  Int (`offset | flags << 16`) and `name` the register's `"Class.reg"`
  string, which the native reads through `Args::callee()`. All registers
  share two native entries, `&__mmio-get` and `&__mmio-set` (`name=`,
  only for `is rw`). The class body registers them with
  `&__mmio-register(class, name, offset, flags)`, after `&__mmio-class
  (class, address)` flags the class, stores its address and adds the
  `$.address` attribute. No code is synthesized per register.
* **Measured on the M33 (QEMU `-icount`, per call, loop overhead
  subtracted):**

  | Path | Cost |
  | --- | --- |
  | synthesized Raku accessor (a frame per call, as for ordinary attributes) | 1,842 instructions |
  | native method call | 626–631 instructions |
  | static opcode (measured 2026-12-03, QEMU board HAL included) | 448 per read, 692 per write (dynamic: 995 and 1,367) |

  For image size, a synthesized `is rw` attribute costs 226 bytes of image
  (getter, setter, registration). Thirty of them took 6,792 bytes against
  the 32 KiB limit for RAM-loaded programs. A bound-native registration is
  about 40 bytes of image plus one 16-byte heap block per method.
* MMIO classes declared in another image (a future `use RP2350` module,
  earlier REPL lines) take the dynamic path until images carry register
  tables. That is listed under known gaps.

**Errors: `X::MMIO`**, one new exception class (Exception), with
`.register` (`"SIO.cpuid"`), `.address` (Int), `.access` (`read` or
`write`) and a message built from static strings and hex formatting:

| HalError | Message |
| --- | --- |
| `BadAddress` | `Cannot read Uart.fr at 0x40070018: no register at this address on this board (not in its MMIO allow-list)` |
| `AccessDenied` | `Cannot write SIO.cpuid at 0xD0000000: this board does not allow writing this register` (or reading it) |
| `Misaligned` | `... address is not 4-byte aligned` (only reachable from a bad instance address, which `.new` already refuses) |
| `Unsupported` | `... this board has no MMIO access` (also at compile time) |

A static write to a public register without `is rw` is a compile error
(`Cannot modify SIO.cpuid: the register is not declared 'is rw'`). On the
dynamic path it is the existing `No such method 'cpuid='`.

**MMIO and `Pin`.** Raku code can drive the same pads through MMIO and
through `use Board`'s `Pin`. MMIO bypasses the HAL's pin bookkeeping (the
HAL does not see a `FUNCSEL` written through MMIO). That is the user's
choice, and `docs/board.md` will say so. The allow-list already excludes
registers that the firmware's interrupts own.

### 4. Bytecode format 1.2 (amends ADR 0007)

One minor bump for all of it (the draft had three; the verifier only
rejects a newer minor, it does not tie opcodes to the declared minor, so
three bumps would only have protected older firmware, which one bump does
as well). Older minors keep loading, and older VMs refuse 1.2 images with
the version message.

* data kind `INT` (4) `[hdr, lo, hi]`, valid as a constant and for
  `LOADK`. The verifier requires `size_words == 3` and a value outside
  the small range; `ImageBuilder::add_int` returns a small-Int word for
  values that fit, so a compiler cannot produce a non-canonical one.
* `NCOERCE` (opcode 126, format `RIName`: `R I +ext`).
* `MMIOREAD` (127) and `MMIOWRITE` (128), format `Mmio`: `R R I +ext`.

The value tag scheme is unchanged. Heap kind `INT` and `cw::REPR` are
internal to `vm-core`, and the bound-native data word is runtime only.

### 5. Costs and alternatives

**Int: alternatives considered.**

| Option | Verdict |
| --- | --- |
| (A) Keep 31-bit; special-case `uint32` values from MMIO and natives | Rejected: `0xD000_0000 + 4` and every mask has to be representable as well, so it is the same work without a coherent rule |
| (B) Boxed `i64`, always on, canonical form | **Chosen** |
| (C) Arbitrary-precision bignum always on | Rejected as the default. A minimal limb bignum (add/sub/mul/divmod/compare/two's-complement bit ops/parse/print) is about 4–8 KB of Thumb code, needs variable-size heap objects, and slows printing and division; MCU code needs 32-bit registers and 64-bit intermediates, not more. Stays a build option on the same `INT` kind |
| (D) Change the tag scheme for a wider unboxed Int | Impossible in a 32-bit word with tags: the small Int already uses 31 bits. 64-bit (NaN-boxed) words would double every slot and break ADR 0002's identical host and board representation |
| (E) Out-of-range Ints as Num | Rejected: wrong `.WHAT`, no exact bit operators, inexact above 2^53 |
| (F) A boxed `i32`/`u32` instead of `i64` | Rejected: the same 16-byte block (header + 1 word still rounds up to a block), and `uint32 * uint32` would overflow |

Measured costs of (B) on the Cortex-M33 (QEMU `-icount`, 20,000-iteration
loops, loop overhead of 424 instructions per iteration subtracted):

* **Small Ints:** no change. The check order is the same and no
  instruction is added to the small path (to be confirmed by the [qemu]
  ratchets, which must not move beyond noise for programs without big
  Ints).
* **A boxed result:** about 400–500 instructions, dominated by
  allocation. Measured with one-block allocations: a Pair, +497 (with the
  assignment); `.Num` versus `.msb`, +405. Compare 70 instructions for
  `$x + 3` and 149 for `$_ * 1000` on small Ints. So arithmetic beyond
  ±2^30 is roughly 3–6 times slower.
* **Heap:** 16 bytes per boxed value, one block, the same as a Num.
* **GC:** 200,000 one-block allocations on the 384 KiB heap ran 9
  collections. Collection added about 80 instructions per 16-byte object
  amortised, and the longest pause was 1.77 M instructions (about 12 ms at
  150 MHz if IPC is 1).
* **Flash (estimate, to be measured):** +1.5 to +2.5 KB for boxed Int.
  Calibration from the current firmware: `new_num` is 64 B, `num_of`
  192 B, `identical` 264 B, `to_numeric` 772 B, the verifier's object
  check under 100 B per kind. `NATIVE` is about +0.4 KB (`type_assign` is
  364 B). MMIO is about +0.8 KB (two handlers, the base resolution, the
  bound-native getter and setter, `X::MMIO` messages). In total, expect
  +2.5 to +4 KB on `vm_bytes_max` (293,716 now). Each step raises the
  budget with a dated comment.

**Native coercion: alternatives.** A native function (`&__wrap-uint8($v)`)
costs about 630 instructions per call (measured native call). Emitting
`+&` sequences costs about 208 instructions per bit operation (measured
`$i +& 3`), signed types need three of them, and they do no type checking.
A dedicated opcode is estimated at 20–40 instructions for a small Int
(shifts and a range check).

**MMIO: alternatives.** Natives only (`&__mmio-read($base, $off)`), with
no format change: about 630 instructions per access, against about 100
for the opcode. Bit-banging and polling loops are where MMIO matters, so
static accesses get opcodes and the dynamic path gets natives.
Synthesized Raku accessors (1,842 instructions and 226 image bytes each)
are rejected.

### 6. Testing

* **Tier 0 (host).**
  * Spec tests with expectations checked against Rakudo:
    `t/spec/int64.raku` (literals, operators across the 2^30, 2^31, 2^32
    and 2^63 boundaries, printing, `.base`/`sprintf`, `===`/`eqv`/
    `.WHICH`/hash keys/sets, ranges, `.Int` parsing, overflow messages)
    and `t/spec/natives.raku` (every row of the store table, defaults,
    errors, closures, attributes, parameters).
  * Difftests `t/diff/int64.raku` and `t/diff/natives.raku`, with the
    divergences above parked in `known-divergences.txt`.
  * `t/spec/mmio*.raku` against `hal-fake`: static and dynamic access,
    instances, every `X::MMIO` case, gist/raku, pin effects via
    `--trace-pins`, and `.events` scripts that set input levels. Compile
    errors are tested as compiler unit tests.
  * Verifier tests for the new kind and opcodes, with the fuzz oracle
    updated.
  * All of it also under `just spec-stress`.
  * `hal-fake` gains SIO `GPIO_OE` and its aliases, PADS_BANK0 `GPIOn`
    registers that drive the simulated pulls (so an unconnected input
    follows `PUE`/`PDE`), and `IO_BANK0` `GPIOn_CTRL` `FUNCSEL` read-back,
    all matching the Pico allow-list. A script verb maps custom registers
    with access rights: `at 0s map 0x4000_0000 ro = 7`.
* **Tier 1 (QEMU).**
  * The QEMU suite HAL and tether board implement `Mmio` with the same
    simulated SIO and PADS blocks. Each program runs on both, so the
    runner's existing host-against-board comparison checks that the
    simulated blocks match `hal-fake`, and `t/qemu/mmio-sio.raku`,
    `t/qemu/natives.raku` and `t/qemu/int64.raku` get `[qemu]` icount
    ratchets.
  * The real bus path is covered by a firmware self-test (`ok N - mmio`,
    like `alloc`): a volatile write and read-back of the AN505 FPGAIO
    `LED` register (0x4030_2000 in the AN505 memory map; check the alias
    the firmware runs in against QEMU's `mps2-tz.c`), through
    `QemuHal::mmio_*` and a QEMU allow-list. A Raku program cannot do this,
    because the host has no such register to compare with.
  * The new opcode handlers call out-of-line `Vm::mmio_access` and
    `Vm::native_store` from the RAM-placed loop, so `ram-func-allow.txt`
    is updated deliberately.
* **Tier 2 (Pico 2).** `t/qemu/mmio-sio.raku` runs unchanged on the board
  through `tools/run-hw`, which compares stdout with the host, so host,
  QEMU and silicon must agree. It covers:
  * `CPUID` (0 on core 0);
  * `Pin.new(25, :out)`, then `SIO.gpio-out-xor = 1 +< 25` toggles the
    LED, with `gpio-out` and `gpio-in` bit 25 read back;
  * GPIO 2 as an unconnected input whose PADS `PUE`/`PDE` bits are written
    through MMIO, `GPIO_IN` bit 2 following after `sleep 0.001`;
  * a write to `CPUID` giving `X::MMIO` (AccessDenied) and an unlisted
    address giving BadAddress.

### 7. M3 measurements on the board (budgets)

The design accepts jitter (cooperative scheduling, stop-the-world GC). M3
measures it and turns the numbers into budgets. The measuring programs
live in `t/hw/` and are board-only: they print self-checking TAP (event
counts, `dropped == 0`, no drift) plus `# metric NAME VALUE` comments,
and `tools/run-hw` runs them without a host comparison. Timing comes from
Raku: an edge's `.at` is the edge task's timestamp, and a body computes
`now − $edge.at`. The HAL clock has 1 µs resolution, and `now` itself
costs a few hundred instructions (about 2–3 µs), which is part of what a
user sees.

| Metric | Program | What |
| --- | --- | --- |
| `edge-latency-max-us` | 200 rising edges at 100 Hz on GPIO 2, idle `react` | interrupt timestamp → `whenever` body |
| `edge-latency-gc-max-us` | the same, with a body that leaves garbage so collections happen | same; expected ≤ idle + the longest GC pause |
| `edge-stamp-lag-max-us` | MMIO-driven pad flips: `$t0 = now` just before the write | stimulus → timestamp (the edge task runs a few µs after the interrupt) |
| `timer-latency-max-us` | `Supply.interval(0.005)`, 200 ticks | body start − (start + k × period): HAL timer lateness plus drain, pump and react lock |
| `gc-max-pause-us` | `t/qemu/gc-churn.raku` and the GC-load programs | `--info`'s `gc-max-pause-us` (the board's pause clock, already wired) |

* **Stimulus without wiring.** PWM slice 1 channel A drives GPIO 2 at
  100 Hz. The program sets it up through MMIO (`IO_BANK0 GPIO2_CTRL`
  `FUNCSEL = PWM`, already writable; plus the slice's
  `CSR`/`DIV`/`TOP`/`CC`, added to the allow-list because the firmware
  never uses PWM), and the GPIO interrupt sees the pad's level whatever
  function drives it. The stimulus is independent of the VM, so latency
  is not hidden behind a stimulating `whenever`. Fallback without the
  allow-list change: flip the PADS pulls of an unconnected pin from a
  timer body, and report the stamp lag separately.
* **Budgets.** `budgets.toml` gains `[hw]` (`edge_latency_max_us`,
  `edge_latency_gc_max_us`, `timer_latency_max_us`) and fills
  `[gc] max_pause_us`. Silicon is not cycle-exact (flash cache, USB
  interrupts), so the first measurement plus 25% headroom becomes the
  budget, with a dated comment. `tools/run-hw` fails a run over budget.
  `xtask budgets` prints the latest values when a run-hw metrics file
  exists (the gate does not need a board).
* **Expected size** (to check the numbers, not to set them): QEMU's
  ISR → body latency on an idle react is 19,044 instructions (about 130 µs
  at 150 MHz from RAM). The QEMU probe's longest pause, 1.77 M
  instructions, suggests a 10–25 ms worst case on the Pico, which then
  bounds `edge-latency-gc-max-us`. The `dropped` counters must stay 0;
  otherwise the run fails, because a latency figure with lost events means
  nothing.

## Consequences

* `0xD000_0000`, 32-bit masks and 64-bit intermediate values work
  everywhere. Small-Int code keeps its speed, and values beyond ±2^30 cost
  one heap block and about 400–500 instructions per result. Polling a
  register whose value has bit 30 or 31 set produces 16 bytes of garbage
  per read.
* Native integer types behave as in Rakudo for every store, apart from the
  three parked divergences, and are cheap: one opcode per store.
* `repr('MMIO')` is the only way Raku code reaches registers, and the
  board's HAL alone decides what is reachable. The compiler, the verifier
  and Raku code cannot widen that.
* The format moves to 1.2 in one step. Installed programs compiled for
  1.1 still load.
* The flash budget rose by 14,088 B (measured; the 2.5–4 KB estimate was
  low, see the breakdown in `budgets.toml`), and the [qemu] icount
  ratchets gain `int64`, `natives` and `mmio-sio`. `[hw]` and
  `[gc] max_pause_us` become real budgets with M3's board measurements.
* `PROFILE.md` changes:
  * **In:** native types (int8–int64, uint8–uint32, num32/num64), wrapping
    on store into native variables, attributes and parameters.
  * **In:** `repr('MMIO')` (MicroRaku extension), 32-bit registers through
    the board's HAL.
  * **Simplified:** Int is unboxed in 31 bits and boxed to 64 bits; past
    64 bits it throws `X::Numeric::Overflow`; bignum is a build option.
  * **Later:** `uint64`/`uint`, native arrays, Buf/Blob, MMIO register
    arrays and 8/16-bit MMIO access.
  * The `known-divergences.txt` line "Int is a 31-bit small Int" becomes
    the 64-bit statement.
* **Known gaps after this ADR:**
  * MMIO classes from other images only use the dynamic path.
  * No register arrays (use instances).
  * No 8/16-bit access.
  * No `uint64`, `atomicint`, native arrays or hashes (compile errors).
  * Native type names are not type objects: as values (`say uint8`,
    `~~ uint8`, `of`, `where`, multi candidates) they are compile errors.
  * Return types are not checked (`--> uint8` neither wraps nor checks;
    no return type is checked yet).
  * REPL lines see an earlier line's native variables as plain Ints, as
    they already do for declared types, unless the REPL's compiler session
    keeps declared types; both are fixed together.
  * Aliases that do not write back in MicroRaku at all (`for $x { $_ =
    ... }`, `given`, `my $y := $x`) leave a native untouched, so the
    invariant "a native holds an in-range value" holds; when they start
    writing back, the write must go through `native_store`.

## Implementation plan

Each step is one commit, keeps `just gate` green, runs `just test-qemu`,
and records its flash and icount changes in `budgets.toml` with a dated
comment.

1. **64-bit Int (format 1.2).**
   * `bytecode`: data kind `INT`, builder `add_int`, the verifier rule,
     fuzz-oracle and format tests.
   * `vm-core`: kind `INT`, `new_int`, `int_of` (small, heap, image),
     boxing `int_result` with an out-of-line slow path, and the overflow
     message. Rename `is_int`/`to_int` to `is_small_int`/`to_small_int`
     and audit each site, including `to_numeric`, `numify`, `class_of`,
     `identical`, `eqv`, `smart_cmp`'s `is_real`, `fmt` (gist/Str/raku),
     `.WHICH` (Int and Num), `f64_to_int`, and `INT64_RANGE` iteration.
   * Root audit of every allocating Int producer.
   * `bignum` becomes a `compile_error!`.
   * `compiler`: `i64` literals and folds (`-2**63`), image `INT`
     constants.
   * `builtins`: audit `as i32`/`Value::int` casts and `base`, `msb`,
     `lsb`, `polymod`, `expmod`, `sqrt`, `sprintf` (`%u`), `parse-base`,
     `Int.new`.
   * Tests: update `t/spec/int-arith.raku` and `t/spec/limits.raku`; add
     `t/spec/int64.raku`, `t/diff/int64.raku`, `t/qemu/int64.raku`.
2. **Native types (format 1.3).**
   * `NATIVE` and `Vm::native_store`.
   * `compiler`: native declared types for variables, closures,
     parameters (prologue), `op=`, `++`/`--`, list assignment, attributes
     (`&__class-attr` sixth argument, setters, `$!x` stores), defaults,
     literal compile errors, and refusing `uint64`, `uint`, `atomicint`
     and native arrays.
   * `corelib`: `bless` coercion.
   * Tests: `t/spec/natives.raku`, `t/diff/natives.raku`,
     `t/qemu/natives.raku`; `known-divergences.txt`.
   * Docs: `PROFILE.md`, and "amended by 0011" notes in ADRs 0002 and
     0007.
3. **`repr('MMIO')` on the host (format 1.4).**
   * `compiler`: MMIO class lowering (layout, checks, `$.address`,
     `.new`, `&__mmio-register`, static access, compile errors).
   * `vm-core`: `MMIOREAD`/`MMIOWRITE`, `cw::REPR`, `CF_MMIO`, the
     `NATIVE` data word with `Args::callee_data`, `Vm::mmio_access`,
     `X::MMIO`, and a final check in `&__class-parent`.
   * `builtins`: register getter and setter natives.
   * `hal-fake`: SIO OE, PADS pulls, IO_BANK0 FUNCSEL, the `map` script
     verb.
   * `port-host`: the compile-time HAL refuses MMIO.
   * Tests: `t/spec/mmio*.raku`; `examples/mmio-blink.raku`.
4. **Tier 1.**
   * Simulated SIO and PADS in `ports/qemu` (suite HAL and tether
     platform), the FPGAIO self-test.
   * `t/qemu/mmio-sio.raku` with icount; `ram-func-allow.txt` updates.
5. **Tier 2.**
   * Check that the Pico allow-list covers the SIO class, and add the PWM
     slice 1 registers.
   * `t/hw/edge-latency.raku`, `t/hw/timer-latency.raku`, the GC-load
     variant, the `# metric` parsing in `tools/run-hw`, and the `[hw]`
     budgets.
   * Docs: `docs/board.md` "MMIO" section (allow-list table, examples,
     the `Pin` caveat), and the M3 status in `docs/milestones.md`.
6. **Docs:** `docs/design.md`'s Int row and open question (bignum), the
   ADR 0005 note on MMIO widths, and `docs/testing.md` for `t/hw`.

## Measurements

Run on 2026-12-03 with the tree at `578d4a4`.

* Host binary: `CARGO_TARGET_DIR=target/agent-design direnv exec .
  cargo build --profile test-fast -p port-host`.
* Rakudo comparisons: each row above as a one-line program, run with
  `raku` (Rakudo v2026.09) and with that `microraku`.
* M33 costs: `CARGO_TARGET_DIR=target/agent-design
  MICRORAKU_BIN=target/agent-design/test-fast/microraku tools/run-qemu
  <probes>`, reading `# stats <program>: insns=...`. Each probe is
  `my $x = 0; for ^20000 { $x = <expr> }; say $x`:

  | `<expr>` | insns | per iteration minus the empty loop |
  | --- | --- | --- |
  | `$_` (the empty loop) | 8,481,525 | — (424 per iteration) |
  | `$x + 3` | 9,881,875 | 70 |
  | `$_ * 1000` | 11,462,600 | 149 |
  | `$i +& 3` | 12,644,374 | 208 |
  | `$_ => 2` (one-block Pair) | 18,424,553 | 497 |
  | `$_.msb` (native method) | 20,823,989 | 617 |
  | `$i.msb` / `abs($i)` | 21,006,962 / 21,106,479 | 626 / 631 |
  | `$_.Num` (one-block Num) | 28,922,794 | 1,022 (+405 over `.msb`) |
  | `$x + 3e0` (Num arithmetic) | 28,334,509 | 993 |
  | `$a.v` (attribute accessor) / `$a.get` (method `{ $!v }`) | 45,315,891 / 45,321,853 | 1,842 / 1,842 |
  | `$_ => 2`, 200,000 iterations | 200,070,018 | 9 collections, longest pause 1,767,019 instructions |

* Image size: a class with 30 `has $.rN is rw` compiles to 7,088 bytes
  against 296 for an empty class (`microraku --compile`).
* Firmware symbol sizes (`nm -S --size-sort` on the release
  `microraku-qemu`), used for the flash estimate: `new_num` 64,
  `int_result` 38, `num_of` 192, `identical` 264, `type_assign` 364,
  `f64_to_int` 436, `to_numeric` 772, `eqv_depth` 1,100, `arith_int`
  1,116 bytes.

## Review and implementation changes (2026-12-03)

Two reviews (core VM; Raku semantics against Rakudo v2026.09) found
problems in the draft; the implementation followed them where they were
right. Where the sections above were not rewritten, this list wins.

**Adopted.**

* *"Checked i64 arithmetic, as it is now" was false.* `arith_int`,
  `negate`, `step`, `gcd`/`lcm`, `abs`, `.round`, `polymod`, `parse-base`,
  `Num.Int` and the range code used plain operations that only 31-bit
  inputs kept from overflowing (`"9999999999" * "9999999999"` panicked on
  the host; `i64::MIN div -1` would have aborted the board). All are
  checked now, and `vm-core`'s `int64_arith_matches_i128_reference` test
  compares every operator against `i128` at ±2^30, ±2^31, 2^32, ±2^62 and
  `i64::MIN/MAX`.
* *Renaming the safe accessors kept the dangerous one.* `as_int` and
  `Value::int` assert in debug builds (every spec runs on `test-fast`,
  which has debug assertions); `Vm::int_of` is the accessor for user Ints;
  `f64_to_int(..).as_int()` became `f64_to_i64`; `INT_MIN`/`INT_MAX` were
  renamed too.
* *`i64` to `usize` casts truncate on 32-bit boards.* `ops::clamp_count`
  saturates counts and indices to `0..=i32::MAX` on every target;
  `range_elems` returns `i64` and throws `X::Numeric::Overflow` past it;
  `(0..4294967296).elems` agrees on host and board.
* *GC hazards in Rust vectors of Int results* (`polymod`): its results
  are rooted; the transitive callers of `int_result` were audited (all
  return the new value directly or store it into a rooted, reserved list).
* *Boxed arithmetic paid the Num path's Instant checks.* `arith` sends two
  Ints to `arith_int` first (and pays nothing extra for Nums).
* *rw write-back and every meta-assignment form wrap.* One compiler
  helper, `check_store`, covers all stores (see "Encoding"); the `is rw`
  write-back coerces by the caller's variable, as Rakudo does, so the
  draft's compile error for mismatched rw natives was dropped. Typed (not
  native) variables gained the same checks where they had none: `++`,
  `||=`, list assignment, `is copy` parameters, rw write-back.
* *Native type names as `Int` would make `5 ~~ uint8` True.* They are
  declared types only; elsewhere a compile error suggests `Int` or `Int
  where 0..255`.
* *Rakudo's native declaration rules*: binding, `is default`, `our`,
  optional/named native parameters defaulting to 0, `.=`/`max=`/`||=`,
  setters on every path, TWEAK stores, attribute defaults — all followed
  and tested (`t/spec/natives.raku`, `t/diff/natives.raku`).
* *MMIO registers with initialisers or `is required`/`is built`/`is
  default`* are compile errors (an initialiser would write the
  hardware in `.new`); an explicit method named like a public register's
  accessor is a compile error.
* *Opcode name*: `NCOERCE`, not `NATIVE` (the heap kind's name).
* *One format bump* (1.2) instead of three.
* *Delete the `bignum` feature* instead of a `compile_error!`.
* *`.WHICH`* is by value for every value type (Int, Num, Str), as Rakudo.
* *`.msb` of negatives* is Rakudo's (`(+^n).msb + 1`, -1 is 0); `%u` of a
  negative dies; `%x`/`%o`/`%b` print sign and magnitude.
* *Ranges*: the infinite upper end is a flag (`range_bounds_inf`), not
  `i64::MAX`; the `INT64_RANGE` iterator keeps raw `i64` words outside the
  traced part of its `ITER` object; `.sum` throws on overflow like `+`.
* *Bound natives share two native entries*; the draft created one Rust
  entry per register.
* *Drop `gpio-hi-out*` from the showcase* (the Pico denies them: QSPI
  pins); the examples and tests use the denied register to test
  `AccessDenied`.

**Rejected or changed.**

* *Defer the static MMIO opcodes until measured* (review 1): measured
  instead. On the M33 (QEMU `-icount`, 2,000-iteration loops, loop
  overhead subtracted) a static read costs 448 instructions and a dynamic
  one 995; writes 692 and 1,367. Part of either is the QEMU board's
  simulated register access (a critical section, decoding, the pin log),
  where the Pico's HAL does an allow-list check and a volatile access; the
  dynamic path adds a method dispatch and a native call. The 2x stays, so
  both paths ship.
* *Check the invocant's class on every static access* (review 1, item 8):
  the draft compared the class name with the register's name, which cost
  ~400 instructions per access; the guarantee comes from finality instead
  (see `base(v)` above). A redefinition of an MMIO class in the REPL while
  older code still names it is the one hole, and the REPL's compiler sees
  earlier classes only through the dynamic path anyway.
* *Distinct builtin type objects for natives* (review 1, item 7): the
  opcode is cheaper per store (82 instructions for a wrapping `uint8`
  store with the inline fast path; a `TYPEASSIGN` walks the MRO) and
  needs no new classes at boot; native names as values became compile
  errors instead, which removes the `~~` divergence the alternative was
  meant to fix.
* *An opportunistic collection before WFI* (review 1, item 9) and the
  board's GC pause figures belong to the M3 board work (section 7).
* *A QEMU self-test of the AN505 FPGAIO LED register* (section 6): not
  done; instead the QEMU board simulates the same RP2350 blocks as
  hal-fake (`ports/qemu/src/mmio.rs`), so `t/spec/mmio.raku` and
  `t/qemu/mmio-sio.raku` run on the M33 and the runner compares their
  output and pin writes with the host's. The real bus path is exercised
  on the Pico 2 (`t/qemu/mmio-sio.raku` through `tools/run-hw`).

**Measured on the M33** (the draft's estimates in brackets): a boxed `+`
costs 577 instructions more than a small one [400–500]; a store into a
`uint8` that wraps 82 [20–40]; `+&` on a boxed Int with a small result
174 more than on a small one. Flash: +14,088 B on the tier-1 firmware
[2.5–4 KB], of which ~2 KB is the QEMU board's register simulation.
Instruction-count ratchets moved by -5% to +1.6% (`budgets.toml`, with
the reasons; small-Int paths are unchanged within 0.6%).

**Tests.** `t/spec/int64.raku` (101), `t/spec/natives.raku` (72),
`t/spec/mmio.raku` (45, host and QEMU), `t/spec/mmio-map.raku` (12, host
only: its event script maps registers with the new `map` verb), all also
under GC stress; `t/diff/int64.raku` and `t/diff/natives.raku` match
Rakudo; `t/qemu/int64.raku`, `natives.raku` and `mmio-sio.raku` with
icount ratchets; compiler tests for every compile error and the static
lowering; parser tests for the traits; verifier tests, a fuzz sample with
the new object and opcodes, and the fuzz oracle's new rules; hal-fake
tests for `GPIO_OE`, the pads' pulls, `FUNCSEL`, the raw timer, the access
rules and `map`.


## Tier 2 on the Pico 2 (2026-12-03)

Step 5 of the plan, run on a Pico 2 (RP2350 A4) with this ADR and the M3
event-path work merged.

**What silicon found.**

* `t/qemu/mmio-sio.raku` and `t/spec/mmio.raku` failed on the board: after
  `SIO.gpio-out-xor = 1 +< 25`, `$led.read` still gave the old level. The
  firmware's `PinBank` kept its own copy of the output latch, which an
  MMIO write leaves stale (the host and QEMU compute it from the
  simulated pins). The bank now reads the latch from SIO `GPIO_OUT`, so
  `Pin.read` and `Pin.toggle` see MMIO writes, as on the other tiers.
* `Pin.new` re-selected SIO and re-enabled the pad only on a pin's first
  use since boot (embassy-rp's `Flex::new`), while `hal-fake` and the QEMU
  board do it at every configure. After an MMIO `FUNCSEL` write (PWM, for
  instance) a later `Pin.new` on the board left the pin with the other
  function. Every `pin_configure` now re-selects SIO and sets `IE`,
  clears `OD` and `ISO`, as the simulators do.
* The allow-list let a program write `GPIOn_CTRL.IRQOVER`. Forcing a
  pin's interrupt high bypasses `INTE`, so `IO_IRQ_BANK0` would re-enter
  as soon as it returned and the main loop (which feeds the watchdog)
  would never run again. A `GPIOn_CTRL` write, or XOR/SET alias write,
  that sets `IRQOVER` is now `AccessDenied` (`rp2350_logic::mmio::
  check_write`), and `hal-fake` and the QEMU board refuse it the same way.
  The message is the generic "this board does not allow writing this
  register", although the register itself is writable; a value-specific
  message would need a new `HalError`, which is not worth it for one bit
  field.
* Also brought in line on the simulators: `GPIOn_STATUS` reports
  `OUTTOPAD` and `OETOPAD` (the SIO latch and output enable while SIO is
  selected), and `Pin.pull` shows in the pad register's `PUE`/`PDE`, as
  on silicon. `t/spec/mmio.raku` gained six tests for these, so all three
  tiers check them.

**PWM in the allow-list** (section 7's stimulus). The 12 slices' `CSR`,
`DIV`, `CTR`, `CC`, `TOP` and `EN`, with aliases; not `INTR` or the
`IRQ0/1_INTE/INTF/INTS` registers (no handler exists for PWM interrupts).
The firmware uses no PWM. The host and QEMU do not simulate PWM and answer
`BadAddress`, so a program that uses it is board-only;
`t/hw/mmio-edges.raku` skips its PWM part elsewhere.

**Programs** (board-only, `t/hw`, run by `tools/run-hw` after the tier-1
set; GPIO 2 must be unconnected):

* `t/hw/mmio.raku`, 46 tests: CPUID 0; `GPIO_OUT`/`GPIO_OE`/`GPIO_IN` for
  the LED driven by `Pin.new(25, :out)` and toggled through
  `GPIO_OUT_XOR`/`SET`/`CLR`; `GPIO25_CTRL` `FUNCSEL` = SIO and
  `GPIO25_STATUS` `OUTTOPAD`/`OETOPAD`/`INFROMPAD`; `VOLTAGE_SELECT` = 0;
  GPIO 2's pad pulls through the plain, SET, XOR and CLR addresses with
  `GPIO_IN`, `Pin.read` and `GPIO2_STATUS` following; `Pin.new` undoing a
  `FUNCSEL`, `ISO` and `OD` written through MMIO; `TIMERAWL` twice
  (monotonic), across `sleep 0.05` (50,000-60,000 counts, within 1 ms of
  `now`'s difference), and
  `TIMERAWH`; then each refusal with its exact `X::MMIO` message:
  `GPIO_HI_OUT` (the QSPI flash pins), a spinlock, `PROC0_INTE0` (read and
  write), `IRQOVER`, `VOLTAGE_SELECT` writes, `ALARM0`, `TIMELR`, a QSPI
  pad (`0x4004_0004`), SRAM, an unmapped address, a misaligned instance
  address; `.register`/`.address`/`.access`; and the board still answers.
  It passes on the host too.
* `t/hw/mmio-edges.raku`, 12 tests: the M3 demo. A timer body swaps GPIO
  2's pulls with one write to its pad register's XOR alias (100 edges,
  alternating, in order, none dropped); then PWM slice 1 drives GPIO 2 at
  100 Hz (`DIV` 25, `TOP` 59,999, `CC` 30,000, `FUNCSEL` = 4), idle and
  under latency.raku's GC load (100 edges each: every one arrives, none
  dropped, one per 10 ms); then the slice stops and `Pin.new` routes the
  pin back to SIO. The LED blinks through `GPIO_OUT_XOR` meanwhile.

**Measured** (five runs; `budgets.toml [hw]`, worst + 25%): `now` before
the pad write to `Edge.at` 223-225 µs median, 294-342 max (`Pin.pull`:
~400 median); PWM edge to the `.rising` body 787-824 µs median idle,
1,051-1,360 max; under GC load 719-846 median, 24.1-24.7 ms max (one
collection, 22.5 ms); the spread of `Edge.at` against the PWM schedule
19-75 µs idle, 45-140 under GC load, so collections do not delay the
stamps. On the board a static register write costs 10 µs, a dynamic one
37, `now` 15 and `Pin.pull` 89 (1,000-iteration loops, loop overhead
subtracted).

**Also found.** `t/hw/latency.raku`'s GC-load median went from 4.5-5.1 ms
(the M3 firmware, measured the same day) to 9.9-11.3 ms with this ADR's
VM merged, and its max from 20 to 29-33 ms. The collector's pause did not
change, and PWM edges under the same load are not affected; after each
collection that program's pull-made edges reach their body about one
stimulus period late for a while. The cause is not known; the budget was
raised with that note (`budgets.toml [hw]`). (Found by the reviews below:
it was the program's own saturation, not this ADR's VM.) And the board runtime kept a
finished program's VM until the next program's image had arrived, so
whether an 8.6 KB image fit in the Rust heap depended on the program run
before it; a program upload now closes the finished VM first.

## Review fixes (2026-12-03)

Independent reviews (semantics against Rakudo v2026.09, core VM safety,
and the hardware side on the Pico 2) found these; each is fixed with a
regression test, unless it says otherwise.

**Native and typed stores.**
- A hoisted top-level `sub` is compiled before the statements around it,
  so a store from it into an outer `my uint8 $a` (or `my Int $a`) saw no
  declared type: `$a += 300` left 301, `$a = "x"` stored a Str. A
  top-level declaration now records its type when it is pre-declared,
  before any hoisted body is compiled (and `use` imports are made then
  too, so a named sub sees `use Test`'s functions).
- Pointy-block parameters of `for`/`with`/`if`/`while`/`given` ignored
  their type: `for 254..257 -> uint8 $i` saw 256 and 257. They are now
  bound like routine parameters (NCOERCE for a native, TYPECHECK for
  another type, later stores into `is copy` checked). `given X -> $x`
  binds `$x` and leaves `$_` alone, as in Rakudo.
- Compile errors the profile promised were missing: native multi
  candidates, `of uint8`, `Array[uint8]` (any native type argument or
  coercion source), and `uint8 @a`/`int8 %h` parameters. The native-array
  message names the declaration as written (`(my int8 %h)`), and the
  literal message ends as Rakudo's (`... with 3.7e0.Int or Int(3.7e0), or
  just write the value as 3.`; a decimal literal is a Rat there).
- Cost: TYPEASSIGN on every store into a typed variable made a typed
  loop counter ~12% slower. A store the compiler knows is an Int (`++`,
  `--`, and `+=`/`-=`/`*=` of an Int literal) into a variable typed
  `Int`, `Numeric`, `Real` or `Cool` is no longer checked (natives still
  wrap).

**The 64-bit Int's edges.**
- Strings: a decimal integer past i64 fell back to a Num, so values just
  below i64::MIN became i64::MIN; negative hex past i64 became +Inf; and
  `"-0x8000000000000000"` was refused. `parse_numeric` now accumulates a
  radix magnitude in a u64, and integer syntax that does not fit is
  `ParsedNum::IntOverflow` (with the nearest Num, which `.Num` uses):
  `.Int`, `Int.new` and numification throw `X::Numeric::Overflow` naming
  the string.
- Truncating casts: `chr`, `chrs` and `sprintf('%c')` took an Int `as
  u32` (`(2**32+65).chr` was `A`); they now refuse it with Rakudo's
  messages. Natives' Int arguments (`int_arg`) saturated a Num past i64
  (`sprintf('%d', 1e19)` printed i64::MAX); they now overflow like
  `Num.Int`, and `%d`-family directives refuse Inf/NaN as Rakudo does.
  `@a[2**32]:delete` truncated the index on the 32-bit board (deleting
  element 0 there, nothing on the host); it saturates like `:exists`.
- Ranges: exclusive ends saturated (`MAX^..MAX` had one element; `MAX^..*`
  started at MAX). A finite range whose exclusion falls outside i64 is now
  empty, and an infinite one whose first value is past i64::MAX overflows
  on iteration, `.head` and indexing; `.head(n)` and indexing of an
  infinite range overflow instead of stopping at i64::MAX.
- `0e0 === -0e0` was True while `.WHICH` told them apart; `===` compares
  Nums by bits (NaN === NaN stays True), as Rakudo.

**repr('MMIO').**
- `&__mmio-class` (reachable from user code) accepted any class, and the
  `.address` getter read slot 1 of any invocant: a builtin type confusion
  in release builds. It now refuses builtins, roles, composed and MMIO
  classes, and `.address` checks its invocant.
- `.clone(address => ...)` skipped `.new`'s checks; `.clone` of an MMIO
  instance now goes through the same `Vm::mmio_instance` (only
  `:address`, 4-byte aligned, below 2**32), and an instance's address is
  checked for alignment at every access.
- A second `is address` or `is offset`, `is offset` outside an MMIO class
  and `is rw` on a private register are compile errors.

**The board.**
- A finished react's data stayed reachable: unwinding recorded the
  callables of the frames an exception passed (for an uncaught error's
  backtrace) and kept them until the next exception, so after a `done`
  (CX::Done, caught) the whenever body's closure and everything it
  captured stayed live. On the 384 KiB heap this fragmented the heap
  enough that a later 100 KB array did not fit (on the Pico 2 and on the
  host with `--heap-limit 393216`). The backtrace is now kept only for an
  uncaught exception (`t/spec/react-release.raku`). The same leak made
  `t/hw/latency.raku`'s GC phase saturate the CPU (above): it is now
  `latency-idle.raku` and `latency-gc.raku`, each in a fresh VM, and
  `tools/run-hw` checks the GC phase's idle share.
- A listened pin driven at MHz rates (PWM through MMIO, no wires) kept the
  edge interrupt busy until the watchdog reset the board. The edge tasks
  now share a re-arm budget (`rp2350_logic::edgebudget`: a burst of 64,
  then one wake-up per 50 µs on average); `t/hw/edge-storm.raku` checks a
  1 MHz storm (0.5 s react ends after ~0.53 s, overflow counted in
  `.dropped`).

**Open items.**
- While a storm keeps the shared event ring full, timer events are
  dropped too (a 100 Hz interval ticked 2 times in 0.5 s). Reserving ring
  slots for non-pin sources would change the ring's drop rule on every
  port (ADR 0005) and the tier-1 flood tests; not done.
- spec-react costs 4.4% and spec-supply 2.8% more instructions than at
  578d4a4 (measured by the core review; typed stores are not the cause,
  the prelude declares no typed variable). Not profiled yet.
- Board latencies of this build are ~6-12% above the hw-events build's
  with the same instruction counts on the M33: flash layout (XIP cache).
