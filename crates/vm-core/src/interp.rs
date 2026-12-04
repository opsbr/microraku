//! The interpreter: heap frames, calls and returns, exceptions, and the
//! dispatch loop.
//!
//! **Frames** are heap objects (`kind::FRAME`), so Raku recursion grows the
//! heap, never the Rust stack:
//!
//! | Word | Field |
//! | --- | --- |
//! | 0 | callable (closure or image code reference); for a continuation frame a small Int naming the [`ContFn`](crate::ContFn) |
//! | 1 | caller frame (EMPTY for the outermost) |
//! | 2 | small Int: resume pc (bits 0–15) and the caller register receiving this frame's result (bits 16–23) |
//! | 3.. | registers |
//!
//! Header flags: [`FF_CONT`] (a continuation frame of a call request: `R0`
//! state, `R1` the result), [`FF_KEEP`] (do not free on return: something
//! else holds the frame) and [`FF_RETRY`] (the saved pc is an instruction to
//! retry, not the one after a call). A frame is freed as soon as it returns
//! or unwinds: closures capture values or boxes, never frames, and a
//! coroutine's frames belong to its own chain only (a suspended coroutine
//! holds its top frame; nothing else points into the chain), so eager
//! freeing stays valid with coroutines.
//!
//! **Coroutines** (`docs/adr/0008-coroutines-and-scheduler.md`,
//! [`crate::coro`]): the current chain is `vm.frame` and its coroutine
//! `vm.coro`. Switching is a matter of saving `vm.frame` in one coroutine
//! object and loading another's; the dispatch loop then simply continues
//! with the new chain. An operation that cannot complete yet
//! ([`Ctl::Reify`], [`Ctl::Block`]) is *retried* when its coroutine
//! continues: an instruction rewinds its pc ([`FF_RETRY`]), including a
//! call instruction whose native cannot complete (its arguments are still
//! in its registers); a native called from a call request is re-issued by
//! a "recall" continuation frame holding its arguments; a continuation
//! re-runs with its saved result. Resuming a chain delivers
//! [`RET_DISCARD`] (nothing) to its top frame.
//!
//! **Dispatch**: [`run_loop`] is `#[inline(always)]` so a port can
//! instantiate it inside its own RAM-placed function; per-opcode fast paths
//! are inline and slow paths are out-of-line functions.

use alloc::string::String;

use bytecode::image::code as cflags;
use bytecode::op::{self, Op, ARGCHECK_ANY_NAMED, ARGCHECK_UNLIMITED, VIV_ASSOC, VIV_HASH};
use bytecode::CodeView;
use gc::Ref;
use hal::Hal;

use crate::class::Bt;
use crate::coro;
use crate::native::{ArgSrc, Args, CallReq, Ctl};
use crate::object::{iter_mode, kind, LF_ARRAY};
use crate::ops::Arith;
use crate::value::{Value, SMALL_INT_MAX, SMALL_INT_MIN};
use crate::vm::{Vm, VmResult};

/// Frame word: callable.
pub const F_CALLABLE: usize = 0;
/// Frame word: caller.
pub const F_CALLER: usize = 1;
/// Frame word: pc and return register.
pub const F_META: usize = 2;
/// Frame word: first register.
pub const F_REGS: usize = 3;
/// Frame flag: continuation frame.
pub const FF_CONT: u8 = 1;
/// Frame flag: keep (do not free on return).
pub const FF_KEEP: u8 = 2;
/// Frame flag: the saved pc is an instruction to retry (it suspended),
/// so unwinding looks up handlers at that pc rather than the one before.
pub const FF_RETRY: u8 = 4;
/// "Return register" meaning: deliver nothing (resuming a suspended chain).
pub const RET_DISCARD: usize = 0xFF;

/// Outcome of [`Vm::run`].
pub enum Status {
    /// The started code returned this value.
    Done(Value),
    /// The step budget ran out; call `run` again to continue.
    Yielded,
    /// An exception was not caught (see [`Vm::last_error`]).
    Error(Value),
    /// Every coroutine is parked (sleeping, awaiting): nothing can run until
    /// a timer expires or an event arrives. The port calls
    /// `hal.wait_for_event(vm.next_deadline())` (no deadline: only an event
    /// can help; a virtual-time HAL that answers `Wake::Exhausted` means the
    /// program can never continue) and then `run` again.
    NeedsEvent,
}

struct Exec {
    fr: Ref,
    code: CodeView<'static>,
    img: usize,
    pc: usize,
}

enum Flow {
    Go,
    /// Continue, but return to the port first (a native wrote to stderr:
    /// the port drains both streams so they stay in program order).
    Yield,
    Done(Value),
    /// The current coroutine parked or ended: ask the scheduler.
    Idle,
}

#[inline(always)]
fn meta_pc(m: u32) -> usize {
    ((Value(m).as_int() as u32) & 0xFFFF) as usize
}

#[inline(always)]
fn meta_ret(m: u32) -> usize {
    (((Value(m).as_int() as u32) >> 16) & 0xFF) as usize
}

#[inline(always)]
fn make_meta(pc: usize, ret: usize) -> u32 {
    Value::int((pc as i32) | ((ret as i32) << 16)).0
}

impl Vm {
    // ---- public run API -----------------------------------------------------

    /// Prepares to run the main code of a loaded image.
    pub fn start_main(&mut self, img: usize) -> Result<(), String> {
        let main = self
            .image_main(img)
            .ok_or_else(|| String::from("image has no main code"))?;
        self.start_call(main, &[])
    }

    /// Prepares to call `callee` with positional `args` (the VM must be
    /// idle). Run it with [`Vm::run`]; the result comes back as
    /// [`Status::Done`].
    pub fn start_call(&mut self, callee: Value, args: &[Value]) -> Result<(), String> {
        if !self.frame.is_empty() || self.busy {
            return Err(String::from("VM is busy"));
        }
        self.coro = Value::EMPTY;
        self.root_coro = Value::EMPTY;
        self.last_error = Value::EMPTY;
        self.trace.clear();
        let base = self.req_roots.len();
        self.req_roots.push(callee);
        self.req_roots.extend_from_slice(args);
        let r = enter_frame(
            self,
            callee,
            ArgSrc::Roots {
                start: (base + 1) as u16,
                npos: args.len() as u8,
            },
            0,
        );
        self.req_roots.truncate(base);
        match r {
            Ok(()) => {
                self.busy = true;
                Ok(())
            }
            Err(Ctl::Throw(e)) => {
                let mut m = String::from("cannot start call: ");
                m.push_str(&self.builtin_message(e));
                Err(m)
            }
            Err(_) => Err(String::from("cannot start call")),
        }
    }

    /// Like [`Vm::start_call`] but calls method `name` on `inv` (a method
    /// written in Raku; natives are refused).
    pub fn start_method(&mut self, inv: Value, name: &str, args: &[Value]) -> Result<(), String> {
        let cls = self.class_of(inv);
        let m = self.find_method(cls, name.as_bytes()).ok_or_else(|| {
            let mut s = String::from("no method ");
            s.push_str(name);
            s
        })?;
        let mut all = alloc::vec![inv];
        all.extend_from_slice(args);
        if self.heap_kind(m) == kind::NATIVE {
            // Natives run inside the interpreter; there is no frame to start.
            return Err(String::from("method is a native; call it from Raku code"));
        }
        self.start_call(m, &all)
    }

    /// Runs up to `budget` instructions.
    pub fn run(&mut self, hal: &mut dyn Hal, budget: u32) -> Status {
        run_impl(self, hal, budget)
    }

    /// True when nothing is running (nor parked).
    pub fn is_idle(&self) -> bool {
        self.frame.is_empty() && !self.busy
    }

    /// The last uncaught exception.
    pub fn last_error(&self) -> Value {
        self.last_error
    }

    /// Abandons whatever is running, including every coroutine and timer
    /// (REPL error recovery).
    pub fn reset(&mut self) {
        self.frame = Value::EMPTY;
        self.req_roots.clear();
        self.reset_scheduler();
    }
}

/// The dispatch loop, generic over the port's HAL so a port can
/// instantiate it inside a RAM-placed function (`docs/design.md`,
/// "Interpreter placement").
#[inline(always)]
pub fn run_loop<H: Hal>(vm: &mut Vm, hal: &mut H, budget: u32) -> Status {
    run_impl(vm, hal, budget)
}

#[inline(always)]
fn load_exec(vm: &Vm) -> Option<Exec> {
    let fr = vm.frame.heap_ref();
    let callable = Value(vm.heap.word(fr, F_CALLABLE));
    let (img, code) = vm.code_view(callable)?;
    let pc = meta_pc(vm.heap.word(fr, F_META));
    Some(Exec { fr, code, img, pc })
}

#[inline(always)]
fn save_pc(vm: &mut Vm, ex: &Exec) {
    let m = vm.heap.word(ex.fr, F_META);
    vm.heap
        .set_reg(ex.fr, F_META, make_meta(ex.pc, meta_ret(m)));
}

macro_rules! opconsts {
    ($($name:ident = $op:ident),* $(,)?) => { $( const $name: u8 = Op::$op as u8; )* };
}

opconsts! {
    NOP = Nop, MOVE = Move, LOADK = LoadK, LOADI = LoadI, LOADNIL = LoadNil,
    LOADBOOL = LoadBool, LOADEMPTY = LoadEmpty, GETGLOBAL = GetGlobal, SETGLOBAL = SetGlobal,
    GETUPVAL = GetUpval, GETUPBOX = GetUpBox, SETUPBOX = SetUpBox, NEWBOX = NewBox,
    GETBOX = GetBox, SETBOX = SetBox, GETSTATE = GetState, SETSTATE = SetState, CLOSURE = Closure,
    ADD = Add, SUB = Sub, MUL = Mul, DIV = Div, IDIV = IntDiv, MOD = Mod, IMOD = IntMod, POW = Pow,
    CONCAT = Concat, REPEAT = Repeat, GCD = Gcd, LCM = Lcm, BAND = BitAnd, BOR = BitOr,
    BXOR = BitXor, SHL = Shl, SHR = Shr, DIVISIBLE = Divisible, MIN = Min, MAX = Max,
    NUMEQ = NumEq, NUMNE = NumNe, NUMLT = NumLt, NUMLE = NumLe, NUMGT = NumGt, NUMGE = NumGe,
    STREQ = StrEq, STRNE = StrNe, STRLT = StrLt, STRLE = StrLe, STRGT = StrGt, STRGE = StrGe,
    CMP = Cmp, NUMCMP = NumCmp, LEG = Leg, EQV = Eqv, IDENT = Ident, SMATCH = Smatch,
    BEFORE = Before, AFTER = After,
    NEG = Neg, NOT = Not, TONUM = ToNum, TOSTR = ToStr, TOBOOL = ToBool, BITNOT = BitNot,
    SUCC = Succ, PRED = Pred, DEFINED = Defined, ITEM = Item, DECONT = Decont, SLIP = Slip,
    ADDI = AddI, EQI = NumEqI, NEI = NumNeI, LTI = NumLtI, LEI = NumLeI, GTI = NumGtI, GEI = NumGeI,
    JMP = Jmp, JT = JmpTrue, JF = JmpFalse, JDEF = JmpDef, JNDEF = JmpNotDef,
    JEMPTY = JmpEmpty, JNEMPTY = JmpNotEmpty,
    CALL = Call, CALLM = CallMethod, CALLV = CallFlat, CALLMV = CallMethodFlat, RET = Ret,
    THROW = Throw, SINK = Sink,
    ARGPOS = ArgPos, ARGNAMED = ArgNamed, ARGSLURPY = ArgSlurpy, ARGREST = ArgRest, ARGSLURPYHASH = ArgSlurpyHash,
    ARGCHECK = ArgCheck, TYPECHECK = TypeCheck,
    NEWARRAY = NewArray, NEWLIST = NewList, NEWHASH = NewHash, NEWPAIR = NewPair,
    RANGE = Range, RANGEXL = RangeExMin, RANGEXR = RangeExMax, RANGEXB = RangeExBoth,
    INDEX = Index, SETINDEX = SetIndex, KEY = Key, SETKEY = SetKey, VIV = Viv, STORE = Store,
    ITER = Iter, NEXT = Next, GETATTR = GetAttr, SETATTR = SetAttr,
    ITEMASSIGN = ItemAssign, TYPEASSIGN = TypeAssign, RWPARAM = RwParam,
    NCOERCE = NCoerce, MMIOREAD = MmioRead, MMIOWRITE = MmioWrite,
}

#[inline(always)]
fn run_impl(vm: &mut Vm, hal: &mut dyn Hal, budget: u32) -> Status {
    vm.root_base = vm.heap.save();
    let mut ex = match reenter(vm, hal, None) {
        Ok(e) => e,
        Err(st) => return st,
    };
    let mut budget = budget;
    macro_rules! r {
        ($i:expr) => {
            Value(vm.heap.word(ex.fr, F_REGS + $i))
        };
    }
    macro_rules! set {
        ($i:expr, $v:expr) => {{
            let v__: Value = $v;
            vm.heap.set_reg(ex.fr, F_REGS + $i, v__.0)
        }};
    }
    macro_rules! reload {
        ($flow:expr) => {
            match $flow {
                // The frame state is saved; the next slice resumes it.
                Flow::Yield => return Status::Yielded,
                Flow::Go => match load_exec(vm) {
                    Some(e) => {
                        ex = e;
                        Ok(())
                    }
                    None => return internal_error(vm),
                },
                Flow::Done(v) => return Status::Done(v),
                Flow::Idle => match reenter(vm, hal, None) {
                    Ok(e) => {
                        ex = e;
                        Ok(())
                    }
                    Err(st) => return st,
                },
            }
        };
    }
    loop {
        if budget == 0 {
            save_pc(vm, &ex);
            return Status::Yielded;
        }
        budget -= 1;
        let ipc = ex.pc;
        let w = ex.code.insn(ipc);
        ex.pc += 1;
        let a = op::a(w);
        let res: VmResult<()> = match op::op_byte(w) {
            NOP => Ok(()),
            MOVE => {
                set!(a, r!(op::b(w)));
                Ok(())
            }
            LOADK => {
                let k = vm.images[ex.img].view.constant(op::bx(w));
                set!(a, vm.rebase(ex.img, k));
                Ok(())
            }
            LOADI => {
                set!(a, Value::int(op::sbx(w)));
                Ok(())
            }
            LOADNIL => {
                set!(a, Value::NIL);
                Ok(())
            }
            LOADBOOL => {
                set!(a, Value::bool(op::b(w) != 0));
                Ok(())
            }
            LOADEMPTY => {
                set!(a, Value::EMPTY);
                Ok(())
            }
            GETGLOBAL => {
                let slot = vm.images[ex.img].link[op::bx(w)] as usize;
                set!(a, vm.globals[slot]);
                Ok(())
            }
            SETGLOBAL => {
                let slot = vm.images[ex.img].link[op::bx(w)] as usize;
                vm.globals[slot] = r!(a);
                Ok(())
            }
            GETUPVAL | GETUPBOX | SETUPBOX | GETSTATE | SETSTATE => {
                upval_op(vm, ex.fr, &ex.code, op::op_byte(w), a, op::b(w))
            }
            NEWBOX => {
                let v = r!(op::b(w));
                vm.new_box(v).map(|bx| set!(a, bx))
            }
            GETBOX => {
                let bx = r!(op::b(w));
                if vm.heap_kind(bx) == kind::BOX {
                    set!(a, vm.field(bx, 0));
                    Ok(())
                } else {
                    Err(vm.die_str("internal error: not a container"))
                }
            }
            SETBOX => {
                let bx = r!(a);
                if vm.heap_kind(bx) == kind::BOX {
                    let v = r!(op::b(w));
                    vm.set_field(bx, 0, v);
                    Ok(())
                } else {
                    Err(vm.die_str("internal error: not a container"))
                }
            }
            CLOSURE => {
                let k = vm.images[ex.img].view.constant(op::bx(w));
                let code = vm.rebase(ex.img, k);
                make_closure(vm, ex.fr, code).map(|c| set!(a, c))
            }
            ADD => {
                let (x, y) = (r!(op::b(w)), r!(op::c(w)));
                if x.is_small_int() && y.is_small_int() {
                    match Value::try_int(x.as_int() as i64 + y.as_int() as i64) {
                        Some(v) => {
                            set!(a, v);
                            Ok(())
                        }
                        None => vm.arith(Arith::Add, x, y).map(|v| set!(a, v)),
                    }
                } else {
                    vm.arith(Arith::Add, x, y).map(|v| set!(a, v))
                }
            }
            SUB => {
                let (x, y) = (r!(op::b(w)), r!(op::c(w)));
                if x.is_small_int() && y.is_small_int() {
                    match Value::try_int(x.as_int() as i64 - y.as_int() as i64) {
                        Some(v) => {
                            set!(a, v);
                            Ok(())
                        }
                        None => vm.arith(Arith::Sub, x, y).map(|v| set!(a, v)),
                    }
                } else {
                    vm.arith(Arith::Sub, x, y).map(|v| set!(a, v))
                }
            }
            ADDI => {
                let x = r!(op::b(w));
                let c = op::sc(w);
                if x.is_small_int() {
                    match Value::try_int(x.as_int() as i64 + c as i64) {
                        Some(v) => {
                            set!(a, v);
                            Ok(())
                        }
                        None => vm.arith(Arith::Add, x, Value::int(c)).map(|v| set!(a, v)),
                    }
                } else {
                    vm.arith(Arith::Add, x, Value::int(c)).map(|v| set!(a, v))
                }
            }
            EQI | NEI | LTI | LEI | GTI | GEI => {
                let x = r!(op::b(w));
                let y = Value::int(op::sc(w));
                let o = if x.is_small_int() {
                    Ok(Some(x.as_int().cmp(&y.as_int())))
                } else {
                    vm.num_cmp(x, y)
                };
                o.map(|o| {
                    use core::cmp::Ordering::*;
                    let t = match (op::op_byte(w), o) {
                        (EQI, Some(Equal)) => true,
                        (NEI, Some(Less | Greater)) | (NEI, None) => true,
                        (LTI, Some(Less)) => true,
                        (LEI, Some(Less | Equal)) => true,
                        (GTI, Some(Greater)) => true,
                        (GEI, Some(Greater | Equal)) => true,
                        _ => false,
                    };
                    set!(a, Value::bool(t))
                })
            }
            MUL | DIV | IDIV | MOD | IMOD | POW | GCD | LCM | BAND | BOR | BXOR | SHL | SHR => {
                let opk = match op::op_byte(w) {
                    MUL => Arith::Mul,
                    DIV => Arith::Div,
                    IDIV => Arith::IntDiv,
                    MOD => Arith::Mod,
                    IMOD => Arith::IntMod,
                    POW => Arith::Pow,
                    GCD => Arith::Gcd,
                    LCM => Arith::Lcm,
                    BAND => Arith::BitAnd,
                    BOR => Arith::BitOr,
                    BXOR => Arith::BitXor,
                    SHL => Arith::Shl,
                    _ => Arith::Shr,
                };
                let (x, y) = (r!(op::b(w)), r!(op::c(w)));
                vm.arith(opk, x, y).map(|v| set!(a, v))
            }
            CONCAT => {
                let (x, y) = (r!(op::b(w)), r!(op::c(w)));
                concat_op(vm, x, y).map(|v| set!(a, v))
            }
            REPEAT => {
                let (x, y) = (r!(op::b(w)), r!(op::c(w)));
                vm.repeat(x, y).map(|v| set!(a, v))
            }
            DIVISIBLE => {
                let (x, y) = (r!(op::b(w)), r!(op::c(w)));
                vm.divisible(x, y).map(|v| set!(a, v))
            }
            MIN | MAX => {
                let (x, y) = (r!(op::b(w)), r!(op::c(w)));
                vm.smart_cmp(x, y).map(|o| {
                    let pick_x = if op::op_byte(w) == MIN {
                        o != core::cmp::Ordering::Greater
                    } else {
                        o != core::cmp::Ordering::Less
                    };
                    set!(a, if pick_x { x } else { y })
                })
            }
            NUMEQ | NUMNE | NUMLT | NUMLE | NUMGT | NUMGE => {
                let (x, y) = (r!(op::b(w)), r!(op::c(w)));
                let o = if x.is_small_int() && y.is_small_int() {
                    Ok(Some(x.as_int().cmp(&y.as_int())))
                } else {
                    vm.num_cmp(x, y)
                };
                o.map(|o| {
                    use core::cmp::Ordering::*;
                    let t = match (op::op_byte(w), o) {
                        (NUMEQ, Some(Equal)) => true,
                        (NUMNE, Some(Less | Greater)) | (NUMNE, None) => true,
                        (NUMLT, Some(Less)) => true,
                        (NUMLE, Some(Less | Equal)) => true,
                        (NUMGT, Some(Greater)) => true,
                        (NUMGE, Some(Greater | Equal)) => true,
                        _ => false,
                    };
                    set!(a, Value::bool(t))
                })
            }
            STREQ | STRNE | STRLT | STRLE | STRGT | STRGE => {
                let (x, y) = (r!(op::b(w)), r!(op::c(w)));
                vm.str_cmp(x, y).map(|o| {
                    use core::cmp::Ordering::*;
                    let t = match op::op_byte(w) {
                        STREQ => o == Equal,
                        STRNE => o != Equal,
                        STRLT => o == Less,
                        STRLE => o != Greater,
                        STRGT => o == Greater,
                        _ => o != Less,
                    };
                    set!(a, Value::bool(t))
                })
            }
            CMP | BEFORE | AFTER => {
                let (x, y) = (r!(op::b(w)), r!(op::c(w)));
                vm.smart_cmp(x, y).map(|o| {
                    let v = match op::op_byte(w) {
                        CMP => vm.order(o),
                        BEFORE => Value::bool(o == core::cmp::Ordering::Less),
                        _ => Value::bool(o == core::cmp::Ordering::Greater),
                    };
                    set!(a, v)
                })
            }
            NUMCMP => {
                let (x, y) = (r!(op::b(w)), r!(op::c(w)));
                vm.num_cmp(x, y)
                    .map(|o| set!(a, vm.order(o.unwrap_or(core::cmp::Ordering::Equal))))
            }
            LEG => {
                let (x, y) = (r!(op::b(w)), r!(op::c(w)));
                vm.str_cmp(x, y).map(|o| set!(a, vm.order(o)))
            }
            EQV => {
                let (x, y) = (r!(op::b(w)), r!(op::c(w)));
                vm.eqv(x, y).map(|t| set!(a, Value::bool(t)))
            }
            IDENT => {
                let (x, y) = (r!(op::b(w)), r!(op::c(w)));
                let t = vm.identical(x, y);
                set!(a, Value::bool(t));
                Ok(())
            }
            SMATCH => {
                let (x, y) = (r!(op::b(w)), r!(op::c(w)));
                if is_callable(vm, y) {
                    save_pc(vm, &ex);
                    let src = ArgSrc::Regs {
                        frame: ex.fr,
                        base: op::b(w) as u16,
                        npos: 1,
                        nnamed: 0,
                    };
                    match call_value(vm, hal, y, src, a, true) {
                        Ok(f) => reload!(f),
                        Err(e) => Err(e),
                    }
                } else {
                    smartmatch(vm, x, y).map(|v| set!(a, v))
                }
            }
            NEG => {
                let x = r!(op::b(w));
                if x.is_small_int() && x.as_int() != i32::MIN >> 1 {
                    set!(a, Value::int(-x.as_int()));
                    Ok(())
                } else {
                    vm.negate(x).map(|v| set!(a, v))
                }
            }
            NOT => {
                let x = r!(op::b(w));
                vm.truthy_checked(x).map(|t| set!(a, Value::bool(!t)))
            }
            TOBOOL => {
                let x = r!(op::b(w));
                vm.truthy_checked(x).map(|t| set!(a, Value::bool(t)))
            }
            TONUM => {
                let x = r!(op::b(w));
                vm.numify(x).map(|v| set!(a, v))
            }
            TOSTR => {
                let x = r!(op::b(w));
                if vm.is_str(x) {
                    set!(a, x);
                    Ok(())
                } else {
                    to_str_or_call(vm, x).map(|v| set!(a, v))
                }
            }
            BITNOT => {
                let x = r!(op::b(w));
                if x.is_small_int() {
                    // !i of a small Int is a small Int.
                    set!(a, Value::int(!x.as_int()));
                    Ok(())
                } else {
                    match vm.to_numeric(x) {
                        Ok(crate::ops::Numeric::I(i)) => vm.int_result(!i).map(|v| set!(a, v)),
                        Ok(crate::ops::Numeric::F(f)) => match vm.f64_to_i64(f) {
                            Ok(i) => vm.int_result(!i).map(|v| set!(a, v)),
                            Err(e) => Err(e),
                        },
                        Err(e) => Err(e),
                    }
                }
            }
            SUCC => {
                let x = r!(op::b(w));
                if x.is_small_int() && (x.as_int() as i64) < crate::value::SMALL_INT_MAX {
                    set!(a, Value::int(x.as_int() + 1));
                    Ok(())
                } else {
                    vm.succ(x).map(|v| set!(a, v))
                }
            }
            PRED => {
                let x = r!(op::b(w));
                if x.is_small_int() && (x.as_int() as i64) > crate::value::SMALL_INT_MIN {
                    set!(a, Value::int(x.as_int() - 1));
                    Ok(())
                } else {
                    vm.pred(x).map(|v| set!(a, v))
                }
            }
            DEFINED => {
                let x = r!(op::b(w));
                let d = vm.defined(x);
                set!(a, Value::bool(d));
                Ok(())
            }
            ITEM => {
                set!(a, r!(op::b(w)).itemized());
                Ok(())
            }
            ITEMASSIGN => {
                let v = r!(op::b(w));
                let v = if v == Value::NIL {
                    vm.type_object(Bt::Any)
                } else {
                    v.itemized()
                };
                set!(a, v);
                Ok(())
            }
            TYPEASSIGN => {
                let e = ex.code.insn(ex.pc);
                ex.pc += 1;
                type_assign(vm, &ex, w, e)
            }
            RWPARAM => {
                let e = ex.code.insn(ex.pc);
                ex.pc += 1;
                rw_param_check(vm, &ex, a, e)
            }
            NCOERCE => {
                let e = ex.code.insn(ex.pc);
                ex.pc += 1;
                let x = r!(a);
                // Fast path: a small Int whose wrapped value is small too
                // (every 8- and 16-bit result).
                let code = op::b(w) as u8;
                let fast = if x.is_small_int() && !bytecode::op::native::is_num(code) {
                    let i = x.as_int() as i64;
                    let wi = crate::mmio::wrap_int(code, i);
                    if wi == i {
                        Some(x)
                    } else {
                        Value::try_int(wi)
                    }
                } else {
                    None
                };
                match fast {
                    Some(v) => {
                        set!(a, v);
                        Ok(())
                    }
                    None => ncoerce(vm, &ex, w, e),
                }
            }
            MMIOREAD | MMIOWRITE => {
                let e = ex.code.insn(ex.pc);
                ex.pc += 1;
                mmio_op(vm, hal, &ex, w, e)
            }
            DECONT => {
                let x = r!(op::b(w));
                list_context(vm, x).map(|v| set!(a, v))
            }
            SLIP => {
                let x = r!(op::b(w));
                make_slip(vm, x).map(|v| set!(a, v))
            }
            JMP => {
                ex.pc = (ex.pc as i32 + op::sax_of(w)) as usize;
                Ok(())
            }
            JT | JF => {
                let x = r!(a);
                let t = if x == Value::TRUE {
                    Ok(true)
                } else if x == Value::FALSE {
                    Ok(false)
                } else {
                    vm.truthy_checked(x)
                };
                t.map(|t| {
                    if t == (op::op_byte(w) == JT) {
                        ex.pc = (ex.pc as i32 + op::sbx(w)) as usize;
                    }
                })
            }
            JDEF | JNDEF => {
                let x = r!(a);
                let d = vm.defined(x);
                if d == (op::op_byte(w) == JDEF) {
                    ex.pc = (ex.pc as i32 + op::sbx(w)) as usize;
                }
                Ok(())
            }
            JEMPTY | JNEMPTY => {
                let e = r!(a).is_empty();
                if e == (op::op_byte(w) == JEMPTY) {
                    ex.pc = (ex.pc as i32 + op::sbx(w)) as usize;
                }
                Ok(())
            }
            CALL => {
                let callee = r!(a);
                save_pc(vm, &ex);
                let src = ArgSrc::Regs {
                    frame: ex.fr,
                    base: (a + 1) as u16,
                    npos: op::b(w) as u8,
                    nnamed: op::c(w) as u8,
                };
                match call_value(vm, hal, callee, src, a, true) {
                    Ok(f) => reload!(f),
                    Err(e) => Err(e),
                }
            }
            CALLM => {
                let e = ex.code.insn(ex.pc);
                ex.pc += 1;
                let inv = r!(a);
                match resolve_method(vm, &ex, inv, e) {
                    Ok(m) => {
                        save_pc(vm, &ex);
                        let src = ArgSrc::Regs {
                            frame: ex.fr,
                            base: a as u16,
                            npos: op::b(w) as u8 + 1,
                            nnamed: op::c(w) as u8,
                        };
                        match call_value(vm, hal, m, src, a, true) {
                            Ok(f) => reload!(f),
                            Err(e) => Err(e),
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            CALLV => {
                let callee = r!(a);
                let (list, named) = (r!(op::b(w)), r!(op::b(w) + 1));
                if !flat_args_ok(vm, list, named) {
                    Err(bad_flat_args(vm))
                } else {
                    save_pc(vm, &ex);
                    match call_value(vm, hal, callee, ArgSrc::Flat { list, named }, a, true) {
                        Ok(f) => reload!(f),
                        Err(e) => Err(e),
                    }
                }
            }
            CALLMV => {
                let e = ex.code.insn(ex.pc);
                ex.pc += 1;
                let inv = r!(a);
                match resolve_method(vm, &ex, inv, e) {
                    Ok(m) => {
                        let (list, named) = (r!(op::b(w)), r!(op::b(w) + 1));
                        if !flat_args_ok(vm, list, named) {
                            Err(bad_flat_args(vm))
                        } else {
                            save_pc(vm, &ex);
                            match call_value(vm, hal, m, ArgSrc::Flat { list, named }, a, true) {
                                Ok(f) => reload!(f),
                                Err(e) => Err(e),
                            }
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            RET => {
                let v = r!(a);
                match do_return(vm, hal, v) {
                    Ok(f) => reload!(f),
                    Err(e) => Err(e),
                }
            }
            THROW => {
                let v = r!(a);
                Err(vm.die_value(v))
            }
            SINK => {
                let v = r!(a);
                if vm.is_failure(v) && vm.field(v, 1).as_int() == 0 {
                    vm.failure_handle(v);
                    Err(Ctl::Throw(vm.field(v, 0)))
                } else if vm.is_promise(v) || vm.lazy_pending(v) {
                    // Cold: `&__sink` (`sink_value`) through a call request.
                    Err(Ctl::Call(CallReq::call(vm.wk.sink_native, &[v], None)))
                } else {
                    Ok(())
                }
            }
            TYPECHECK => {
                let e = ex.code.insn(ex.pc);
                ex.pc += 1;
                type_check(vm, &ex, w, e)
            }
            ARGPOS | ARGNAMED | ARGSLURPY | ARGREST | ARGSLURPYHASH | ARGCHECK => {
                arg_op(vm, &ex, w)
            }
            NEWARRAY | NEWLIST => {
                let flags = if op::op_byte(w) == NEWARRAY {
                    LF_ARRAY
                } else {
                    0
                };
                build_list(vm, ex.fr, op::b(w), op::c(w), flags).map(|v| set!(a, v))
            }
            NEWHASH => build_hash(vm, ex.fr, op::b(w), op::c(w)).map(|v| set!(a, v)),
            NEWPAIR => {
                let (k, v) = (r!(op::b(w)), r!(op::c(w)));
                vm.new_pair(k, v).map(|p| set!(a, p))
            }
            RANGE | RANGEXL | RANGEXR | RANGEXB => {
                let flags = match op::op_byte(w) {
                    RANGE => 0,
                    RANGEXL => crate::object::RF_EXMIN,
                    RANGEXR => crate::object::RF_EXMAX,
                    _ => crate::object::RF_EXMIN | crate::object::RF_EXMAX,
                };
                let (x, y) = (r!(op::b(w)), r!(op::c(w)));
                vm.new_range(x, y, flags).map(|v| set!(a, v))
            }
            INDEX => {
                let (t, i) = (r!(op::b(w)), r!(op::c(w)));
                if t.is_image_container() {
                    // An image table (ADR 0016 D3): one cold call, not the
                    // three of `kind_of`, `list_len` and `list_get`.
                    match vm.image_index(t, i) {
                        Some(v) => {
                            set!(a, v);
                            Ok(())
                        }
                        None => vm.index_value(t, i).map(|v| set!(a, v)),
                    }
                } else if vm.heap_kind(t) == kind::LIST && i.is_small_int() && i.as_int() >= 0 {
                    let n = i.as_int() as usize;
                    if n < vm.list_len(t) {
                        let v = vm.list_get(t, n);
                        set!(
                            a,
                            if v.is_empty() {
                                vm.type_object(Bt::Any)
                            } else {
                                v
                            }
                        );
                        Ok(())
                    } else {
                        // Past the end (a lazy list may have more).
                        vm.index_value(t, i).map(|v| set!(a, v))
                    }
                } else {
                    vm.index_value(t, i).map(|v| set!(a, v))
                }
            }
            SETINDEX => {
                let (t, i, v) = (r!(a), r!(op::b(w)), r!(op::c(w)));
                vm.set_index(t, i, v)
            }
            KEY => {
                let (t, k) = (r!(op::b(w)), r!(op::c(w)));
                vm.key_value(t, k).map(|v| set!(a, v))
            }
            SETKEY => {
                let (t, k, v) = (r!(a), r!(op::b(w)), r!(op::c(w)));
                vm.set_key(t, k, v)
            }
            VIV => {
                let e = ex.code.insn(ex.pc) as u8;
                ex.pc += 1;
                let (t, i) = (r!(op::b(w)), r!(op::c(w)));
                vivify(vm, t, i, e).map(|v| set!(a, v))
            }
            STORE => {
                let (t, v) = (r!(a), r!(op::b(w)));
                vm.store(t, v)
            }
            ITER => {
                let x = r!(op::b(w));
                if vm.lazy_seen && !x.is_itemized() && vm.lazy_pending(x) {
                    // A lazy list may be consumed: `&__iter` (cold).
                    Err(Ctl::Call(CallReq::call(vm.wk.iter_native, &[x], None)))
                } else {
                    vm.make_iter(x).map(|v| set!(a, v))
                }
            }
            NEXT => {
                let it = r!(op::b(w));
                vm.iter_next(it).map(|v| set!(a, v))
            }
            GETATTR | SETATTR => {
                let e = ex.code.insn(ex.pc);
                ex.pc += 1;
                attr_op(vm, &ex, w, e)
            }
            _ => Err(vm.die_str("internal error: unknown opcode")),
        };
        if let Err(ctl) = res {
            // A numeric operator on a non-numeric string: a Failure value
            // instead (checked on the error path only).
            let ctl = if vm.soft_fail {
                match soften(vm, &ex, w, Err(ctl)) {
                    Ok(()) => continue,
                    Err(c) => c,
                }
            } else {
                ctl
            };
            let res = match ctl {
                Ctl::Throw(exc) => Err(exc),
                Ctl::Call(req) => {
                    save_pc(vm, &ex);
                    match do_request(vm, hal, req, a) {
                        Ok(f) => {
                            let _: VmResult<()> = reload!(f);
                            Ok(())
                        }
                        Err(Ctl::Throw(exc)) => Err(exc),
                        Err(_) => return internal_error(vm),
                    }
                }
                Ctl::Reify(..) | Ctl::Block => {
                    // Retry this instruction when the coroutine continues.
                    ex.pc = ipc;
                    save_pc(vm, &ex);
                    let f = vm.heap.header(ex.fr).flags();
                    vm.heap.set_flags(ex.fr, f | FF_RETRY);
                    match reenter(vm, hal, Some((ctl, ex.fr, ipc))) {
                        Ok(e) => {
                            ex = e;
                            Ok(())
                        }
                        Err(st) => return st,
                    }
                }
                Ctl::Yield(_) => return internal_error(vm),
            };
            if let Err(exc) = res {
                if let Some(st) = unwind(vm, Some((ex.fr, ipc)), exc) {
                    return st;
                }
                match reenter(vm, hal, None) {
                    Ok(e) => ex = e,
                    Err(st) => return st,
                }
            }
        }
    }
}

/// `SINK` of a lazy Seq or a Promise: a pending lazy Seq is iterated for
/// its side effects (Rakudo sinks a Seq by iterating it), streaming
/// without keeping the values when nobody else has read it; a sunk
/// `start` Promise reports its exception ([`Vm::sink_promise`]).
pub(crate) fn sink_value(vm: &mut Vm, v: Value) -> VmResult<()> {
    let v = v.decont();
    if vm.is_promise(v) {
        return vm.sink_promise(v);
    }
    if !vm.lazy_pending(v) || vm.is_array(v) || vm.seq_consumed(v) {
        return Ok(());
    }
    if let Some(p) = vm.steal_lazy(v, crate::object::LF_SINK)? {
        return Err(Ctl::Reify(p, crate::object::REIFY_EAGER));
    }
    Err(Ctl::Reify(v, crate::object::REIFY_EAGER))
}

/// The operands of `CALLV`/`CALLMV` must be a List and a Hash (or EMPTY):
/// the verifier checks registers only, so this guards against a crafted
/// image reading them as the wrong object kind (out of line: flat calls
/// are a slow path, and the RAM-placed loop stays small).
#[inline(never)]
fn flat_args_ok(vm: &Vm, list: Value, named: Value) -> bool {
    vm.kind_of(list) == kind::LIST && (named.is_empty() || vm.kind_of(named) == kind::HASH)
}

#[inline(never)]
fn bad_flat_args(vm: &mut Vm) -> Ctl {
    vm.die_str("internal error: flat call arguments are not a List and a Hash")
}

/// The chain to execute: the current one, or the next the scheduler
/// resumes; `Err` with the status to return when nothing can run now.
/// With `pending`, first suspends for an instruction (at `pc` of frame
/// `fr`) that returned `Ctl::Reify`/`Ctl::Block`. The single entry from the
/// dispatch loop into the (cold) coroutine machinery.
#[inline(never)]
fn reenter(
    vm: &mut Vm,
    hal: &mut dyn Hal,
    pending: Option<(Ctl, Ref, usize)>,
) -> Result<Exec, Status> {
    if !vm.dead_subs.is_empty() {
        // After `Vm::reset`: release the HAL side of dropped subscriptions.
        vm.release_dead_subs(hal);
    }
    if let Some((ctl, fr, pc)) = pending {
        match suspend(vm, hal, ctl) {
            Ok(Flow::Go | Flow::Idle) => {}
            Ok(Flow::Yield) => return Err(Status::Yielded),
            Ok(Flow::Done(v)) => return Err(Status::Done(v)),
            Err(Ctl::Throw(exc)) => {
                if let Some(st) = unwind(vm, Some((fr, pc)), exc) {
                    return Err(st);
                }
            }
            Err(_) => return Err(internal_error(vm)),
        }
    }
    if vm.frame.is_empty() {
        if let Some(st) = schedule(vm, hal) {
            return Err(st);
        }
    }
    match load_exec(vm) {
        Some(e) => Ok(e),
        None => Err(internal_error(vm)),
    }
}

#[inline(never)]
fn internal_error(vm: &mut Vm) -> Status {
    vm.frame = Value::EMPTY;
    vm.reset_scheduler();
    let e = match vm.new_exception(Bt::X_AdHoc, "internal error: corrupt frame") {
        Ok(e) => e,
        Err(_) => vm.oom_exc,
    };
    vm.last_error = e;
    Status::Error(e)
}

// ---- upvalues and closures -------------------------------------------------

/// A numeric operator whose operand was a non-numeric string evaluates to a
/// Failure (`+"abc"`, `"x" < 0`) instead of throwing, as in Rakudo: the
/// Failure throws only when used or sunk.
#[inline(never)]
fn soften(vm: &mut Vm, ex: &Exec, w: u32, res: VmResult<()>) -> VmResult<()> {
    vm.soft_fail = false;
    let Err(Ctl::Throw(exc)) = res else {
        return res;
    };
    let numeric_op = matches!(
        op::op_byte(w),
        ADD | SUB
            | MUL
            | DIV
            | IDIV
            | MOD
            | IMOD
            | POW
            | ADDI
            | NUMEQ
            | NUMNE
            | NUMLT
            | NUMLE
            | NUMGT
            | NUMGE
            | EQI
            | NEI
            | LTI
            | LEI
            | GTI
            | GEI
            | NUMCMP
            | NEG
            | TONUM
    );
    if !numeric_op
        || !vm
            .class_of(exc)
            .same(vm.classes[Bt::X_Str_Numeric as usize])
    {
        return Err(Ctl::Throw(exc));
    }
    let mark = vm.heap.save();
    vm.root(exc.0)?;
    let f = vm.new_failure(exc);
    vm.heap.restore(mark);
    let f = f?;
    vm.heap.set_reg(ex.fr, F_REGS + op::a(w), f.0);
    Ok(())
}

#[inline(never)]
fn upval_op(
    vm: &mut Vm,
    fr: Ref,
    code: &CodeView<'static>,
    opb: u8,
    a: usize,
    b: usize,
) -> VmResult<()> {
    let closure = Value(vm.heap.word(fr, F_CALLABLE));
    if vm.heap_kind(closure) != kind::CLOSURE {
        return Err(vm.die_str("internal error: upvalue access outside a closure"));
    }
    let nup = code.nupvals();
    match opb {
        GETUPVAL => {
            let v = vm.field(closure, 1 + b);
            vm.heap.set_reg(fr, F_REGS + a, v.0);
        }
        GETUPBOX => {
            let bx = vm.field(closure, 1 + b);
            if vm.heap_kind(bx) != kind::BOX {
                return Err(vm.die_str("internal error: upvalue is not a container"));
            }
            vm.heap
                .set_reg(fr, F_REGS + a, vm.heap.word(bx.heap_ref(), 0));
        }
        SETUPBOX => {
            let bx = vm.field(closure, 1 + b);
            if vm.heap_kind(bx) != kind::BOX {
                return Err(vm.die_str("internal error: upvalue is not a container"));
            }
            let v = vm.heap.word(fr, F_REGS + a);
            vm.heap.set_word(bx.heap_ref(), 0, v);
        }
        GETSTATE => {
            let v = vm.field(closure, 1 + nup + b);
            vm.heap.set_reg(fr, F_REGS + a, v.0);
        }
        _ => {
            let v = vm.heap.word(fr, F_REGS + a);
            vm.heap.set_word(closure.heap_ref(), 1 + nup + b, v);
        }
    }
    Ok(())
}

#[inline(never)]
fn make_closure(vm: &mut Vm, fr: Ref, code: Value) -> VmResult<Value> {
    let Some((_, cv)) = vm.code_view(code) else {
        return Err(vm.die_str("internal error: bad code reference"));
    };
    let (nup, nst) = (cv.nupvals(), cv.nstates());
    if nup == 0 && nst == 0 {
        return Ok(code);
    }
    let c = Value::from_ref(vm.alloc_obj(kind::CLOSURE, 0, 1 + nup + nst)?);
    vm.set_field(c, 0, code);
    let parent = Value(vm.heap.word(fr, F_CALLABLE));
    for i in 0..nup {
        let d = cv.upval(i);
        let idx = (d & !op::UPVAL_FROM_PARENT) as usize;
        let v = if d & op::UPVAL_FROM_PARENT != 0 {
            if vm.heap_kind(parent) != kind::CLOSURE {
                return Err(vm.die_str("internal error: upvalue capture outside a closure"));
            }
            vm.field(parent, 1 + idx)
        } else {
            Value(vm.heap.word(fr, F_REGS + idx))
        };
        vm.set_field(c, 1 + i, v);
    }
    Ok(c)
}

// ---- calls -------------------------------------------------------------------

/// True for values that can be called.
pub(crate) fn is_callable(vm: &Vm, v: Value) -> bool {
    match vm.kind_of(v) {
        kind::CLOSURE | kind::NATIVE => true,
        _ => v.is_image() && vm.image_kind(v) == bytecode::image::kind::CODE,
    }
}

fn arity_error(vm: &mut Vm, few: bool, expected: usize, got: usize) -> Ctl {
    let mut m = String::from(if few {
        "Too few positionals passed; expected "
    } else {
        "Too many positionals passed; expected "
    });
    crate::numfmt::push_u64(&mut m, expected as u64);
    m.push_str(if expected == 1 {
        " argument but got "
    } else {
        " arguments but got "
    });
    crate::numfmt::push_u64(&mut m, got as u64);
    vm.die_str(&m)
}

fn src_len(vm: &Vm, src: ArgSrc) -> (usize, usize) {
    let a = Args {
        src,
        callee: Value::EMPTY,
    };
    (a.len(vm), a.named_len(vm))
}

/// Allocates and enters a frame for a code callable; the caller is
/// `vm.frame` and gets the result in register `ret`.
fn enter_frame(vm: &mut Vm, callee: Value, src: ArgSrc, ret: usize) -> VmResult<()> {
    let Some((_, code)) = vm.code_view(callee) else {
        return Err(vm.die_str("internal error: not code"));
    };
    let nregs = code.nregs();
    let simple = code.flags() & cflags::F_SIMPLE != 0;
    let (npos, nnamed) = src_len(vm, src);
    if simple {
        if nnamed > 0 && code.flags() & cflags::F_METHOD == 0 {
            let args = Args {
                src,
                callee: Value::EMPTY,
            };
            let (k, _) = args.named_at(vm, 0);
            let mut m = String::from("Unexpected named argument '");
            m.push_str(vm.str_of(k));
            m.push_str("' passed");
            return Err(vm.die_str(&m));
        }
        let (req, opt) = (code.nreq(), code.nopt());
        if npos < req {
            return Err(arity_error(vm, true, req, npos));
        }
        if npos > req + opt {
            return Err(arity_error(vm, false, req + opt, npos));
        }
    }
    let fr = vm.alloc_obj(kind::FRAME, 0, F_REGS + nregs)?;
    vm.heap.set_reg(fr, F_CALLABLE, callee.0);
    vm.heap.set_reg(fr, F_CALLER, vm.frame.0);
    vm.heap.set_reg(fr, F_META, make_meta(0, ret));
    if simple {
        let args = Args {
            src,
            callee: Value::EMPTY,
        };
        for i in 0..npos {
            let v = args.pos(vm, i);
            vm.heap.set_reg(fr, F_REGS + i, v.0);
        }
    } else {
        let mark = vm.heap.save();
        vm.root(fr.to_word())?;
        let obj = build_args(vm, src);
        vm.heap.restore(mark);
        vm.heap.set_reg(fr, F_REGS, obj?.0);
    }
    vm.frame = Value::from_ref(fr);
    Ok(())
}

/// Builds the argument object (`kind::ARGS`) for a complex signature.
fn build_args(vm: &mut Vm, src: ArgSrc) -> VmResult<Value> {
    let (list, named) = match src {
        ArgSrc::Flat { list, named } => (list, named),
        _ => {
            let args = Args {
                src,
                callee: Value::EMPTY,
            };
            let n = args.len(vm);
            let list = vm.new_list_cap(0, n)?;
            for i in 0..n {
                let v = args.pos(vm, i);
                vm.list_set_raw(list, i, v);
            }
            vm.set_field(list, 1, Value::int(n as i32));
            let nn = args.named_len(vm);
            let mark = vm.heap.save();
            vm.root(list.0)?;
            let named = if nn == 0 {
                Value::EMPTY
            } else {
                let h = vm.new_hash(nn);
                match h {
                    Ok(h) => {
                        vm.root(h.0)?;
                        for i in 0..nn {
                            let (k, v) = args.named_at(vm, i);
                            if let Err(e) = vm.hash_set(h, k, v) {
                                vm.heap.restore(mark);
                                return Err(e);
                            }
                        }
                        h
                    }
                    Err(e) => {
                        vm.heap.restore(mark);
                        return Err(e);
                    }
                }
            };
            vm.heap.restore(mark);
            (list, named)
        }
    };
    let mark = vm.heap.save();
    vm.root(list.0)?;
    vm.root(named.0)?;
    let r = vm.alloc_obj(kind::ARGS, 0, 3);
    vm.heap.restore(mark);
    let r = Value::from_ref(r?);
    vm.set_field(r, 0, list);
    vm.set_field(r, 1, named);
    vm.set_field(r, 2, Value::int(0));
    Ok(r)
}

/// Calls any callable; the result goes to register `ret` of `vm.frame`.
///
/// `insn`: the call is the current instruction of `vm.frame` (`CALL`,
/// `CALLM`, `CALLV`, `CALLMV`, `SMATCH`), whose argument registers stay
/// as they are while it waits. A native that cannot complete yet then
/// returns its `Ctl::Block`/`Ctl::Reify`, and the dispatch loop rewinds
/// the instruction ([`FF_RETRY`]) as for any other; only a call from a
/// request (no instruction to rewind) pushes a recall frame
/// ([`suspend_native`]), which allocates a frame and two lists. So a
/// prelude pump parked in `&__event-next` once per event allocates
/// nothing for the wait (ADR 0015 D3).
fn call_value(
    vm: &mut Vm,
    hal: &mut dyn Hal,
    callee: Value,
    src: ArgSrc,
    ret: usize,
    insn: bool,
) -> Result<Flow, Ctl> {
    match vm.kind_of(callee) {
        kind::NATIVE => {
            let id = vm.field(callee, 0).as_int() as usize;
            let nat = vm.native(id);
            let f = nat.f;
            if vm.lazy_seen && !nat.lazy_ok {
                if let Some(l) = lazy_arg(vm, src) {
                    if vm.is_lazy_list(l) {
                        return Err(cannot_lazy(vm, nat.name));
                    }
                    let c = Ctl::Reify(l, crate::object::REIFY_ALL);
                    if insn {
                        return Err(c);
                    }
                    return suspend_native(vm, hal, callee, src, ret, c);
                }
            }
            match f(vm, hal, &Args { src, callee }) {
                Ok(v) => match deliver(vm, hal, v, ret) {
                    Ok(Flow::Go) if vm.yield_req => {
                        vm.yield_req = false;
                        Ok(Flow::Yield)
                    }
                    r => r,
                },
                Err(Ctl::Call(req)) => do_request(vm, hal, req, ret),
                Err(c @ (Ctl::Reify(..) | Ctl::Block)) if insn => Err(c),
                Err(c @ (Ctl::Reify(..) | Ctl::Block)) => {
                    suspend_native(vm, hal, callee, src, ret, c)
                }
                Err(Ctl::Yield(x)) => {
                    store_result(vm, x, ret);
                    yield_gen(vm, hal)
                }
                Err(e) => Err(e),
            }
        }
        kind::CLOSURE => {
            enter_frame(vm, callee, src, ret)?;
            Ok(Flow::Go)
        }
        _ if callee.is_image() && vm.image_kind(callee) == bytecode::image::kind::CODE => {
            enter_frame(vm, callee, src, ret)?;
            Ok(Flow::Go)
        }
        _ => {
            let mut m = String::from("No such method 'CALL-ME' for invocant of type '");
            m.push_str(vm.class_name(vm.class_of(callee)));
            m.push('\'');
            Err(vm.throw_bt(Bt::X_Method_NotFound, &m))
        }
    }
}

/// Performs a call request from a native; the final result goes to
/// register `ret` of `vm.frame`.
fn do_request(vm: &mut Vm, hal: &mut dyn Hal, req: CallReq, ret: usize) -> Result<Flow, Ctl> {
    let base = vm.req_roots.len();
    vm.req_roots.push(req.callee);
    for i in 0..req.nargs as usize {
        vm.req_roots.push(req.args[i]);
    }
    let r = do_request_rooted(vm, hal, &req, ret, base);
    vm.req_roots.truncate(base);
    r
}

fn do_request_rooted(
    vm: &mut Vm,
    hal: &mut dyn Hal,
    req: &CallReq,
    ret: usize,
    base: usize,
) -> Result<Flow, Ctl> {
    let mut target_ret = ret;
    if let Some((cid, state)) = req.cont {
        vm.req_roots.push(state);
        let cf = vm.alloc_obj(kind::FRAME, FF_CONT, F_REGS + 2)?;
        vm.heap.set_reg(cf, F_CALLABLE, Value::int(cid as i32).0);
        vm.heap.set_reg(cf, F_CALLER, vm.frame.0);
        vm.heap.set_reg(cf, F_META, make_meta(0, ret));
        vm.heap.set_reg(cf, F_REGS, state.0);
        vm.frame = Value::from_ref(cf);
        target_ret = 1;
    }
    let callee;
    let start;
    if let Some(name) = req.method {
        let inv = req.callee;
        let cls = vm.class_of(inv);
        match vm.find_method(cls, name.as_bytes()) {
            Some(m) => callee = m,
            None => return Err(no_method(vm, inv, name.as_bytes())),
        }
        start = base; // invocant then args
    } else {
        callee = req.callee;
        start = base + 1;
    }
    let npos = req.nargs as usize + if req.method.is_some() { 1 } else { 0 };
    // Root the resolved callee too (it may be a fresh value).
    vm.req_roots.push(callee);
    let src = if req.flat {
        let (list, named) = (req.args[0], req.args[1]);
        if !flat_args_ok(vm, list, named) {
            return Err(bad_flat_args(vm));
        }
        ArgSrc::Flat { list, named }
    } else {
        ArgSrc::Roots {
            start: start as u16,
            npos: npos as u8,
        }
    };
    call_value(vm, hal, callee, src, target_ret, false)
}

/// Delivers a result to register `ret` of `vm.frame`, running
/// continuation frames as needed.
///
/// [`RET_DISCARD`] delivers nothing: the top frame of a resumed chain
/// continues at its saved pc, a continuation frame re-runs with its saved
/// result. When the chain runs out of frames its coroutine has finished
/// (the root context, a task, or a generator, whose resumer continues).
fn deliver(vm: &mut Vm, hal: &mut dyn Hal, mut v: Value, mut ret: usize) -> Result<Flow, Ctl> {
    loop {
        let f = vm.frame;
        if f.is_empty() {
            match finish_chain(vm, v) {
                Finished::Root(v) => return Ok(Flow::Done(v)),
                Finished::Idle => return Ok(Flow::Idle),
                Finished::Resumer => {
                    v = Value::EMPTY;
                    ret = RET_DISCARD;
                    continue;
                }
            }
        }
        let fr = f.heap_ref();
        let flags = vm.heap.header(fr).flags();
        if flags & FF_CONT == 0 {
            if ret != RET_DISCARD {
                vm.heap.set_reg(fr, F_REGS + ret, v.0);
            } else if flags & FF_RETRY != 0 {
                vm.heap.set_flags(fr, flags & !FF_RETRY);
            }
            return Ok(Flow::Go);
        }
        // A continuation frame: run it with the result (rooted in R1).
        if ret != RET_DISCARD {
            vm.heap.set_reg(fr, F_REGS + 1, v.0);
        }
        let result = Value(vm.heap.word(fr, F_REGS + 1));
        let cid = Value(vm.heap.word(fr, F_CALLABLE)).as_int() as usize;
        let state = Value(vm.heap.word(fr, F_REGS));
        let cont = vm.conts[cid];
        let r = cont(vm, hal, state, result);
        // Pop the continuation frame.
        let caller = Value(vm.heap.word(fr, F_CALLER));
        let cret = meta_ret(vm.heap.word(fr, F_META));
        match r {
            Ok(x) => {
                vm.heap.free(fr);
                vm.frame = caller;
                v = x;
                ret = cret;
            }
            Err(Ctl::Call(req)) => {
                vm.heap.free(fr);
                vm.frame = caller;
                return do_request(vm, hal, req, cret);
            }
            // The continuation stays on top and re-runs when the chain
            // continues.
            Err(c @ (Ctl::Reify(..) | Ctl::Block)) => return suspend(vm, hal, c),
            Err(Ctl::Yield(x)) => {
                vm.heap.free(fr);
                vm.frame = caller;
                store_result(vm, x, cret);
                return yield_gen(vm, hal);
            }
            Err(e) => return Err(e),
        }
    }
}

/// Returns `v` from the current frame.
fn do_return(vm: &mut Vm, hal: &mut dyn Hal, v: Value) -> Result<Flow, Ctl> {
    let fr = vm.frame.heap_ref();
    let caller = Value(vm.heap.word(fr, F_CALLER));
    let ret = meta_ret(vm.heap.word(fr, F_META));
    if vm.heap.header(fr).flags() & FF_KEEP == 0 {
        vm.heap.free(fr);
    }
    vm.frame = caller;
    deliver(vm, hal, v, ret)
}

/// Unwinds to the innermost handler covering the throw; `None` when one
/// was found (resume at `vm.frame`, or ask the scheduler if that is EMPTY
/// because a task died), else the uncaught status. `probe` is the frame and
/// pc of the throwing instruction, used if that frame is still current.
///
/// An exception that leaves a generator's chain continues in its resumer's
/// chain (the consumer sees it); one that leaves a task's chain breaks the
/// task's Promise; one that leaves the root context is uncaught.
///
/// `vm.trace` (the frames passed, for the uncaught-error backtrace) is
/// kept only for an uncaught exception: it roots the callables it names,
/// and a closure there keeps everything it captured alive. A `done` in a
/// `react` (CX::Done, caught) left the whenever body's closure in it, so
/// its captured data stayed live until the next exception, fragmenting
/// the board's heap ("Out of memory" for a later 100 KB array).
fn unwind(vm: &mut Vm, probe: Option<(Ref, usize)>, exc: Value) -> Option<Status> {
    // Every operation that threw has returned: roots above the slice's
    // base are ones a `?` skipped the restore of (`Vm::root`).
    let base = vm.root_base;
    if vm.heap.root_depth() > base.depth() {
        vm.heap.restore(base);
    }
    vm.trace.clear();
    let mut probe = match probe {
        Some((fr, pc)) if !vm.frame.is_empty() && vm.frame.heap_ref() == fr => Some(pc),
        _ => None,
    };
    loop {
        let f = vm.frame;
        if f.is_empty() {
            match chain_died(vm, exc) {
                Finished::Root(_) => {
                    vm.last_error = exc;
                    return Some(Status::Error(exc));
                }
                Finished::Idle => {
                    vm.trace.clear();
                    return None;
                }
                Finished::Resumer => {
                    probe = None;
                    continue;
                }
            }
        }
        let fr = f.heap_ref();
        let flags = vm.heap.header(fr).flags();
        if flags & FF_CONT == 0 {
            let callable = Value(vm.heap.word(fr, F_CALLABLE));
            if let Some((_, code)) = vm.code_view(callable) {
                let pc = probe.unwrap_or_else(|| {
                    let m = meta_pc(vm.heap.word(fr, F_META));
                    if flags & FF_RETRY != 0 {
                        m
                    } else {
                        m.saturating_sub(1)
                    }
                });
                if vm.trace.len() < 32 {
                    vm.trace.push((callable, pc as u32));
                }
                for i in 0..code.nexc() {
                    let e = code.exc(i);
                    if (e.start as usize) <= pc && pc < e.end as usize {
                        vm.heap.set_reg(fr, F_REGS + e.reg as usize, exc.0);
                        let ret = meta_ret(vm.heap.word(fr, F_META));
                        vm.heap
                            .set_reg(fr, F_META, make_meta(e.handler as usize, ret));
                        vm.heap.set_flags(fr, flags & !FF_RETRY);
                        vm.trace.clear();
                        return None;
                    }
                }
            }
        }
        if flags & FF_CONT != 0 && Value(vm.heap.word(fr, F_CALLABLE)).as_int() == CONT_STEP as i32
        {
            // A step generator's callable died: so did the generator.
            let g = Value(vm.heap.word(fr, F_REGS));
            if vm.coro_state(g) == coro::state::RUNNING {
                end_step(vm, g, Some(exc));
            }
        }
        let caller = Value(vm.heap.word(fr, F_CALLER));
        if flags & FF_KEEP == 0 {
            vm.heap.free(fr);
        }
        vm.frame = caller;
        probe = None;
    }
}

// ---- coroutine switches --------------------------------------------------------

/// How a frame chain ended.
enum Finished {
    /// The root context: the started code is done.
    Root(Value),
    /// A task: the scheduler picks what runs next.
    Idle,
    /// A generator: its resumer's chain is current again.
    Resumer,
}

/// Continuation id: re-issue a native call that suspended (state: a List
/// `[native, positional List, named Hash or EMPTY]`).
pub(crate) const CONT_RECALL: u16 = 5;

pub(crate) fn cont_recall(
    vm: &mut Vm,
    _h: &mut dyn Hal,
    state: Value,
    _result: Value,
) -> VmResult<Value> {
    let callee = vm.list_get(state, 0);
    let list = vm.list_get(state, 1);
    let named = vm.list_get(state, 2);
    Err(Ctl::Call(CallReq::flat(callee, list, named, None)))
}

/// Continuation id: a step of a step generator returned (state: the
/// generator, `kind::CORO` of kind STEP).
pub(crate) const CONT_STEP: u16 = 6;

/// Calls the step generator `g` once in the current coroutine; its result
/// reaches [`cont_step`], which then continues whatever wanted elements
/// (`RET_DISCARD`: the operation is retried).
fn call_step(vm: &mut Vm, hal: &mut dyn Hal, g: Value) -> Result<Flow, Ctl> {
    do_request(vm, hal, step_req(vm, g), RET_DISCARD)
}

/// The call of one step of `g`: `BODY(ARG)` (`BODY()` without `ARG`).
fn step_req(vm: &Vm, g: Value) -> CallReq {
    let body = vm.field(g, coro::cw::BODY);
    let arg = vm.field(g, coro::cw::ARG);
    let args: &[Value] = if arg.is_empty() { &[] } else { &[arg] };
    CallReq::call(body, args, Some((CONT_STEP, g)))
}

/// A step generator stopped (it ran out of values, its list was assigned
/// anew, or it `died` with an exception): coroutines waiting for it retry.
fn end_step(vm: &mut Vm, g: Value, died: Option<Value>) {
    vm.set_coro_state(g, coro::state::DONE);
    if let Some(exc) = died {
        mark_died(vm, g, exc);
    }
    vm.set_field(g, coro::cw::PARENT, Value::EMPTY);
    vm.wake_waiters(g, coro::cw::WAITERS);
}

/// The result `r` of one step of the step generator `g`: appended to its
/// list; the next step is requested until the list has what was wanted.
pub(crate) fn cont_step(vm: &mut Vm, _h: &mut dyn Hal, g: Value, r: Value) -> VmResult<Value> {
    let l = vm.field(g, coro::cw::TARGET);
    let live = vm.coro_state(g) == coro::state::RUNNING
        && !vm.coro_flag(g, coro::CF_CANCELLED)
        && vm.lazy_pending(l)
        && vm.lazy_gen(l).same(g);
    if !live {
        end_step(vm, g, None);
        return Ok(Value::EMPTY);
    }
    if r.decont() == vm.type_object(Bt::IterationEnd) {
        end_step(vm, g, None);
        vm.finish_lazy(l);
        return Ok(Value::EMPTY);
    }
    let lf = vm.heap.header(l.heap_ref()).flags();
    let sink = lf & crate::object::LF_SINK != 0;
    if !sink {
        vm.append_slipping(l, r, lf & LF_ARRAY != 0)?;
    } else if vm.heap_kind(r) == kind::SLIP {
        vm.need_all(vm.field(r, 0))?;
    }
    let want = vm.field(g, coro::cw::WANT).as_int();
    if sink || (vm.list_len(l) as i64) < want as i64 {
        return Err(Ctl::Call(step_req(vm, g)));
    }
    vm.set_coro_state(g, coro::state::SUSPENDED);
    vm.set_field(g, coro::cw::PARENT, Value::EMPTY);
    vm.wake_waiters(g, coro::cw::WAITERS);
    Ok(Value::EMPTY)
}

/// A frame chain is dropped without unwinding (a cancelled generator):
/// steps in progress on it end.
fn drop_chain(vm: &mut Vm, mut f: Value) {
    while !f.is_empty() {
        let fr = f.heap_ref();
        if vm.heap.header(fr).flags() & FF_CONT != 0
            && Value(vm.heap.word(fr, F_CALLABLE)).as_int() == CONT_STEP as i32
        {
            let g = Value(vm.heap.word(fr, F_REGS));
            end_step(vm, g, None);
        }
        f = Value(vm.heap.word(fr, F_CALLER));
    }
}

/// The first pending lazy list among the positional arguments.
#[inline(never)]
fn lazy_arg(vm: &Vm, src: ArgSrc) -> Option<Value> {
    let args = Args {
        src,
        callee: Value::EMPTY,
    };
    (0..args.len(vm))
        .map(|i| args.pos(vm, i).decont())
        .find(|&v| vm.lazy_pending(v))
}

/// `X::Cannot::Lazy` for a native that would have to reify an `.is-lazy`
/// list (Rakudo: "Cannot .elems a lazy list").
#[inline(never)]
fn cannot_lazy(vm: &mut Vm, name: &str) -> Ctl {
    let mut m = String::from("Cannot .");
    m.push_str(name);
    m.push_str(" a lazy list");
    vm.throw_bt(Bt::X_Cannot_Lazy, &m)
}

/// The positional arguments as a List and the named ones as a Hash (or
/// EMPTY). The caller roots both before allocating again.
fn arg_lists(vm: &mut Vm, src: ArgSrc) -> VmResult<(Value, Value)> {
    if let ArgSrc::Flat { list, named } = src {
        return Ok((list, named));
    }
    let args = Args {
        src,
        callee: Value::EMPTY,
    };
    let n = args.len(vm);
    let list = vm.new_list_cap(0, n)?;
    for i in 0..n {
        let v = args.pos(vm, i);
        vm.list_set_raw(list, i, v);
    }
    vm.set_field(list, 1, Value::int(n as i32));
    let nn = args.named_len(vm);
    if nn == 0 {
        return Ok((list, Value::EMPTY));
    }
    let mark = vm.heap.save();
    vm.root(list.0)?;
    let r = (|| {
        let h = vm.new_hash(nn)?;
        vm.root(h.0)?;
        for i in 0..nn {
            let (k, v) = args.named_at(vm, i);
            vm.hash_set(h, k, v)?;
        }
        Ok(h)
    })();
    vm.heap.restore(mark);
    r.map(|h| (list, h))
}

/// A native call that cannot complete yet: push a recall frame that
/// re-issues it with the same arguments (result to `ret`), then suspend.
#[inline(never)]
fn suspend_native(
    vm: &mut Vm,
    hal: &mut dyn Hal,
    callee: Value,
    src: ArgSrc,
    ret: usize,
    ctl: Ctl,
) -> Result<Flow, Ctl> {
    let (list, named) = arg_lists(vm, src)?;
    let mark = vm.heap.save();
    vm.root(callee.0)?;
    vm.root(list.0)?;
    vm.root(named.0)?;
    let r = vm
        .new_list_from(0, &[callee, list, named])
        .and_then(|state| {
            vm.root(state.0)?;
            let cf = vm.alloc_obj(kind::FRAME, FF_CONT, F_REGS + 2)?;
            vm.heap
                .set_reg(cf, F_CALLABLE, Value::int(CONT_RECALL as i32).0);
            vm.heap.set_reg(cf, F_CALLER, vm.frame.0);
            vm.heap.set_reg(cf, F_META, make_meta(0, ret));
            vm.heap.set_reg(cf, F_REGS, state.0);
            vm.frame = Value::from_ref(cf);
            Ok(())
        });
    vm.heap.restore(mark);
    r?;
    suspend(vm, hal, ctl)
}

/// Stores a native's result where `deliver` would, without continuing:
/// register `ret` of the current frame, or `R1` of a continuation frame.
fn store_result(vm: &mut Vm, v: Value, ret: usize) {
    let f = vm.frame;
    if f.is_empty() {
        return;
    }
    let fr = f.heap_ref();
    if vm.heap.header(fr).flags() & FF_CONT != 0 {
        vm.heap.set_reg(fr, F_REGS + 1, v.0);
    } else if ret != RET_DISCARD {
        vm.heap.set_reg(fr, F_REGS + ret, v.0);
    }
}

/// Makes the resumer of generator `g` current again.
fn switch_to_resumer(vm: &mut Vm, g: Value) {
    vm.frame = vm.field(g, coro::cw::RESUMER);
    vm.coro = vm.field(g, coro::cw::PARENT);
    vm.set_field(g, coro::cw::RESUMER, Value::EMPTY);
    vm.set_field(g, coro::cw::PARENT, Value::EMPTY);
}

/// Generator `g` died with `exc`: its list stays pending, so reading past
/// what it produced throws `exc` again (as Rakudo does) instead of reading
/// as complete. A cancelled one just ends.
fn mark_died(vm: &mut Vm, g: Value, exc: Value) {
    if vm.coro_flag(g, coro::CF_CANCELLED) {
        return;
    }
    vm.set_coro_flag(g, coro::CF_DIED);
    // WANT is free once the generator is done.
    vm.set_field(g, coro::cw::WANT, exc);
}

/// A generator finished (or `died` with an exception): its list is
/// complete, and coroutines waiting for it retry.
fn finish_gen(vm: &mut Vm, g: Value, died: Option<Value>) {
    vm.set_coro_state(g, coro::state::DONE);
    let l = vm.field(g, coro::cw::TARGET);
    match died {
        Some(exc) => mark_died(vm, g, exc),
        None => {
            if vm.lazy_pending(l) && vm.lazy_gen(l).same(g) {
                vm.finish_lazy(l);
            }
        }
    }
    vm.wake_waiters(g, coro::cw::WAITERS);
}

/// The current chain returned `v` from its last frame.
fn finish_chain(vm: &mut Vm, v: Value) -> Finished {
    let c = vm.coro;
    if c.is_empty() || vm.coro_kind(c) == coro::ckind::ROOT {
        vm.coro = Value::EMPTY;
        vm.root_coro = Value::EMPTY;
        vm.busy = false;
        vm.last_result = v;
        return Finished::Root(v);
    }
    if vm.coro_kind(c) == coro::ckind::GEN {
        finish_gen(vm, c, None);
        switch_to_resumer(vm, c);
        return Finished::Resumer;
    }
    // A task: keep its Promise.
    vm.set_coro_state(c, coro::state::DONE);
    vm.coro = Value::EMPTY;
    let p = vm.field(c, coro::cw::TARGET);
    if vm.is_promise(p) {
        vm.promise_settle(p, coro::KEPT, v.decont());
    }
    Finished::Idle
}

/// The current chain was unwound past its last frame by `exc`.
fn chain_died(vm: &mut Vm, exc: Value) -> Finished {
    let c = vm.coro;
    if c.is_empty() || vm.coro_kind(c) == coro::ckind::ROOT {
        vm.coro = Value::EMPTY;
        vm.root_coro = Value::EMPTY;
        vm.busy = false;
        return Finished::Root(exc);
    }
    if vm.coro_kind(c) == coro::ckind::GEN {
        finish_gen(vm, c, Some(exc));
        switch_to_resumer(vm, c);
        return Finished::Resumer;
    }
    vm.set_coro_state(c, coro::state::DONE);
    vm.coro = Value::EMPTY;
    let p = vm.field(c, coro::cw::TARGET);
    if vm.exit_code.is_some() || !vm.is_promise(p) || vm.promise_sunk(p) {
        // `exit` inside a task ends the program, as in Rakudo; so does an
        // exception escaping a detached task (a Supply pump), which has
        // no Promise to break, or a `start` whose Promise was sunk.
        vm.reset_scheduler();
        return Finished::Root(exc);
    }
    vm.promise_settle(p, coro::BROKEN, exc);
    Finished::Idle
}

/// Parks the running coroutine (it is in a waiter list, the run queue or
/// the timer list already).
fn park_current(vm: &mut Vm) -> Flow {
    let c = vm.coro;
    if !c.is_empty() {
        vm.set_field(c, coro::cw::TOP, vm.frame);
        if vm.coro_state(c) != coro::state::READY {
            vm.set_coro_state(c, coro::state::PARKED);
        }
    }
    vm.frame = Value::EMPTY;
    vm.coro = Value::EMPTY;
    Flow::Idle
}

/// `take` suspended the running generator (its result is stored already):
/// back to the resumer, which retries what it was doing.
fn yield_gen(vm: &mut Vm, hal: &mut dyn Hal) -> Result<Flow, Ctl> {
    let g = vm.coro;
    if g.is_empty() || vm.coro_kind(g) != coro::ckind::GEN {
        return Err(vm.die_str("internal error: yield outside a generator"));
    }
    if vm.coro_flag(g, coro::CF_CANCELLED) {
        // Its list was assigned anew while it was busy: it ends here, and
        // its resumer retries (reading the list's new contents).
        drop_chain(vm, vm.frame);
        vm.frame = Value::EMPTY;
        finish_gen(vm, g, None);
        switch_to_resumer(vm, g);
        return deliver(vm, hal, Value::EMPTY, RET_DISCARD);
    }
    vm.set_field(g, coro::cw::TOP, vm.frame);
    vm.set_coro_state(g, coro::state::SUSPENDED);
    vm.wake_waiters(g, coro::cw::WAITERS);
    switch_to_resumer(vm, g);
    deliver(vm, hal, Value::EMPTY, RET_DISCARD)
}

/// Makes coroutine `c` current: starts its body or continues its chain.
fn resume(vm: &mut Vm, hal: &mut dyn Hal, c: Value) -> Result<Flow, Ctl> {
    vm.coro = c;
    vm.set_coro_state(c, coro::state::RUNNING);
    vm.stamp_epoch(c);
    let body = vm.field(c, coro::cw::BODY);
    if !body.is_empty() {
        let arg = vm.field(c, coro::cw::ARG);
        vm.set_field(c, coro::cw::BODY, Value::EMPTY);
        vm.set_field(c, coro::cw::ARG, Value::EMPTY);
        vm.frame = Value::EMPTY;
        let base = vm.req_roots.len();
        vm.req_roots.push(body);
        let npos = if arg.is_empty() { 0 } else { 1 };
        vm.req_roots.push(arg);
        let r = enter_frame(
            vm,
            body,
            ArgSrc::Roots {
                start: (base + 1) as u16,
                npos,
            },
            0,
        );
        vm.req_roots.truncate(base);
        r?;
        return Ok(Flow::Go);
    }
    vm.frame = vm.field(c, coro::cw::TOP);
    vm.set_field(c, coro::cw::TOP, Value::EMPTY);
    deliver(vm, hal, Value::EMPTY, RET_DISCARD)
}

/// Suspends the current operation for `ctl` (`Reify` or `Block`); the
/// current chain's top (a rewound instruction or a continuation) retries it
/// when the chain continues.
fn suspend(vm: &mut Vm, hal: &mut dyn Hal, ctl: Ctl) -> Result<Flow, Ctl> {
    let (l, want) = match ctl {
        Ctl::Block => return Ok(park_current(vm)),
        Ctl::Reify(l, want) => (l, want),
        _ => return Err(vm.die_str("internal error: bad suspension")),
    };
    if !vm.lazy_pending(l)
        || (want != crate::object::REIFY_EAGER && vm.list_len(l) >= want as usize)
    {
        // Nothing to wait for: retry at once.
        return deliver(vm, hal, Value::EMPTY, RET_DISCARD);
    }
    if want == crate::object::REIFY_ALL && vm.is_lazy_list(l) {
        return Err(vm.throw_bt(Bt::X_Cannot_Lazy, "Cannot eagerly reify a lazy list"));
    }
    let g = vm.lazy_gen(l);
    if vm.heap_kind(g) != kind::CORO {
        vm.finish_lazy(l);
        return deliver(vm, hal, Value::EMPTY, RET_DISCARD);
    }
    if !vm.field(g, coro::cw::TARGET).same(l) {
        return Err(vm.throw_bt(
            Bt::X_Seq_Consumed,
            "The iterator of this Seq is already in use/consumed by another Seq (you might solve this by adding .cache on usages of the Seq, or by assigning the Seq into an array)",
        ));
    }
    let w = want.min(crate::value::SMALL_INT_MAX as u32) as i32;
    let step = vm.coro_kind(g) == coro::ckind::STEP;
    match vm.coro_state(g) {
        coro::state::SUSPENDED if step => {
            // Run the step in this coroutine (a `take` in a `map` callback
            // reaches this coroutine's `gather`).
            let runner = vm.current_coro()?;
            vm.set_field(g, coro::cw::PARENT, runner);
            vm.set_coro_state(g, coro::state::RUNNING);
            vm.stamp_epoch(g);
            vm.set_field(g, coro::cw::WANT, Value::int(w));
            call_step(vm, hal, g)
        }
        coro::state::SUSPENDED => {
            vm.set_field(g, coro::cw::RESUMER, vm.frame);
            vm.set_field(g, coro::cw::PARENT, vm.coro);
            vm.set_field(g, coro::cw::WANT, Value::int(w));
            resume(vm, hal, g)
        }
        coro::state::DONE => {
            if vm.coro_flag(g, coro::CF_STALE) {
                return Err(vm.die_str(STALE_GEN));
            }
            if vm.coro_flag(g, coro::CF_DIED) {
                // Reading on after the generator died: its exception again.
                let exc = vm.field(g, coro::cw::WANT);
                if vm.is_exception(exc) {
                    return Err(Ctl::Throw(exc));
                }
                return Err(vm.die_str("This continuation has already been invoked"));
            }
            vm.finish_lazy(l);
            deliver(vm, hal, Value::EMPTY, RET_DISCARD)
        }
        _ => {
            if vm.coro_stale(g) {
                // Busy when the scheduler was reset: it can never continue.
                vm.set_coro_state(g, coro::state::DONE);
                vm.set_coro_flag(g, coro::CF_STALE);
                vm.set_field(g, coro::cw::WAITERS, Value::EMPTY);
                return Err(vm.die_str(STALE_GEN));
            }
            let own = if step {
                let runner = vm.field(g, coro::cw::PARENT);
                !runner.is_empty() && vm.in_current_chain(runner)
            } else {
                vm.in_current_chain(g)
            };
            if own {
                return Err(vm.die_str(
                    "Cannot reify a lazy list from inside its own generator (it is waiting for itself)",
                ));
            }
            // Another coroutine is running it: wait until it yields.
            let c = vm.current_coro()?;
            vm.add_waiter(g, coro::cw::WAITERS, c);
            Ok(park_current(vm))
        }
    }
}

const STALE_GEN: &str =
    "The generator of this lazy list was interrupted by an earlier error and cannot continue";

/// Picks the next coroutine to run when the current chain is EMPTY:
/// `None` once `vm.frame` is set, else the status for the port (`Done`
/// when the started code has finished, `NeedsEvent` when everything is
/// parked).
#[inline(never)]
fn schedule(vm: &mut Vm, hal: &mut dyn Hal) -> Option<Status> {
    loop {
        if !vm.frame.is_empty() {
            return None;
        }
        if !vm.busy {
            return Some(Status::Done(vm.last_result));
        }
        vm.poll_hal(hal);
        let Some(c) = vm.dequeue() else {
            return Some(Status::NeedsEvent);
        };
        match resume(vm, hal, c) {
            Ok(Flow::Go | Flow::Idle) => {}
            Ok(Flow::Yield) => return Some(Status::Yielded),
            Ok(Flow::Done(v)) => return Some(Status::Done(v)),
            Err(Ctl::Throw(e)) => {
                if let Some(st) = unwind(vm, None, e) {
                    return Some(st);
                }
            }
            Err(_) => return Some(internal_error(vm)),
        }
    }
}

#[inline(never)]
fn no_method(vm: &mut Vm, inv: Value, name: &[u8]) -> Ctl {
    let mut m = String::from("No such method '");
    m.push_str(core::str::from_utf8(name).unwrap_or("?"));
    m.push_str("' for invocant of type '");
    m.push_str(vm.class_name(vm.class_of(inv)));
    m.push('\'');
    vm.throw_bt(Bt::X_Method_NotFound, &m)
}

#[inline(always)]
fn resolve_method(vm: &mut Vm, ex: &Exec, inv: Value, e: u32) -> VmResult<Value> {
    let cls = vm.class_of(inv);
    let slot = op::ext_c(e);
    let c = vm.images[ex.img].caches[slot];
    if c.class == cls.0 && c.gen == vm.generation {
        return Ok(Value(c.target));
    }
    resolve_method_slow(vm, ex.img, cls, inv, e)
}

#[inline(never)]
fn resolve_method_slow(vm: &mut Vm, img: usize, cls: Value, inv: Value, e: u32) -> VmResult<Value> {
    let k = vm.images[img].view.constant(op::ext_k(e));
    let name = vm.rebase(img, k);
    let found = {
        let nb = vm.str_bytes(name);
        vm.find_method(cls, nb)
    };
    match found {
        Some(m) => {
            let gen = vm.generation;
            vm.images[img].caches[op::ext_c(e)] = crate::vm::Cache {
                class: cls.0,
                gen,
                target: m.0,
            };
            Ok(m)
        }
        None => {
            let nb: alloc::vec::Vec<u8> = vm.str_bytes(name).to_vec();
            Err(no_method(vm, inv, &nb))
        }
    }
}

// ---- argument binding --------------------------------------------------------

#[inline(never)]
fn type_check(vm: &mut Vm, ex: &Exec, w: u32, e: u32) -> VmResult<()> {
    let a = op::a(w);
    {
        let v = Value(vm.heap.word(ex.fr, F_REGS + a));
        let ty = Value(vm.heap.word(ex.fr, F_REGS + op::b(w)));
        if v.is_empty() {
            return Ok(());
        }
        let positional = ty.with_u(false).same(vm.classes[Bt::Positional as usize]);
        let associative = ty.with_u(false).same(vm.classes[Bt::Associative as usize]);
        if vm.type_matches(v, ty)
            // A Seq binds to `@` (Rakudo: PositionalBindFailover).
            || (positional && vm.class_of(v).same(vm.classes[Bt::Seq as usize]))
        {
            if positional {
                // A Seq bound to `@` is cached (it can be read again).
                vm.mark_cached(v.decont());
            }
            if positional || associative {
                // Binding to ``/`%x` removes the item container
                // (`for  -> ` iterates the row, not one item).
                vm.heap.set_reg(ex.fr, F_REGS + a, v.decont().0);
            }
            return Ok(());
        }
        let name = vm.image_const(ex.img, op::ext_k(e));
        let mut m = String::from("Type check failed in binding to parameter '");
        m.push_str(vm.str_of(name));
        m.push_str("'; expected ");
        m.push_str(vm.class_name(vm.class_of(ty)));
        m.push_str(" but got ");
        m.push_str(vm.class_name(vm.class_of(v)));
        let shown = vm.format(v, crate::fmt::Mode::Raku).unwrap_or_default();
        m.push_str(" (");
        m.push_str(&shown);
        m.push(')');
        return Err(vm.throw_bt(Bt::X_TypeCheck_Binding, &m));
    }
}

/// `RWPARAM`: the parameter in register `a` must hold a Scalar container.
#[inline(never)]
fn rw_param_check(vm: &mut Vm, ex: &Exec, a: usize, e: u32) -> VmResult<()> {
    if vm.kind_of(Value(vm.heap.word(ex.fr, F_REGS + a))) == kind::BOX {
        Ok(())
    } else {
        Err(rw_param_error(vm, ex, a, e))
    }
}

/// The error of `RWPARAM` (Rakudo's wording).
#[inline(never)]
fn rw_param_error(vm: &mut Vm, ex: &Exec, a: usize, e: u32) -> Ctl {
    let v = Value(vm.heap.word(ex.fr, F_REGS + a));
    let name = vm.image_const(ex.img, op::ext_k(e));
    let mut m = String::from("Parameter '");
    m.push_str(vm.str_of(name));
    m.push_str("' expects a writable container (variable) as an argument,\nbut got '");
    let shown = vm.format(v, crate::fmt::Mode::Gist).unwrap_or_default();
    m.push_str(&shown);
    m.push_str("' (");
    m.push_str(vm.class_name(vm.class_of(v)));
    m.push_str(") as a value without a container.");
    vm.throw_bt(Bt::X_Parameter, &m)
}

/// `TYPEASSIGN`: Nil resets a typed scalar to its type object; anything
/// else must match the declared type.
#[inline(never)]
fn type_assign(vm: &mut Vm, ex: &Exec, w: u32, e: u32) -> VmResult<()> {
    let a = op::a(w);
    let v = Value(vm.heap.word(ex.fr, F_REGS + a));
    let ty = Value(vm.heap.word(ex.fr, F_REGS + op::b(w)));
    if v == Value::NIL {
        vm.heap.set_reg(ex.fr, F_REGS + a, ty.0);
        return Ok(());
    }
    if vm.type_matches(v, ty) {
        return Ok(());
    }
    if vm.is_failure(v) {
        // Assigning a Failure to a typed variable throws it.
        return vm.check_failure(v).map(|_| ());
    }
    let name = vm.image_const(ex.img, op::ext_k(e));
    let mut m = String::from("Type check failed in assignment to ");
    m.push_str(vm.str_of(name));
    m.push_str("; expected ");
    m.push_str(vm.class_name(vm.class_of(ty)));
    m.push_str(" but got ");
    m.push_str(vm.class_name(vm.class_of(v)));
    let shown = vm.format(v, crate::fmt::Mode::Raku).unwrap_or_default();
    m.push_str(" (");
    m.push_str(&shown);
    m.push(')');
    Err(vm.throw_bt(Bt::X_TypeCheck_Assignment, &m))
}

/// `NCOERCE`: the native store coercion of `R[A]`, in place.
#[inline(never)]
fn ncoerce(vm: &mut Vm, ex: &Exec, w: u32, e: u32) -> VmResult<()> {
    let a = op::a(w);
    let v = Value(vm.heap.word(ex.fr, F_REGS + a));
    let name = vm.image_const(ex.img, op::ext_k(e));
    let x = vm.native_store(op::b(w) as u8, v, name)?;
    vm.heap.set_reg(ex.fr, F_REGS + a, x.0);
    Ok(())
}

/// `MMIOREAD`/`MMIOWRITE`: one register access (ADR 0011).
#[inline(never)]
fn mmio_op(vm: &mut Vm, hal: &mut dyn Hal, ex: &Exec, w: u32, e: u32) -> VmResult<()> {
    let (a, b) = (op::a(w), op::b(w));
    let signed = op::c(w) as u8 & bytecode::op::MMIO_SIGNED != 0;
    let reg = vm.image_const(ex.img, op::ext_k(e));
    let off = op::ext_c(e) as u32;
    if op::op_byte(w) == MMIOREAD {
        let inv = Value(vm.heap.word(ex.fr, F_REGS + b));
        let v = vm.mmio_access(hal, inv, off, reg, signed, None)?;
        vm.heap.set_reg(ex.fr, F_REGS + a, v.0);
    } else {
        let inv = Value(vm.heap.word(ex.fr, F_REGS + a));
        let v = Value(vm.heap.word(ex.fr, F_REGS + b));
        let x = crate::mmio::mmio_write_value(vm, hal, inv, off, reg, signed, v)?;
        vm.heap.set_reg(ex.fr, F_REGS + b, x.0);
    }
    Ok(())
}

#[inline(never)]
fn arg_op(vm: &mut Vm, ex: &Exec, w: u32) -> VmResult<()> {
    let args = Value(vm.heap.word(ex.fr, F_REGS));
    let a = op::a(w);
    if vm.heap_kind(args) != kind::ARGS {
        return Err(vm.die_str("internal error: no argument object"));
    }
    let list = vm.field(args, 0);
    let named = vm.field(args, 1);
    match op::op_byte(w) {
        ARGPOS => {
            let i = op::b(w);
            let v = if i < vm.list_len(list) {
                vm.list_get(list, i)
            } else {
                Value::EMPTY
            };
            vm.heap.set_reg(ex.fr, F_REGS + a, v.0);
        }
        ARGNAMED => {
            let name = vm.image_const(ex.img, op::bx(w));
            let mut v = Value::EMPTY;
            if !named.is_empty() {
                let found = {
                    let nb = vm.str_bytes(name);
                    (0..vm.hash_used(named)).find(|&i| {
                        let (k, _) = vm.hash_slot(named, i);
                        !k.is_empty() && vm.str_bytes(k) == nb
                    })
                };
                if let Some(i) = found {
                    v = vm.hash_slot(named, i).1;
                    let m = vm.field(args, 2).as_int();
                    if i < 30 {
                        vm.set_field(args, 2, Value::int(m | 1 << i));
                    }
                }
            }
            vm.heap.set_reg(ex.fr, F_REGS + a, v.0);
        }
        ARGSLURPY => {
            let from = op::b(w);
            let arr = vm.new_array()?;
            vm.heap.set_reg(ex.fr, F_REGS + a, arr.0);
            let n = vm.list_len(list);
            for i in from..n {
                let v = vm.list_get(list, i);
                vm.flatten_into(arr, v, true)?;
            }
        }
        ARGREST => {
            let from = op::b(w);
            let n = vm.list_len(list);
            let rest = vm.new_list_cap(0, n.saturating_sub(from))?;
            for i in from..n {
                let v = vm.list_get(list, i);
                vm.list_set_raw(rest, i - from, v);
            }
            vm.set_field(rest, 1, Value::int(n.saturating_sub(from) as i32));
            vm.heap.set_reg(ex.fr, F_REGS + a, rest.0);
        }
        ARGSLURPYHASH => {
            let h = vm.new_hash(4)?;
            vm.heap.set_reg(ex.fr, F_REGS + a, h.0);
            if !named.is_empty() {
                let matched = vm.field(args, 2).as_int();
                for i in 0..vm.hash_used(named) {
                    let (k, v) = vm.hash_slot(named, i);
                    if k.is_empty() || (i < 30 && matched & (1 << i) != 0) {
                        continue;
                    }
                    vm.hash_set(h, k, v)?;
                }
            }
        }
        _ => {
            // ARGCHECK min max flags
            let (min, max, flags) = (a, op::b(w), op::c(w) as u8);
            let n = vm.list_len(list);
            if n < min {
                return Err(arity_error(vm, true, min, n));
            }
            if max != ARGCHECK_UNLIMITED as usize && n > max {
                return Err(arity_error(vm, false, max, n));
            }
            if flags & ARGCHECK_ANY_NAMED == 0 && !named.is_empty() {
                let matched = vm.field(args, 2).as_int();
                for i in 0..vm.hash_used(named) {
                    let (k, _) = vm.hash_slot(named, i);
                    if !k.is_empty() && (i >= 30 || matched & (1 << i) == 0) {
                        let mut m = String::from("Unexpected named argument '");
                        m.push_str(vm.str_of(k));
                        m.push_str("' passed");
                        return Err(vm.die_str(&m));
                    }
                }
            }
        }
    }
    Ok(())
}

// ---- attributes -----------------------------------------------------------------

#[inline(never)]
fn attr_op(vm: &mut Vm, ex: &Exec, w: u32, e: u32) -> VmResult<()> {
    let a = op::a(w);
    let b = op::b(w);
    let obj = Value(vm.heap.word(
        ex.fr,
        F_REGS + if op::op_byte(w) == GETATTR { b } else { a },
    ));
    if vm.heap_kind(obj) != kind::INSTANCE {
        let mut m = String::from("Cannot look up attributes in a ");
        m.push_str(vm.class_name(vm.class_of(obj)));
        m.push_str(" type object");
        return Err(vm.die_str(&m));
    }
    let cls = vm.class_of(obj);
    let slot_i = op::ext_c(e);
    let c = vm.images[ex.img].caches[slot_i];
    // A cache hit is trusted only if it names an attribute slot inside
    // this instance (defence in depth against crafted images).
    let hit = c.class == cls.0
        && c.gen == vm.generation
        && Value(c.target).is_small_int()
        && Value(c.target).as_int() >= 0
        && 1 + (Value(c.target).as_int() as usize) < vm.heap.payload_words(obj.heap_ref());
    let slot = if hit {
        Value(c.target).as_int() as usize
    } else {
        let name = vm.image_const(ex.img, op::ext_k(e));
        let found = {
            let nb = vm.str_bytes(name);
            vm.attr_slot(cls, nb)
        };
        match found {
            Some(s) => {
                let gen = vm.generation;
                vm.images[ex.img].caches[slot_i] = crate::vm::Cache {
                    class: cls.0,
                    gen,
                    target: Value::int(s as i32).0,
                };
                s
            }
            None => {
                let mut m = String::from("Attribute ");
                m.push_str(vm.str_of(name));
                m.push_str(" not declared in class ");
                m.push_str(vm.class_name(cls));
                return Err(vm.die_str(&m));
            }
        }
    };
    if op::op_byte(w) == GETATTR {
        let mut v = vm.field(obj, 1 + slot);
        if v.is_empty() {
            v = vm.type_object(Bt::Any);
        }
        vm.heap.set_reg(ex.fr, F_REGS + a, v.0);
    } else {
        let v = Value(vm.heap.word(ex.fr, F_REGS + b));
        vm.set_field(obj, 1 + slot, v.itemized());
    }
    Ok(())
}

// ---- operators needing user code -------------------------------------------------

/// `.Str` that may request a user `Str` method (final position only).
pub(crate) fn to_str_or_call(vm: &mut Vm, x: Value) -> VmResult<Value> {
    if x.is_small_int() || vm.heap_kind(x) == kind::RANGE || vm.boxed_int_of(x).is_some() {
        return vm.str_value(x);
    }
    let s = vm.format(x, crate::fmt::Mode::Str)?;
    vm.new_string(s)
}

fn concat_op(vm: &mut Vm, x: Value, y: Value) -> VmResult<Value> {
    let sx = match str_operand(vm, x) {
        Ok(s) => s,
        Err(Ctl::Call(mut req)) => {
            req.cont = Some((CONT_CONCAT_L, y));
            return Err(Ctl::Call(req));
        }
        Err(e) => return Err(e),
    };
    let mark = vm.heap.save();
    vm.root(sx.0)?;
    let sy = str_operand(vm, y);
    vm.heap.restore(mark);
    match sy {
        Ok(sy) => vm.concat(sx, sy),
        Err(Ctl::Call(mut req)) => {
            req.cont = Some((CONT_CONCAT_R, sx));
            Err(Ctl::Call(req))
        }
        Err(e) => Err(e),
    }
}

fn str_operand(vm: &mut Vm, x: Value) -> VmResult<Value> {
    if vm.is_str(x) || vm.is_int(x) {
        return vm.str_value(x);
    }
    to_str_or_call(vm, x)
}

/// Continuation id: left operand of `~` stringified; state = right operand.
pub(crate) const CONT_CONCAT_L: u16 = 0;
/// Continuation id: right operand stringified; state = left string.
pub(crate) const CONT_CONCAT_R: u16 = 1;

pub(crate) fn cont_concat_l(
    vm: &mut Vm,
    _h: &mut dyn Hal,
    state: Value,
    result: Value,
) -> VmResult<Value> {
    concat_op(vm, result, state)
}

pub(crate) fn cont_concat_r(
    vm: &mut Vm,
    _h: &mut dyn Hal,
    state: Value,
    result: Value,
) -> VmResult<Value> {
    let r = str_operand(vm, result)?;
    vm.concat(state, r)
}

// ---- smartmatch ----------------------------------------------------------------

fn smartmatch(vm: &mut Vm, x: Value, y: Value) -> VmResult<Value> {
    if y.is_type_object() {
        return Ok(Value::bool(vm.type_matches(x, y)));
    }
    if y == Value::TRUE || y == Value::FALSE {
        return Ok(y);
    }
    if y == Value::NIL {
        let d = vm.defined(x);
        return Ok(Value::bool(!d));
    }
    if y.same(vm.wk.whatever) {
        return Ok(Value::TRUE);
    }
    if vm.is_str(y) {
        if !vm.defined(x) {
            return Ok(Value::FALSE);
        }
        return vm.str_eq(x, y).map(Value::bool);
    }
    if vm.is_int(y) || vm.num_of(y).is_some() {
        if !vm.defined(x) {
            return Ok(Value::FALSE);
        }
        if vm.is_str(x) {
            if let crate::ops::ParsedNum::Bad(_) = crate::ops::parse_numeric(vm.str_of(x)) {
                return Ok(Value::FALSE);
            }
        }
        if vm.heap_kind(x) == kind::INSTANCE {
            return Ok(Value::FALSE);
        }
        return vm
            .num_cmp(x, y)
            .map(|o| Value::bool(o == Some(core::cmp::Ordering::Equal)));
    }
    match vm.kind_of(y) {
        kind::RANGE => vm.range_contains(y, x).map(Value::bool),
        kind::HASH => {
            let k = vm.str_value(x)?;
            let e = vm.hash_exists(y, vm.str_bytes(k));
            Ok(Value::bool(e))
        }
        kind::LIST => vm.eqv(x.decont(), y.decont()).map(Value::bool),
        kind::FAILURE => Err(vm.check_failure(y).err().unwrap_or(Ctl::Throw(y))),
        _ => Ok(Value::bool(vm.identical(x, y))),
    }
}

// ---- lists ---------------------------------------------------------------------

fn build_list(vm: &mut Vm, fr: Ref, b: usize, c: usize, flags: u8) -> VmResult<Value> {
    let l = vm.new_list_cap(flags, c)?;
    let mark = vm.heap.save();
    vm.root(l.0)?;
    let mut r = Ok(());
    for i in 0..c {
        let v = Value(vm.heap.word(fr, F_REGS + b + i));
        r = vm.append_slipping(l, v, flags & LF_ARRAY != 0);
        if r.is_err() {
            break;
        }
    }
    vm.heap.restore(mark);
    r.map(|_| l)
}

fn build_hash(vm: &mut Vm, fr: Ref, b: usize, c: usize) -> VmResult<Value> {
    // Collect the initializer items (one list argument is iterated).
    let items = vm.new_list_cap(0, c)?;
    let mark = vm.heap.save();
    vm.root(items.0)?;
    let mut r = Ok(());
    if c == 1 {
        let v = Value(vm.heap.word(fr, F_REGS + b));
        r = vm.assign_items(items, v);
    } else {
        for i in 0..c {
            let v = Value(vm.heap.word(fr, F_REGS + b + i));
            r = vm.append_slipping(items, v, false);
            if r.is_err() {
                break;
            }
        }
    }
    let h = r.and_then(|_| vm.new_hash(c.max(4)));
    let res = match h {
        Ok(h) => {
            vm.root(h.0)?;
            vm.hash_store_items(h, items).map(|_| h)
        }
        Err(e) => Err(e),
    };
    vm.heap.restore(mark);
    res
}

fn list_context(vm: &mut Vm, x: Value) -> VmResult<Value> {
    let d = x.decont();
    match vm.kind_of(d) {
        kind::LIST => {
            if vm.lazy_pending(d) {
                // `@$seq` caches a lazy Seq (Rakudo: `.cache`); cold.
                return Err(Ctl::Call(CallReq::method(d, "cache", &[], None)));
            }
            Ok(d)
        }
        kind::RANGE | kind::HASH => Ok(d),
        kind::SLIP => Ok(vm.field(d, 0)),
        _ => {
            if x == Value::EMPTY_SLIP || x == Value::NIL {
                return vm.new_list_cap(0, 0);
            }
            vm.new_list_from(0, &[x])
        }
    }
}

fn make_slip(vm: &mut Vm, x: Value) -> VmResult<Value> {
    let d = x.decont();
    let l = match vm.kind_of(d) {
        kind::LIST => d,
        kind::SLIP => return Ok(d),
        kind::RANGE | kind::HASH => {
            let l = vm.new_list_cap(0, 4)?;
            let mark = vm.heap.save();
            vm.root(l.0)?;
            let r = vm.assign_items(l, d);
            vm.heap.restore(mark);
            r?;
            l
        }
        _ => {
            if x == Value::EMPTY_SLIP || x == Value::NIL {
                return Ok(Value::EMPTY_SLIP);
            }
            vm.new_list_from(0, &[x])?
        }
    };
    vm.new_slip(l)
}

fn vivify(vm: &mut Vm, t: Value, i: Value, ext: u8) -> VmResult<Value> {
    let cur = if ext & VIV_ASSOC != 0 {
        vm.key_value(t, i)?
    } else {
        vm.index_value(t, i)?
    };
    if vm.defined(cur) {
        return Ok(cur);
    }
    let fresh = if ext & VIV_HASH != 0 {
        vm.new_hash(4)?
    } else {
        vm.new_array()?
    };
    let mark = vm.heap.save();
    vm.root(fresh.0)?;
    let r = if ext & VIV_ASSOC != 0 {
        vm.set_key(t, i, fresh)
    } else {
        vm.set_index(t, i, fresh)
    };
    vm.heap.restore(mark);
    r.map(|_| fresh)
}

impl Vm {
    /// Appends `v` to list `l`, flattening Slips; Array elements are
    /// itemized. `l` must be rooted.
    pub fn append_slipping(&mut self, l: Value, v: Value, itemize: bool) -> VmResult<()> {
        if v == Value::EMPTY_SLIP {
            return Ok(());
        }
        if self.heap_kind(v) == kind::SLIP {
            let inner = self.field(v, 0);
            self.need_all(inner)?;
            for j in 0..self.list_len(inner) {
                let x = self.list_get(inner, j);
                self.list_push(l, if itemize { x.itemized() } else { x })?;
            }
            return Ok(());
        }
        self.list_push(l, if itemize { v.itemized() } else { v })
    }

    /// Appends to `l` the items list assignment takes from `v` (the
    /// single-argument rule: a non-itemized list, range, hash or slip
    /// contributes its elements; anything else is one item). `l` and `v`
    /// must be rooted.
    pub fn assign_items(&mut self, l: Value, v: Value) -> VmResult<()> {
        if v.is_itemized() {
            return self.list_push(l, v);
        }
        match self.kind_of(v) {
            kind::LIST => {
                self.need_all(v)?;
                let n = self.list_len(v);
                for i in 0..n {
                    let x = self.list_get(v, i);
                    self.append_slipping(l, x, false)?;
                }
                Ok(())
            }
            kind::SLIP => self.assign_items(l, self.field(v, 0)),
            kind::RANGE => self.range_push_into(l, v),
            kind::HASH => {
                for i in 0..self.hash_used(v) {
                    let (k, x) = self.hash_slot(v, i);
                    if k.is_empty() {
                        continue;
                    }
                    let p = self.new_pair(k, x)?;
                    self.list_push(l, p)?;
                }
                Ok(())
            }
            _ => {
                if v == Value::EMPTY_SLIP {
                    return Ok(());
                }
                self.list_push(l, v)
            }
        }
    }

    /// Flattens `v` into `l` (slurpy `*@`): non-itemized lists, ranges,
    /// slips and hashes recursively; itemized values stay whole.
    pub fn flatten_into(&mut self, l: Value, v: Value, itemize: bool) -> VmResult<()> {
        let mark = self.heap.save();
        self.root(l.0)?;
        self.root(v.0)?;
        let r = self.flatten_inner(l, v, itemize, 0);
        self.heap.restore(mark);
        r
    }

    fn flatten_inner(&mut self, l: Value, v: Value, itemize: bool, depth: u32) -> VmResult<()> {
        if depth > crate::ops::MAX_NEST {
            return Err(self.too_deep());
        }
        if depth > 0 && self.stack_low() {
            return Err(self.too_deep_for_stack());
        }
        if v.is_itemized() {
            return self.list_push(l, v);
        }
        match self.kind_of(v) {
            kind::LIST => {
                self.need_all(v)?;
                // Array elements live in containers: they are items and are
                // not flattened further (`[1, [2, 3]].flat` has 2 elements).
                let arr = self.is_array(v);
                for i in 0..self.list_len(v) {
                    let x = self.list_get(v, i);
                    let x = if arr { x.itemized() } else { x };
                    self.flatten_inner(l, x, itemize, depth + 1)?;
                }
                Ok(())
            }
            kind::SLIP => self.flatten_inner(l, self.field(v, 0), itemize, depth + 1),
            kind::RANGE => {
                if let Some((lo, hi)) = self.int_range_bounds(v) {
                    // Int ranges stream their elements: no temporaries.
                    return self.push_int_range(l, lo, hi);
                }
                self.flatten_via_tmp(l, v, itemize)
            }
            kind::HASH => self.flatten_via_tmp(l, v, itemize),
            _ => {
                if v == Value::EMPTY_SLIP {
                    return Ok(());
                }
                self.list_push(l, if itemize { v.itemized() } else { v })
            }
        }
    }

    /// Flattens a Hash or non-Int Range through one rooted temporary list
    /// (popped again before returning, so the root stack does not grow
    /// with the number of such elements).
    fn flatten_via_tmp(&mut self, l: Value, v: Value, itemize: bool) -> VmResult<()> {
        let tmp = self.new_list_cap(0, 4)?;
        let mark = self.heap.save();
        self.root(tmp.0)?;
        let mut r = self.assign_items(tmp, v);
        if r.is_ok() {
            for i in 0..self.list_len(tmp) {
                let x = self.list_get(tmp, i);
                r = self.list_push(l, if itemize { x.itemized() } else { x });
                if r.is_err() {
                    break;
                }
            }
        }
        self.heap.restore(mark);
        r
    }

    /// Stores hash initializer items (pairs, or keys and values
    /// alternating) into `h`. Both must be rooted.
    pub fn hash_store_items(&mut self, h: Value, items: Value) -> VmResult<()> {
        let n = self.list_len(items);
        let mut i = 0;
        while i < n {
            let x = self.list_get(items, i).decont();
            match self.kind_of(x) {
                kind::PAIR => {
                    let k = self.str_value(self.pair_key(x))?;
                    let mark = self.heap.save();
                    self.root(k.0)?;
                    let v = self.pair_value(x);
                    let r = self.hash_set(h, k, v.itemized());
                    self.heap.restore(mark);
                    r?;
                    i += 1;
                }
                kind::HASH => {
                    for s in 0..self.hash_used(x) {
                        let (k, v) = self.hash_slot(x, s);
                        if !k.is_empty() {
                            self.hash_set(h, k, v)?;
                        }
                    }
                    i += 1;
                }
                _ => {
                    if i + 1 >= n {
                        return Err(self.die_str(
                            "Odd number of elements found where hash initializer expected",
                        ));
                    }
                    let k = self.str_value(x)?;
                    let mark = self.heap.save();
                    self.root(k.0)?;
                    let v = self.list_get(items, i + 1);
                    let r = self.hash_set(h, k, v.itemized());
                    self.heap.restore(mark);
                    r?;
                    i += 2;
                }
            }
        }
        Ok(())
    }

    /// List assignment into an Array or Hash (`@a = ...`, `%h = ...`).
    pub fn store(&mut self, target: Value, v: Value) -> VmResult<()> {
        let items = self.new_list_cap(0, 4)?;
        let mark = self.heap.save();
        self.root(items.0)?;
        let r = self.store_inner(target, v, items);
        self.heap.restore(mark);
        r
    }

    fn store_inner(&mut self, target: Value, v: Value, items: Value) -> VmResult<()> {
        if self.is_array(target) && !v.is_itemized() && self.lazy_source(v) {
            // `my @a = 1, 1, * + * ... *`: the Array becomes lazy.
            return self.store_lazy(target, v);
        }
        self.assign_items(items, v)?;
        match self.kind_of(target) {
            kind::LIST if self.is_array(target) => {
                let n = self.list_len(items);
                self.unlazy(target);
                self.list_set_len(target, 0, Value::EMPTY)?;
                for i in 0..n {
                    let x = self.list_get(items, i);
                    let x = if x == Value::NIL {
                        self.type_object(Bt::Any)
                    } else {
                        x
                    };
                    self.list_push(target, x.itemized())?;
                }
                Ok(())
            }
            kind::HASH if self.is_map(target) => Err(self.immutable_error(target)),
            kind::HASH => {
                self.hash_clear(target);
                self.hash_store_items(target, items)
            }
            _ => Err(self.die_str("Cannot assign to an immutable value")),
        }
    }

    /// True for an `.is-lazy` source that list assignment must not reify:
    /// a pending `.is-lazy` list or an infinite Range.
    fn lazy_source(&self, v: Value) -> bool {
        match self.kind_of(v) {
            kind::LIST => self.lazy_pending(v) && self.is_lazy_list(v),
            kind::RANGE => matches!(self.range_bounds_inf(v), Some((_, _, true))),
            _ => false,
        }
    }

    /// Makes the Array `target` lazy, filled on demand from `v` (a step
    /// generator reading an iterator over `v`).
    fn store_lazy(&mut self, target: Value, v: Value) -> VmResult<()> {
        self.unlazy(target);
        self.list_set_len(target, 0, Value::EMPTY)?;
        self.store_lazy_array(target, v)
    }

    // ---- subscripts -----------------------------------------------------------

    /// `t[i]` (with slices for list/range indices and `*`).
    pub fn index_value(&mut self, t: Value, i: Value) -> VmResult<Value> {
        let t = self.check_failure(t)?;
        if i == self.wk.whatever {
            return self.index_all(t);
        }
        let k = self.kind_of(i.decont());
        if !i.is_itemized() && (k == kind::LIST || k == kind::RANGE) {
            // Slice.
            let idx = self.new_list_cap(0, 4)?;
            let mark = self.heap.save();
            self.root(idx.0)?;
            let r = self.slice_inner(t, i, idx);
            self.heap.restore(mark);
            return r;
        }
        let n = match self.to_numeric(i)? {
            crate::ops::Numeric::I(n) => n,
            crate::ops::Numeric::F(f) => crate::fmath::floor(f) as i64,
        };
        if n < 0 {
            let mut m = String::from("Index out of range. Is: ");
            crate::numfmt::push_i64(&mut m, n);
            m.push_str(", should be in 0..^Inf");
            return Err(self.throw_bt(Bt::X_OutOfRange, &m));
        }
        let n64 = n;
        // The same on every target: 2**32 must not wrap to 0 on the board.
        let n = crate::ops::clamp_count(n);
        let any = self.type_object(Bt::Any);
        match self.kind_of(t) {
            kind::LIST => {
                if n < self.list_len(t) {
                    let v = self.list_get(t, n);
                    Ok(if v.is_empty() { any } else { v })
                } else {
                    self.need_elems(t, n + 1)?;
                    Ok(any)
                }
            }
            kind::RANGE => {
                if let Some((lo, hi, inf)) = self.range_bounds_inf(t) {
                    return match lo.checked_add(n64) {
                        Some(x) if x <= hi => self.int_result(x),
                        // No upper end: the element exists, but it does
                        // not fit a 64-bit Int (`(2**62..*)[2**62]`, or
                        // any element of `MAX^..*`).
                        _ if inf => Err(self.overflow(if hi < lo {
                            crate::ops::Overflow::Unary("succ", lo)
                        } else {
                            crate::ops::Overflow::Op("+", lo, n64)
                        })),
                        _ => Ok(any),
                    };
                }
                let items = self.range_list(t)?;
                Ok(if n < self.list_len(items) {
                    self.list_get(items, n)
                } else {
                    any
                })
            }
            kind::SLIP => self.index_value(self.field(t, 0), i),
            _ => {
                if !self.defined(t) {
                    return Ok(any);
                }
                Ok(if n == 0 { t } else { any })
            }
        }
    }

    /// True if subscript `i` selects a slice: a non-itemized List, Seq or
    /// Range (`@a[@idx]`, `@a[^2]`, `%h<a b>`, `%h{@keys}`).
    pub fn is_slice_key(&self, i: Value) -> bool {
        !i.is_itemized() && matches!(self.kind_of(i), kind::LIST | kind::RANGE)
    }

    /// Appends the indices a positional slice key selects to `idx` (rooted
    /// with `t` and `i`): a Range with an infinite end stops at the end of
    /// `t` (`@a[2..*]`).
    fn positional_keys(&mut self, t: Value, i: Value, idx: Value) -> VmResult<()> {
        let i = i.decont();
        if self.heap_kind(i) == kind::RANGE {
            if let Some((lo, _, inf)) = self.range_bounds_inf(i) {
                if inf {
                    self.need_all(t)?;
                    let end = match self.kind_of(t) {
                        kind::LIST => self.list_len(t) as i64 - 1,
                        _ => 0,
                    };
                    return self.push_int_range(idx, lo, end);
                }
            }
        }
        self.assign_items(idx, i)
    }

    /// Slice assignment `t[keys] = v` / `t{keys} = v`: the items of `v` are
    /// assigned to the selected elements in order (missing ones get Nil).
    pub fn assign_slice(&mut self, t: Value, keys: Value, v: Value, assoc: bool) -> VmResult<()> {
        let ks = self.new_list_cap(0, 4)?;
        let mark = self.heap.save();
        self.root(ks.0)?;
        self.root(t.0)?;
        self.root(keys.0)?;
        self.root(v.0)?;
        let r = self.assign_slice_inner(t, keys, v, assoc, ks);
        self.heap.restore(mark);
        r
    }

    fn assign_slice_inner(
        &mut self,
        t: Value,
        keys: Value,
        v: Value,
        assoc: bool,
        ks: Value,
    ) -> VmResult<()> {
        if assoc {
            self.assign_items(ks, keys.decont())?;
        } else {
            self.positional_keys(t, keys, ks)?;
        }
        let vs = self.new_list_cap(0, self.list_len(ks))?;
        self.root(vs.0)?;
        self.assign_items(vs, v)?;
        for j in 0..self.list_len(ks) {
            let k = self.list_get(ks, j);
            let x = if j < self.list_len(vs) {
                self.list_get(vs, j)
            } else {
                Value::NIL
            };
            if assoc {
                self.set_key(t, k, x)?;
            } else {
                self.set_index(t, k, x)?;
            }
        }
        Ok(())
    }

    fn slice_inner(&mut self, t: Value, i: Value, idx: Value) -> VmResult<Value> {
        self.positional_keys(t, i, idx)?;
        if self.lazy_pending(t) {
            // Reify up to the largest index at once (not one retry each).
            let max = (0..self.list_len(idx))
                .filter_map(|j| self.list_get(idx, j).to_small_int())
                .max()
                .unwrap_or(-1);
            if max >= 0 {
                self.need_elems(t, max as usize + 1)?;
            }
        }
        let out = self.new_list_cap(0, self.list_len(idx))?;
        self.root(out.0)?;
        let n = self.list_len(idx);
        // Lazy ranges past the end stop at the end (`@a[2..*]`).
        for j in 0..n {
            let x = self.list_get(idx, j);
            let v = self.index_value(t, x)?;
            self.list_push(out, v)?;
        }
        Ok(out)
    }

    fn index_all(&mut self, t: Value) -> VmResult<Value> {
        match self.kind_of(t) {
            kind::LIST => {
                self.need_all(t)?;
                let items = self.list_items(t);
                self.new_list_from(0, &items)
            }
            _ => self.new_list_from(0, &[t]),
        }
    }

    /// `t[i] = v` on an Array.
    pub fn set_index(&mut self, t: Value, i: Value, v: Value) -> VmResult<()> {
        if self.is_slice_key(i) {
            return self.assign_slice(t, i, v, false);
        }
        // A container assigned Nil holds its default (Any).
        let v = if v == Value::NIL {
            self.type_object(Bt::Any)
        } else {
            v
        };
        if !self.is_array(t) {
            if self.is_list(t) {
                return Err(self.immutable_error(t));
            }
            let mut m = String::from("Cannot assign to an element of a ");
            m.push_str(self.class_name(self.class_of(t)));
            return Err(self.die_str(&m));
        }
        let n = match self.to_numeric(i)? {
            crate::ops::Numeric::I(n) => n,
            crate::ops::Numeric::F(f) => crate::fmath::floor(f) as i64,
        };
        if n < 0 {
            return Err(self.throw_bt(Bt::X_OutOfRange, "Index out of range. Is negative"));
        }
        let n = crate::ops::clamp_count(n);
        self.need_elems(t, n + 1)?;
        if n >= self.list_len(t) {
            let mark = self.heap.save();
            self.root(t.0)?;
            self.root(v.0)?;
            let r = self.list_set_len(t, n + 1, Value::EMPTY);
            self.heap.restore(mark);
            r?;
        }
        self.list_set_raw(t, n, v.itemized());
        Ok(())
    }

    /// `t{k}` (slices for list keys).
    pub fn key_value(&mut self, t: Value, k: Value) -> VmResult<Value> {
        let t = self.check_failure(t)?;
        let any = self.type_object(Bt::Any);
        if !k.is_itemized() && self.kind_of(k) == kind::LIST {
            let out = self.new_list_cap(0, self.list_len(k))?;
            let mark = self.heap.save();
            self.root(out.0)?;
            let mut r = Ok(());
            for j in 0..self.list_len(k) {
                let x = self.list_get(k, j);
                r = self.key_value(t, x).and_then(|v| self.list_push(out, v));
                if r.is_err() {
                    break;
                }
            }
            self.heap.restore(mark);
            return r.map(|_| out);
        }
        match self.kind_of(t) {
            kind::HASH => {
                let ks = self.str_value(k)?;
                let v = {
                    let kb = self.str_bytes(ks);
                    self.hash_get(t, kb)
                };
                Ok(v.unwrap_or(any))
            }
            kind::PAIR => {
                let ks = self.str_value(k)?;
                let key = self.pair_key(t);
                if self.str_eq(key, ks)? {
                    Ok(self.pair_value(t))
                } else {
                    Ok(any)
                }
            }
            _ => {
                if !self.defined(t) {
                    return Ok(any);
                }
                let mut m = String::from("Type ");
                m.push_str(self.class_name(self.class_of(t)));
                m.push_str(" does not support associative indexing.");
                Err(self.die_str(&m))
            }
        }
    }

    /// `t{k} = v` on a Hash.
    pub fn set_key(&mut self, t: Value, k: Value, v: Value) -> VmResult<()> {
        if self.is_slice_key(k) {
            return self.assign_slice(t, k, v, true);
        }
        let v = if v == Value::NIL {
            self.type_object(Bt::Any)
        } else {
            v
        };
        if !self.is_hash(t) {
            let mut m = String::from("Cannot assign to a key of a ");
            m.push_str(self.class_name(self.class_of(t)));
            return Err(self.die_str(&m));
        }
        let ks = self.str_value(k)?;
        let mark = self.heap.save();
        self.root(ks.0)?;
        let r = self.hash_set(t, ks, v.itemized());
        self.heap.restore(mark);
        r.map(|_| ())
    }

    // ---- iteration -------------------------------------------------------------

    /// An iterator over `v` (`for`): itemized values and scalars are one
    /// item; lists, ranges, hashes (pairs) and slips their elements.
    #[inline(always)]
    pub fn make_iter(&mut self, v: Value) -> VmResult<Value> {
        let (mode, src, pos, end) = if v.is_itemized() {
            (iter_mode::ONE, v, 0, 0)
        } else {
            match self.kind_of(v) {
                kind::LIST => (iter_mode::LIST, v, 0, 0),
                kind::SLIP => (iter_mode::LIST, self.field(v, 0), 0, 0),
                kind::HASH => (iter_mode::HASH, v, 0, 0),
                kind::RANGE => match self.range_bounds_inf(v) {
                    Some((lo, hi, false))
                        if (SMALL_INT_MIN..SMALL_INT_MAX).contains(&lo)
                            && (SMALL_INT_MIN..SMALL_INT_MAX).contains(&hi) =>
                    {
                        // Small bounds: the fast mode.
                        (iter_mode::INT_RANGE, Value::EMPTY, lo as i32, hi as i32)
                    }
                    Some((lo, hi, inf)) => return self.new_int64_iter(lo, hi, inf),
                    None => {
                        let l = self.new_list_cap(0, 4)?;
                        let mark = self.heap.save();
                        self.root(l.0)?;
                        let r = self.assign_items(l, v);
                        self.heap.restore(mark);
                        r?;
                        (iter_mode::LIST, l, 0, 0)
                    }
                },
                _ => {
                    if v == Value::EMPTY_SLIP {
                        (iter_mode::ONE, v, 1, 0)
                    } else {
                        (iter_mode::ONE, v, 0, 0)
                    }
                }
            }
        };
        let mark = self.heap.save();
        self.root(src.0)?;
        let r = self.alloc_obj(kind::ITER, 0, 4);
        self.heap.restore(mark);
        let it = Value::from_ref(r?);
        self.set_field(it, 0, src);
        self.set_field(it, 1, Value::int(pos));
        self.set_field(it, 2, Value::int(end));
        self.set_field(it, 3, Value::int(mode));
        Ok(it)
    }

    /// An `INT64_RANGE` iterator over `lo..=hi` (without an upper end when
    /// `inf`). Layout: `[EMPTY, state, 0, mode, pos lo, pos hi, end lo, end
    /// hi]` with scan 4, so the raw `i64` words are never traced; `state`
    /// is 0 (finite), 1 (no upper end), 2 (done) or 3 (no upper end, past
    /// `i64::MAX`: the next call throws).
    fn new_int64_iter(&mut self, lo: i64, hi: i64, inf: bool) -> VmResult<Value> {
        let r = self.alloc(gc::Header::new(kind::ITER, 0, 4), 8 * 4)?;
        let it = Value::from_ref(r);
        let state = if inf && hi < lo {
            // `MAX^..*`: the first value is already past i64::MAX.
            3
        } else if inf {
            1
        } else if hi < lo {
            2
        } else {
            0
        };
        self.set_field(it, 0, Value::EMPTY);
        self.set_field(it, 1, Value::int(state));
        self.set_field(it, 2, Value::int(0));
        self.set_field(it, 3, Value::int(iter_mode::INT64_RANGE));
        self.heap.set_word(r, 4, lo as u64 as u32);
        self.heap.set_word(r, 5, (lo as u64 >> 32) as u32);
        self.heap.set_word(r, 6, hi as u64 as u32);
        self.heap.set_word(r, 7, (hi as u64 >> 32) as u32);
        Ok(it)
    }

    #[inline(never)]
    fn int64_iter_next(&mut self, it: Value, state: i32) -> VmResult<Value> {
        if state == 2 {
            return Ok(Value::EMPTY);
        }
        if state == 3 {
            // `…..*` went past i64::MAX.
            let r = it.heap_ref();
            let pos = ((self.heap.word(r, 5) as u64) << 32 | self.heap.word(r, 4) as u64) as i64;
            return Err(self.overflow(crate::ops::Overflow::Unary("succ", pos)));
        }
        let r = it.heap_ref();
        let word = |vm: &Vm, i: usize| {
            ((vm.heap.word(r, i + 1) as u64) << 32 | vm.heap.word(r, i) as u64) as i64
        };
        let pos = word(self, 4);
        let end = word(self, 6);
        // The value first: it may allocate (a boxed Int), and nothing has
        // changed yet if that throws.
        let v = self.int_result(pos)?;
        let next = if state == 0 && pos == end {
            None
        } else {
            pos.checked_add(1)
        };
        match next {
            Some(n) => {
                self.heap.set_word(r, 4, n as u64 as u32);
                self.heap.set_word(r, 5, (n as u64 >> 32) as u32);
            }
            // No upper end: the value after i64::MAX overflows (next call).
            None if state == 1 => self.set_field(it, 1, Value::int(3)),
            None => self.set_field(it, 1, Value::int(2)),
        }
        Ok(v)
    }

    /// An iterator over `v` like [`make_iter`](Self::make_iter) (`for`),
    /// but a lazy Seq nobody has read is consumed: the iterator streams
    /// its generator's values without keeping them
    /// ([`steal_lazy`](Self::steal_lazy)), so `for` over an infinite Seq
    /// runs in constant memory. `v` must be rooted.
    pub fn make_iter_consuming(&mut self, v: Value) -> VmResult<Value> {
        if !v.is_itemized() {
            if let Some(p) = self.steal_lazy(v, crate::object::LF_STREAM)? {
                return self.make_iter(p);
            }
        }
        self.make_iter(v)
    }

    /// The next value of an iterator, or EMPTY when exhausted.
    #[inline(always)]
    pub fn iter_next(&mut self, it: Value) -> VmResult<Value> {
        if self.heap_kind(it) != kind::ITER {
            return Err(self.die_str("internal error: not an iterator"));
        }
        let src = self.field(it, 0);
        let pos = self.field(it, 1).as_int();
        let end = self.field(it, 2).as_int();
        match self.field(it, 3).as_int() {
            iter_mode::LIST => {
                if (pos as usize) < self.list_len(src) {
                    self.set_field(it, 1, Value::int(pos + 1));
                    let v = self.list_get(src, pos as usize);
                    Ok(if v.is_empty() {
                        self.type_object(Bt::Any)
                    } else {
                        v
                    })
                } else {
                    // A lazy list: pull the next element (retried). A
                    // stream drops what has been read first.
                    let mut pos = pos as usize;
                    if pos > 0
                        && self.lazy_pending(src)
                        && self.heap.header(src.heap_ref()).flags() & crate::object::LF_STREAM != 0
                    {
                        // Shrinking: clear the slots (no allocation).
                        for i in 0..pos {
                            self.list_set_raw(src, i, Value::EMPTY);
                        }
                        self.set_field(src, 1, Value::int(0));
                        self.set_field(it, 1, Value::int(0));
                        pos = 0;
                    }
                    self.need_elems(src, pos + 1)?;
                    Ok(Value::EMPTY)
                }
            }
            iter_mode::INT_RANGE => {
                // Both bounds are below SMALL_INT_MAX: `pos + 1` stays small.
                if pos <= end {
                    self.set_field(it, 1, Value::int(pos + 1));
                    Ok(Value::int(pos))
                } else {
                    Ok(Value::EMPTY)
                }
            }
            iter_mode::INT64_RANGE => self.int64_iter_next(it, pos),
            iter_mode::HASH => {
                let mut p = pos as usize;
                while p < self.hash_used(src) {
                    let (k, v) = self.hash_slot(src, p);
                    p += 1;
                    if !k.is_empty() {
                        self.set_field(it, 1, Value::int(p as i32));
                        return self.new_pair(k, v);
                    }
                }
                self.set_field(it, 1, Value::int(p as i32));
                Ok(Value::EMPTY)
            }
            _ => {
                if pos == 0 {
                    self.set_field(it, 1, Value::int(1));
                    Ok(src)
                } else {
                    Ok(Value::EMPTY)
                }
            }
        }
    }
}

impl Vm {
    /// Smartmatch `x ~~ y` for a non-callable `y` (callables are invoked by
    /// the interpreter or through a call request).
    pub fn smartmatch(&mut self, x: Value, y: Value) -> VmResult<Value> {
        smartmatch(self, x, y)
    }

    /// True for callable values (subs, blocks, natives).
    pub fn is_callable(&self, v: Value) -> bool {
        is_callable(self, v)
    }

    /// `(nreq, nopt, slurpy)` of a callable (natives: `(0, 0, true)`).
    pub fn arity(&self, v: Value) -> Option<(usize, usize, bool)> {
        if self.heap_kind(v) == kind::NATIVE {
            return Some((0, 0, true));
        }
        let (_, c) = self.code_view(v)?;
        Some((c.nreq(), c.nopt(), c.flags() & cflags::F_SLURPY != 0))
    }

    /// Name of a callable, if it has one.
    pub fn code_name(&self, v: Value) -> Option<&'static str> {
        if self.heap_kind(v) == kind::NATIVE {
            return Some(self.native_name(v));
        }
        self.code_view(v).and_then(|(_, c)| c.name())
    }
}
