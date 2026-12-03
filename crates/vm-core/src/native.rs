//! Builtins written in Rust: their calling convention and call requests.
//!
//! A native is a `fn(&mut Vm, &mut dyn Hal, &Args) -> VmResult<Value>`.
//! It is a callable value (`kind::NATIVE`) stored in a global (`&say`) or a
//! method table (`Str.uc`). For methods, positional argument 0 is the
//! invocant.
//!
//! **Rust never calls Raku code.** A native that needs user code (a user
//! `.gist`, an attribute default, a comparator) returns
//! `Err(Ctl::Call(CallReq))`: "call this, then resume me with the result".
//! The interpreter pushes a continuation frame and calls the target; when it
//! returns, the continuation (a [`ContFn`] registered with
//! [`Vm::register_cont`]) runs with its saved state and the result, and may
//! return a value, throw, or request another call. Suspension therefore
//! never crosses a Rust frame and deep user recursion stays on the heap.
//!
//! **Suspension.** A native (or any VM operation) that cannot finish yet
//! returns [`Ctl::Reify`] (a lazy list must produce more elements first) or
//! [`Ctl::Block`] (the current coroutine registered itself as a waiter);
//! the interpreter switches coroutines and later *retries* the operation
//! from the start, so these must be returned before any side effect.
//! [`Ctl::Yield`] (`take`) suspends the current generator with a result.
//! See `docs/adr/0008-coroutines-and-scheduler.md`.

use hal::Hal;

use crate::value::Value;
use crate::vm::Vm;
use gc::Ref;

/// Non-local outcome of a VM operation.
pub enum Ctl {
    /// An exception (a Raku exception object) is being thrown.
    Throw(Value),
    /// The operation needs the interpreter to call user code.
    Call(CallReq),
    /// The operation needs at least `.1` reified elements of the lazy list
    /// `.0` ([`REIFY_ALL`](crate::object::REIFY_ALL): all of them): the
    /// interpreter resumes its generator, then retries the operation.
    Reify(Value, u32),
    /// The current coroutine registered itself as a waiter (on a Promise,
    /// a timer, a busy generator) and parks; the operation is retried when
    /// it is woken.
    Block,
    /// `take`: the current generator suspends; the value is the native's
    /// result when the generator is resumed.
    Yield(Value),
}

/// A native function.
pub type NativeFn = fn(&mut Vm, &mut dyn Hal, &Args) -> crate::VmResult<Value>;

/// A continuation: `(vm, hal, state, result of the requested call)`.
pub type ContFn = fn(&mut Vm, &mut dyn Hal, Value, Value) -> crate::VmResult<Value>;

/// Maximum number of arguments in a [`CallReq`].
pub const REQ_MAX_ARGS: usize = 4;

/// A request to call user code (see the module documentation).
///
/// The values it holds are not rooted: a native must return the request
/// right after building it, without allocating in between.
pub struct CallReq {
    /// The callee (any callable), or the invocant when `method` is set.
    pub callee: Value,
    /// Call this method on `callee` (resolved along its class's MRO).
    pub method: Option<&'static str>,
    /// Positional arguments (after the invocant for method calls).
    pub args: [Value; REQ_MAX_ARGS],
    /// Number of valid entries in `args`.
    pub nargs: u8,
    /// Continuation id and state; `None` to return the callee's result
    /// directly to the native's caller (a tail call).
    pub cont: Option<(u16, Value)>,
    /// The arguments are flat: `args[0]` a positional List, `args[1]` a
    /// named Hash or EMPTY (`nargs` is 2).
    pub flat: bool,
}

impl CallReq {
    /// Call `callee` with `args`, then continue with `cont`.
    pub fn call(callee: Value, args: &[Value], cont: Option<(u16, Value)>) -> CallReq {
        let mut a = [Value::EMPTY; REQ_MAX_ARGS];
        let n = args.len().min(REQ_MAX_ARGS);
        a[..n].copy_from_slice(&args[..n]);
        CallReq {
            callee,
            method: None,
            args: a,
            nargs: n as u8,
            cont,
            flat: false,
        }
    }

    /// Call `callee` with the positional List `list` and the named Hash
    /// `named` (or EMPTY), then continue with `cont`.
    pub fn flat(callee: Value, list: Value, named: Value, cont: Option<(u16, Value)>) -> CallReq {
        let mut r = CallReq::call(callee, &[list, named], cont);
        r.flat = true;
        r
    }

    /// Call method `name` on `inv` with `args`, then continue with `cont`.
    pub fn method(
        inv: Value,
        name: &'static str,
        args: &[Value],
        cont: Option<(u16, Value)>,
    ) -> CallReq {
        let mut r = CallReq::call(inv, args, cont);
        r.method = Some(name);
        r
    }
}

/// Where a call's arguments are.
#[derive(Clone, Copy)]
pub(crate) enum ArgSrc {
    /// In registers of a (rooted) frame: positionals at `base..base+npos`,
    /// then `nnamed` (name, value) pairs.
    Regs {
        frame: Ref,
        base: u16,
        npos: u8,
        nnamed: u8,
    },
    /// Positionals in `vm.req_roots[start..start+npos]`.
    Roots { start: u16, npos: u8 },
    /// A positional list and a named Hash (or EMPTY), both rooted.
    Flat { list: Value, named: Value },
}

/// The arguments of a native call.
pub struct Args {
    pub(crate) src: ArgSrc,
    /// The NATIVE object being called (EMPTY where there is none).
    pub(crate) callee: Value,
}

impl Args {
    /// The NATIVE object being called. A bound native (an MMIO register's
    /// accessor, ADR 0011) carries data words after its id.
    pub fn callee(&self) -> Value {
        self.callee
    }

    /// Number of positional arguments (including the invocant of a method).
    pub fn len(&self, vm: &Vm) -> usize {
        match self.src {
            ArgSrc::Regs { npos, .. } => npos as usize,
            ArgSrc::Roots { npos, .. } => npos as usize,
            ArgSrc::Flat { list, .. } => vm.list_len(list),
        }
    }

    /// True when there are no positional arguments.
    pub fn is_empty(&self, vm: &Vm) -> bool {
        self.len(vm) == 0
    }

    /// Positional argument `i`, or EMPTY when absent.
    pub fn pos(&self, vm: &Vm, i: usize) -> Value {
        if i >= self.len(vm) {
            return Value::EMPTY;
        }
        match self.src {
            ArgSrc::Regs { frame, base, .. } => Value(
                vm.heap
                    .word(frame, crate::interp::F_REGS + base as usize + i),
            ),
            ArgSrc::Roots { start, .. } => vm.req_roots[start as usize + i],
            ArgSrc::Flat { list, .. } => vm.list_get(list, i),
        }
    }

    /// Number of named arguments.
    pub fn named_len(&self, vm: &Vm) -> usize {
        match self.src {
            ArgSrc::Regs { nnamed, .. } => nnamed as usize,
            ArgSrc::Roots { .. } => 0,
            ArgSrc::Flat { named, .. } => {
                if named.is_empty() {
                    0
                } else {
                    vm.hash_used(named)
                }
            }
        }
    }

    /// Named argument `i` as `(name, value)`; the name is EMPTY for an
    /// unused slot (deleted hash entry).
    pub fn named_at(&self, vm: &Vm, i: usize) -> (Value, Value) {
        match self.src {
            ArgSrc::Regs {
                frame, base, npos, ..
            } => {
                let at = crate::interp::F_REGS + base as usize + npos as usize + 2 * i;
                (
                    Value(vm.heap.word(frame, at)),
                    Value(vm.heap.word(frame, at + 1)),
                )
            }
            ArgSrc::Roots { .. } => (Value::EMPTY, Value::EMPTY),
            ArgSrc::Flat { named, .. } => vm.hash_slot(named, i),
        }
    }

    /// The named argument called `name`, if passed.
    pub fn named(&self, vm: &Vm, name: &str) -> Option<Value> {
        for i in 0..self.named_len(vm) {
            let (k, v) = self.named_at(vm, i);
            if !k.is_empty() && vm.str_bytes(k) == name.as_bytes() {
                return Some(v);
            }
        }
        None
    }

    /// Positional arguments as a vector (they stay rooted where they are).
    pub fn to_vec(&self, vm: &Vm) -> alloc::vec::Vec<Value> {
        (0..self.len(vm)).map(|i| self.pos(vm, i)).collect()
    }
}

/// A native as static data. Natives are registered as `static` tables
/// ([`Vm::register_subs`], [`Vm::register_methods`]) that the VM reads in
/// place: in flash on a board, not a table in its Rust heap (ADR 0014, D3).
pub struct Native {
    /// Its name (the sub is `&name`, the method `name`).
    pub name: &'static str,
    /// The function.
    pub f: NativeFn,
    /// Accepts lazy lists as they are. Other natives get every pending lazy
    /// positional argument reified first (an `.is-lazy` one throws
    /// `X::Cannot::Lazy`).
    pub lazy_ok: bool,
}

impl Native {
    /// A native that gets pending lazy arguments reified.
    pub const fn new(name: &'static str, f: NativeFn) -> Native {
        Native {
            name,
            f,
            lazy_ok: false,
        }
    }

    /// A native that receives pending lazy lists as they are (it must call
    /// [`Vm::need_elems`] before reading one).
    pub const fn lazy(name: &'static str, f: NativeFn) -> Native {
        Native {
            name,
            f,
            lazy_ok: true,
        }
    }
}

/// A native's id (the word in its NATIVE object) is its table's number
/// shifted by this, plus its index in the table.
pub(crate) const NATIVE_INDEX_BITS: u32 = 10;
