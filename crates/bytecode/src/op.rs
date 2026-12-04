//! The instruction set: opcodes, operand formats and word encoding.
//!
//! Every instruction is one little-endian `u32` word, `op` in the low byte:
//!
//! | Layout | Bits 0–7 | 8–15 | 16–23 | 24–31 |
//! | --- | --- | --- | --- | --- |
//! | `ABC` | op | A | B | C |
//! | `ABx` | op | A | Bx (16 bits, unsigned or signed) | |
//! | `sAx` | op | sAx (24 bits, signed) | | |
//!
//! Some instructions take one extension word ([`Format::has_ext`]); its
//! layout is `Kx` (low 16 bits, a constant index) plus `Cx` (high 16 bits,
//! an inline-cache slot or a small immediate).
//!
//! Jump offsets are relative to the instruction *after* the jump (and after
//! its extension word, if any). The table of opcodes, with formats and
//! semantics, is in `docs/adr/0007-bytecode-and-image-format.md`.

/// How an instruction's operands are laid out and what they mean; the
/// verifier checks every operand against its role.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Format {
    /// No operands.
    None,
    /// `A` is a register.
    R,
    /// `A`, `B` registers.
    RR,
    /// `A`, `B`, `C` registers.
    RRR,
    /// `A` register, `B` an unsigned 8-bit immediate.
    RI,
    /// `A` register, `B` an upvalue index.
    RU,
    /// `A` register, `B` a state-slot index.
    RS,
    /// `A` register, `Bx` a constant index.
    RK,
    /// `A` register, `Bx` a constant index naming a code object.
    RKCode,
    /// `A` register, `Bx` a constant index naming a string.
    RKStr,
    /// `A` register, `Bx` a global-table index.
    RG,
    /// `A` register, `Bx` a signed 16-bit immediate.
    RsI,
    /// `A` register, `Bx` a signed 16-bit jump offset.
    RJ,
    /// `sAx` a signed 24-bit jump offset.
    J,
    /// `A` first register, `B` start register, `C` count: registers
    /// `B..B+C` are read.
    RRange,
    /// `A` callee/invocant register, `B` positional count, `C` named
    /// count: registers `A..=A+B+2C` are used.
    Call,
    /// [`Format::Call`] plus an extension word: `Kx` method-name string
    /// constant, `Cx` inline-cache slot.
    CallExt,
    /// `A`, `B` registers plus an extension word (`Kx` name string
    /// constant, `Cx` inline-cache slot).
    RRExt,
    /// `A` register, `B` and `B+1` registers.
    RRPair,
    /// [`Format::RRPair`] plus an extension word (`Kx` name string
    /// constant, `Cx` inline-cache slot).
    RRPairExt,
    /// `A`, `B`, `C` registers plus an extension word whose low byte is a
    /// small immediate (the other bits must be zero).
    RRRExtI,
    /// Three unsigned 8-bit immediates.
    III,
    /// `A`, `B` registers, `C` a signed 8-bit immediate.
    RRs8,
    /// `A`, `B` registers plus an extension word naming a string
    /// constant (`Kx`; `Cx` must be 0).
    RRName,
    /// `A` register, `B` a native type code ([`native`]), plus an
    /// extension word naming a string constant (`Kx`; `Cx` must be 0).
    RIName,
    /// `A`, `B` registers, `C` MMIO flags ([`MMIO_SIGNED`]), plus an
    /// extension word: `Kx` a string constant (the register's name for
    /// messages), `Cx` the register's byte offset (a multiple of 4).
    Mmio,
}

impl Format {
    /// True when the instruction is followed by an extension word.
    pub const fn has_ext(self) -> bool {
        matches!(
            self,
            Format::CallExt
                | Format::RRExt
                | Format::RRPairExt
                | Format::RRRExtI
                | Format::RRName
                | Format::RIName
                | Format::Mmio
        )
    }

    /// Instruction length in words (1 or 2).
    pub const fn len(self) -> usize {
        if self.has_ext() {
            2
        } else {
            1
        }
    }
}

macro_rules! opcodes {
    ($( $(#[$m:meta])* $name:ident = $val:literal, $fmt:ident, $text:literal; )*) => {
        /// An opcode (the low byte of an instruction word).
        #[derive(Clone, Copy, PartialEq, Eq)]
        #[cfg_attr(test, derive(Debug))]
        #[repr(u8)]
        #[allow(missing_docs)]
        pub enum Op {
            $( $(#[$m])* $name = $val, )*
        }

        impl Op {
            /// Decodes an opcode byte; `None` for unassigned values.
            #[inline]
            pub const fn from_u8(b: u8) -> Option<Op> {
                match b {
                    $( $val => Some(Op::$name), )*
                    _ => None,
                }
            }

            /// The operand format.
            pub const fn format(self) -> Format {
                match self {
                    $( Op::$name => Format::$fmt, )*
                }
            }

            /// The mnemonic used by the disassembler and the ADR table.
            pub const fn name(self) -> &'static str {
                match self {
                    $( Op::$name => $text, )*
                }
            }

            /// Every opcode, in declaration order.
            pub const ALL: &'static [Op] = &[ $( Op::$name, )* ];
        }
    };
}

opcodes! {
    // ---- moves and constants ----
    /// No operation.
    Nop = 0, None, "NOP";
    /// `R[A] = R[B]`
    Move = 1, RR, "MOVE";
    /// `R[A] = K[Bx]` (image-relative references are made absolute).
    LoadK = 2, RK, "LOADK";
    /// `R[A] = sBx` (small Int).
    LoadI = 3, RsI, "LOADI";
    /// `R[A] = Nil`
    LoadNil = 4, R, "LOADNIL";
    /// `R[A] = B != 0` (Bool).
    LoadBool = 5, RI, "LOADBOOL";
    /// `R[A] = EMPTY` (the internal "no value" sentinel).
    LoadEmpty = 6, R, "LOADEMPTY";

    // ---- variables ----
    /// `R[A] = G[Bx]`
    GetGlobal = 7, RG, "GETGLOBAL";
    /// `G[Bx] = R[A]`
    SetGlobal = 8, RG, "SETGLOBAL";
    /// `R[A] = upvalue[B]`
    GetUpval = 9, RU, "GETUPVAL";
    /// `R[A] = upvalue[B].box`
    GetUpBox = 10, RU, "GETUPBOX";
    /// `upvalue[B].box = R[A]`
    SetUpBox = 11, RU, "SETUPBOX";
    /// `R[A] = Box(R[B])` (a new Scalar container).
    NewBox = 12, RR, "NEWBOX";
    /// `R[A] = R[B].box`
    GetBox = 13, RR, "GETBOX";
    /// `R[A].box = R[B]`
    SetBox = 14, RR, "SETBOX";
    /// `R[A] = state[B]` (EMPTY until first set).
    GetState = 15, RS, "GETSTATE";
    /// `state[B] = R[A]`
    SetState = 16, RS, "SETSTATE";
    /// `R[A] = closure of code K[Bx]` capturing per its upvalue descriptors.
    Closure = 17, RKCode, "CLOSURE";

    // ---- binary operators: R[A] = R[B] op R[C] ----
    Add = 20, RRR, "ADD";
    Sub = 21, RRR, "SUB";
    Mul = 22, RRR, "MUL";
    Div = 23, RRR, "DIV";
    IntDiv = 24, RRR, "IDIV";
    Mod = 25, RRR, "MOD";
    IntMod = 26, RRR, "IMOD";
    Pow = 27, RRR, "POW";
    Concat = 28, RRR, "CONCAT";
    Repeat = 29, RRR, "REPEAT";
    Gcd = 30, RRR, "GCD";
    Lcm = 31, RRR, "LCM";
    BitAnd = 32, RRR, "BAND";
    BitOr = 33, RRR, "BOR";
    BitXor = 34, RRR, "BXOR";
    Shl = 35, RRR, "SHL";
    Shr = 36, RRR, "SHR";
    Divisible = 37, RRR, "DIVISIBLE";
    Min = 38, RRR, "MIN";
    Max = 39, RRR, "MAX";

    // ---- comparisons: R[A] = Bool (or Order) ----
    NumEq = 40, RRR, "NUMEQ";
    NumNe = 41, RRR, "NUMNE";
    NumLt = 42, RRR, "NUMLT";
    NumLe = 43, RRR, "NUMLE";
    NumGt = 44, RRR, "NUMGT";
    NumGe = 45, RRR, "NUMGE";
    StrEq = 46, RRR, "STREQ";
    StrNe = 47, RRR, "STRNE";
    StrLt = 48, RRR, "STRLT";
    StrLe = 49, RRR, "STRLE";
    StrGt = 50, RRR, "STRGT";
    StrGe = 51, RRR, "STRGE";
    /// `cmp` (Order).
    Cmp = 52, RRR, "CMP";
    /// `<=>` (Order).
    NumCmp = 53, RRR, "NUMCMP";
    /// `leg` (Order).
    Leg = 54, RRR, "LEG";
    Eqv = 55, RRR, "EQV";
    /// `===`
    Ident = 56, RRR, "IDENT";
    /// Smartmatch `R[B] ~~ R[C]`; may call R[C] when it is code. The
    /// result may be any value: compilers follow it with `TOBOOL`.
    Smatch = 57, RRR, "SMATCH";
    Before = 58, RRR, "BEFORE";
    After = 59, RRR, "AFTER";

    // ---- unary operators: R[A] = op R[B] ----
    Neg = 60, RR, "NEG";
    Not = 61, RR, "NOT";
    /// Numeric coercion (prefix `+`).
    ToNum = 62, RR, "TONUM";
    /// String coercion (prefix `~`, interpolation); may call a user `Str`.
    ToStr = 63, RR, "TOSTR";
    /// Boolean coercion (prefix `?`).
    ToBool = 64, RR, "TOBOOL";
    BitNot = 65, RR, "BITNOT";
    /// Successor (`++`).
    Succ = 66, RR, "SUCC";
    /// Predecessor (`--`).
    Pred = 67, RR, "PRED";
    /// `R[A] = R[B].defined`
    Defined = 68, RR, "DEFINED";
    /// Itemize (`$(...)`): set the I flag on container references.
    Item = 69, RR, "ITEM";
    /// List context (`@(...)`): clear the I flag, wrap non-lists.
    Decont = 70, RR, "DECONT";
    /// `R[A] = Slip(R[B])` (prefix `|`).
    Slip = 71, RR, "SLIP";

    // ---- operators with an immediate: R[A] = R[B] op sC ----
    /// `R[A] = R[B] + sC`
    AddI = 18, RRs8, "ADDI";
    /// `R[A] = R[B] == sC`
    NumEqI = 72, RRs8, "EQI";
    /// `R[A] = R[B] != sC`
    NumNeI = 73, RRs8, "NEI";
    /// `R[A] = R[B] < sC`
    NumLtI = 74, RRs8, "LTI";
    /// `R[A] = R[B] <= sC`
    NumLeI = 82, RRs8, "LEI";
    /// `R[A] = R[B] > sC`
    NumGtI = 83, RRs8, "GTI";
    /// `R[A] = R[B] >= sC`
    NumGeI = 84, RRs8, "GEI";

    // ---- jumps ----
    Jmp = 75, J, "JMP";
    /// Jump if `R[A]` is true.
    JmpTrue = 76, RJ, "JT";
    /// Jump if `R[A]` is false.
    JmpFalse = 77, RJ, "JF";
    /// Jump if `R[A]` is defined.
    JmpDef = 78, RJ, "JDEF";
    /// Jump if `R[A]` is undefined.
    JmpNotDef = 79, RJ, "JNDEF";
    /// Jump if `R[A]` is EMPTY.
    JmpEmpty = 80, RJ, "JEMPTY";
    /// Jump if `R[A]` is not EMPTY.
    JmpNotEmpty = 81, RJ, "JNEMPTY";

    // ---- calls ----
    /// Call `R[A]` with B positional arguments `R[A+1..]` and C named
    /// arguments (name, value register pairs after them); result in `R[A]`.
    Call = 85, Call, "CALL";
    /// Method call on invocant `R[A]`, method name `K[Kx]`, cache slot
    /// `Cx`; arguments as for CALL; result in `R[A]`.
    CallMethod = 86, CallExt, "CALLM";
    /// Call `R[A]` with the positional list `R[B]` and named hash
    /// `R[B+1]` (or EMPTY); result in `R[A]`.
    CallFlat = 87, RRPair, "CALLV";
    /// Method call: invocant `R[A]`, positional list `R[B]`, named hash
    /// `R[B+1]`; name and cache slot in the extension word.
    CallMethodFlat = 88, RRPairExt, "CALLMV";
    /// Return `R[A]`.
    Ret = 89, R, "RET";
    /// Throw the exception (or die with the value) in `R[A]`.
    Throw = 90, R, "THROW";
    /// Sink `R[A]`: throws an unhandled Failure.
    Sink = 91, R, "SINK";

    // ---- argument binding (prologue of routines with complex signatures) ----
    /// `R[A] = positional argument B`, or EMPTY when absent.
    ArgPos = 95, RI, "ARGPOS";
    /// `R[A] = named argument K[Bx]`, or EMPTY when absent.
    ArgNamed = 96, RKStr, "ARGNAMED";
    /// `R[A] = Array of the positional arguments from index B` (flattened).
    ArgSlurpy = 97, RI, "ARGSLURPY";
    /// `R[A] = Hash of the named arguments not bound by ARGNAMED`.
    ArgSlurpyHash = 98, R, "ARGSLURPYHASH";
    /// Check the argument count: A ≤ positional count ≤ B (255 = no
    /// limit); C bit 0: unexpected named arguments are allowed.
    ArgCheck = 99, III, "ARGCHECK";
    /// `R[A] = List of the positional arguments from index B` (not
    /// flattened; `**@rest`).
    ArgRest = 101, RI, "ARGREST";
    /// Throw `X::TypeCheck::Binding` unless `R[A]` matches the type `R[B]`;
    /// the extension word names the parameter (`Kx`).
    TypeCheck = 100, RRName, "TYPECHECK";

    // ---- data ----
    /// `R[A] = Array of R[B..B+C]` (Slips flatten).
    NewArray = 105, RRange, "NEWARRAY";
    /// `R[A] = List of R[B..B+C]` (Slips flatten).
    NewList = 106, RRange, "NEWLIST";
    /// `R[A] = Hash of R[B..B+C]` (pairs, or keys and values alternating).
    NewHash = 107, RRange, "NEWHASH";
    /// `R[A] = R[B] => R[C]`
    NewPair = 108, RRR, "NEWPAIR";
    /// `R[A] = R[B] .. R[C]`
    Range = 109, RRR, "RANGE";
    /// `R[A] = R[B] ^.. R[C]`
    RangeExMin = 110, RRR, "RANGEXL";
    /// `R[A] = R[B] ..^ R[C]`
    RangeExMax = 111, RRR, "RANGEXR";
    /// `R[A] = R[B] ^..^ R[C]`
    RangeExBoth = 112, RRR, "RANGEXB";
    /// `R[A] = R[B][R[C]]` (slices for list indices).
    Index = 113, RRR, "INDEX";
    /// `R[A][R[B]] = R[C]`
    SetIndex = 114, RRR, "SETINDEX";
    /// `R[A] = R[B]{R[C]}`
    Key = 115, RRR, "KEY";
    /// `R[A]{R[B]} = R[C]`
    SetKey = 116, RRR, "SETKEY";
    /// Autovivifying element fetch: `R[A] = R[B][R[C]]` (ext bit 0 clear)
    /// or `R[B]{R[C]}` (bit 0 set); an undefined element is replaced by
    /// a new Array (ext bit 1 clear) or Hash (bit 1 set) first.
    Viv = 117, RRRExtI, "VIV";
    /// List assignment into the Array or Hash `R[A]` from `R[B]`.
    Store = 118, RR, "STORE";
    /// `R[A] = iterator over R[B]`
    Iter = 119, RR, "ITER";
    /// `R[A] = next value of iterator R[B]`, or EMPTY when exhausted.
    Next = 120, RR, "NEXT";
    /// `R[A] = attribute K[Kx] of object R[B]` (cache slot Cx).
    GetAttr = 121, RRExt, "GETATTR";
    /// `attribute K[Kx] of object R[A] = R[B]` (cache slot Cx).
    SetAttr = 122, RRExt, "SETATTR";

    // ---- assignment (format 1.1) ----
    /// Scalar assignment: `R[A] = R[B]` itemized; Nil becomes `Any` (a
    /// container assigned Nil holds its default).
    ItemAssign = 123, RR, "ITEMASSIGN";
    /// Typed scalar assignment check on `R[A]` (before ITEMASSIGN): `Nil`
    /// becomes the declared type object `R[B]`; any other value must match
    /// it, else `X::TypeCheck::Assignment` naming the variable `K[Kx]`.
    TypeAssign = 124, RRName, "TYPEASSIGN";
    /// Prologue of an `is rw` parameter in `R[A]`: it must hold a Scalar
    /// container (the caller passes the box of a variable), else
    /// "expected a writable container" naming the parameter `K[Kx]` (B = A).
    RwParam = 125, RRName, "RWPARAM";

    // ---- native types and MMIO (format 1.2, ADR 0011) ----
    /// Store coercion into a native container of type `B` ([`native`]):
    /// `R[A]` is replaced, in place, by the value the container holds
    /// (integers wrap to the width, `num32` rounds through `f32`);
    /// anything that cannot be stored throws `X::TypeCheck::Assignment`
    /// naming the container `K[Kx]`. `R[A]` must be a temporary.
    NCoerce = 126, RIName, "NCOERCE";
    /// `R[A]` = one 32-bit read of the register at offset `Cx` of the MMIO
    /// type object or instance `R[B]` (`K[Kx]` names it); C bit 0
    /// ([`MMIO_SIGNED`]) sign-extends (`int32`).
    MmioRead = 127, Mmio, "MMIOREAD";
    /// One 32-bit write of `R[B]`, coerced as a `uint32` store, to the
    /// register at offset `Cx` of the MMIO type object or instance `R[A]`;
    /// `R[B]` is replaced by the value written (as `int32` when C bit 0
    /// is set). `R[B]` must be a temporary.
    MmioWrite = 128, Mmio, "MMIOWRITE";
}

/// What an instruction allocates on the GC heap (ADR 0015 D6): the
/// column `microraku --print-allocs` reports. The classes are for the path
/// that does not throw (an exception is always an allocation).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Allocates {
    /// Allocates nothing for the operand types `vm-core`'s opcode test
    /// enumerates (Int, Num, Str, Bool, containers it reads). Some can call
    /// user code (`TOBOOL`, `SMATCH`, `EQV` on objects), which is a call.
    Never,
    /// A call: allocates a FRAME (freed on return unless kept by a
    /// closure or a coroutine), which, like any allocation, can start a
    /// collection; a native callee may allocate more.
    Frame,
    /// Depends on the operands: arithmetic that boxes a Num or an Int
    /// beyond 31 bits, coercions to Str, slices, growth of a container.
    Maybe,
    /// Allocates every time: new containers, closures, strings.
    Always,
}

impl Allocates {
    /// The report's wording.
    pub const fn name(self) -> &'static str {
        match self {
            Allocates::Never => "never",
            Allocates::Frame => "frame",
            Allocates::Maybe => "maybe",
            Allocates::Always => "always",
        }
    }
}

impl Op {
    /// The allocation class of the opcode (ADR 0015 D6).
    pub const fn allocates(self) -> Allocates {
        use Allocates::*;
        match self {
            Op::Nop
            | Op::Move
            | Op::LoadK
            | Op::LoadI
            | Op::LoadNil
            | Op::LoadBool
            | Op::LoadEmpty => Never,
            Op::GetGlobal | Op::SetGlobal | Op::GetUpval | Op::GetUpBox | Op::SetUpBox => Never,
            Op::NewBox => Always,
            Op::GetBox | Op::SetBox | Op::GetState | Op::SetState => Never,
            Op::Closure => Always,
            Op::Add | Op::Sub | Op::Mul | Op::Div | Op::IntDiv | Op::Mod | Op::IntMod | Op::Pow => {
                Maybe
            }
            Op::Concat | Op::Repeat => Always,
            Op::Gcd | Op::Lcm => Maybe,
            Op::BitAnd | Op::BitOr | Op::BitXor | Op::Shl | Op::Shr => Maybe,
            Op::Divisible => Maybe,
            Op::Min | Op::Max => Never,
            Op::NumEq | Op::NumNe | Op::NumLt | Op::NumLe | Op::NumGt | Op::NumGe => Never,
            Op::StrEq | Op::StrNe | Op::StrLt | Op::StrLe | Op::StrGt | Op::StrGe => Never,
            Op::Cmp | Op::NumCmp | Op::Leg | Op::Eqv | Op::Ident | Op::Smatch => Never,
            Op::Before | Op::After => Never,
            Op::Neg => Maybe,
            Op::Not => Never,
            Op::ToNum | Op::ToStr => Maybe,
            Op::ToBool => Never,
            Op::BitNot | Op::Succ | Op::Pred => Maybe,
            Op::Defined | Op::Item => Never,
            Op::Decont => Maybe,
            Op::Slip => Always,
            Op::AddI => Maybe,
            Op::NumEqI | Op::NumNeI | Op::NumLtI | Op::NumLeI | Op::NumGtI | Op::NumGeI => Never,
            Op::Jmp
            | Op::JmpTrue
            | Op::JmpFalse
            | Op::JmpDef
            | Op::JmpNotDef
            | Op::JmpEmpty
            | Op::JmpNotEmpty => Never,
            Op::Call | Op::CallMethod | Op::CallFlat | Op::CallMethodFlat => Frame,
            Op::Ret => Never,
            Op::Throw | Op::Sink => Maybe,
            Op::ArgPos | Op::ArgNamed | Op::ArgCheck | Op::TypeCheck => Never,
            Op::ArgSlurpy | Op::ArgSlurpyHash | Op::ArgRest => Always,
            Op::NewArray | Op::NewList | Op::NewHash | Op::NewPair => Always,
            Op::Range | Op::RangeExMin | Op::RangeExMax | Op::RangeExBoth => Always,
            Op::Index | Op::SetIndex | Op::Key | Op::SetKey | Op::Viv | Op::Store => Maybe,
            Op::Iter => Always,
            Op::Next => Maybe,
            Op::GetAttr | Op::SetAttr => Never,
            Op::ItemAssign | Op::TypeAssign | Op::RwParam => Never,
            Op::NCoerce | Op::MmioRead | Op::MmioWrite => Maybe,
        }
    }
}

/// `MMIOREAD`/`MMIOWRITE` flag: the register is an `int32` view.
pub const MMIO_SIGNED: u8 = 1;

/// Native type codes of `NCOERCE` (ADR 0011).
pub mod native {
    #![allow(missing_docs)]
    pub const INT8: u8 = 1;
    pub const INT16: u8 = 2;
    pub const INT32: u8 = 3;
    pub const INT64: u8 = 4;
    pub const UINT8: u8 = 5;
    pub const UINT16: u8 = 6;
    pub const UINT32: u8 = 7;
    pub const NUM32: u8 = 8;
    pub const NUM64: u8 = 9;
    /// The largest valid code.
    pub const MAX: u8 = NUM64;

    /// The code of a native type name (`int` is `int64`, `byte` is
    /// `uint8`, `num` is `num64`). `None` for other names, including the
    /// natives outside the profile (`uint64`, `uint`, `atomicint`, `str`).
    pub fn from_name(name: &str) -> Option<u8> {
        Some(match name {
            "int8" => INT8,
            "int16" => INT16,
            "int32" => INT32,
            "int64" | "int" => INT64,
            "uint8" | "byte" => UINT8,
            "uint16" => UINT16,
            "uint32" => UINT32,
            "num32" => NUM32,
            "num64" | "num" => NUM64,
            _ => return None,
        })
    }

    /// The canonical name of a code.
    pub fn name(code: u8) -> &'static str {
        match code {
            INT8 => "int8",
            INT16 => "int16",
            INT32 => "int32",
            INT64 => "int64",
            UINT8 => "uint8",
            UINT16 => "uint16",
            UINT32 => "uint32",
            NUM32 => "num32",
            NUM64 => "num64",
            _ => "?",
        }
    }

    /// True for the num natives.
    pub fn is_num(code: u8) -> bool {
        code == NUM32 || code == NUM64
    }
}

/// Upvalue-descriptor bit: capture the parent's upvalue (not register).
pub const UPVAL_FROM_PARENT: u16 = 0x8000;

/// `ARGCHECK` C-operand bit: unexpected named arguments are allowed.
pub const ARGCHECK_ANY_NAMED: u8 = 1;
/// `ARGCHECK` B value meaning "no upper limit".
pub const ARGCHECK_UNLIMITED: u8 = 255;

/// `VIV` extension bit: subscript is associative (`{}`), else positional.
pub const VIV_ASSOC: u8 = 1;
/// `VIV` extension bit: vivify a Hash, else an Array.
pub const VIV_HASH: u8 = 2;

// ---------------------------------------------------------------------------
// Word encoding
// ---------------------------------------------------------------------------

/// Encodes an `ABC` instruction.
#[inline]
pub const fn abc(op: Op, a: u8, b: u8, c: u8) -> u32 {
    op as u32 | (a as u32) << 8 | (b as u32) << 16 | (c as u32) << 24
}

/// Encodes an `ABx` instruction (unsigned Bx).
#[inline]
pub const fn abx(op: Op, a: u8, bx: u16) -> u32 {
    op as u32 | (a as u32) << 8 | (bx as u32) << 16
}

/// Encodes an `AsBx` instruction (signed Bx).
#[inline]
pub const fn asbx(op: Op, a: u8, sbx: i16) -> u32 {
    abx(op, a, sbx as u16)
}

/// Encodes a `sAx` instruction (signed 24-bit).
#[inline]
pub const fn sax(op: Op, sax: i32) -> u32 {
    op as u32 | ((sax as u32) & 0x00FF_FFFF) << 8
}

/// Encodes an extension word.
#[inline]
pub const fn ext(kx: u16, cx: u16) -> u32 {
    kx as u32 | (cx as u32) << 16
}

/// The opcode byte.
#[inline(always)]
pub const fn op_byte(w: u32) -> u8 {
    w as u8
}

/// Operand A.
#[inline(always)]
pub const fn a(w: u32) -> usize {
    ((w >> 8) & 0xFF) as usize
}

/// Operand B.
#[inline(always)]
pub const fn b(w: u32) -> usize {
    ((w >> 16) & 0xFF) as usize
}

/// Operand C.
#[inline(always)]
pub const fn c(w: u32) -> usize {
    (w >> 24) as usize
}

/// Operand Bx (unsigned).
#[inline(always)]
pub const fn bx(w: u32) -> usize {
    (w >> 16) as usize
}

/// Operand sBx (signed).
#[inline(always)]
pub const fn sbx(w: u32) -> i32 {
    (w >> 16) as u16 as i16 as i32
}

/// Operand sAx (signed 24-bit).
#[inline(always)]
pub const fn sax_of(w: u32) -> i32 {
    (w as i32) >> 8
}

/// `Kx` of an extension word.
#[inline(always)]
pub const fn ext_k(w: u32) -> usize {
    (w & 0xFFFF) as usize
}

/// `Cx` of an extension word.
#[inline(always)]
pub const fn ext_c(w: u32) -> usize {
    (w >> 16) as usize
}

/// Range of a signed 16-bit jump.
pub const JUMP16_MIN: i32 = i16::MIN as i32;
/// Range of a signed 16-bit jump.
pub const JUMP16_MAX: i32 = i16::MAX as i32;
/// Range of a signed 24-bit jump.
pub const JUMP24_MIN: i32 = -(1 << 23);
/// Range of a signed 24-bit jump.
pub const JUMP24_MAX: i32 = (1 << 23) - 1;

/// Operand sC (signed 8-bit).
#[inline(always)]
pub const fn sc(w: u32) -> i32 {
    (w >> 24) as u8 as i8 as i32
}
