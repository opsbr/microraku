//! Exceptions and Failures.
//!
//! Exceptions are instances of `Exception` subclasses. Builtin ones carry
//! their rendered text in a `$message` attribute (`X::AdHoc`: `$payload`,
//! the value passed to `die`). User exception classes (`class X::Mine is
//! Exception`) define `message` as a method.

use alloc::string::String;

use crate::class::Bt;
use crate::native::Ctl;
use crate::object::kind;
use crate::value::Value;
use crate::vm::{Vm, VmResult};

impl Vm {
    /// A new builtin exception with the given message.
    pub fn new_exception(&mut self, bt: Bt, msg: &str) -> VmResult<Value> {
        let m = self.new_str(msg)?;
        let mark = self.heap.save();
        self.heap.push(m.0);
        let e = self.new_instance(self.classes[bt as usize]);
        self.heap.restore(mark);
        let e = e?;
        if bt == Bt::X_AdHoc || bt.has_message_attr() {
            self.set_field(e, 1, m);
        }
        Ok(e)
    }

    /// A throw of an `X::AdHoc` with a string payload (`die "msg"`).
    #[inline(never)]
    pub fn die_str(&mut self, msg: &str) -> Ctl {
        match self.new_exception(Bt::X_AdHoc, msg) {
            Ok(e) => Ctl::Throw(e),
            Err(c) => c,
        }
    }

    /// Rakudo's `X::Assignment::RO` message for a write to the immutable
    /// value `v` (a List, a Map): "Cannot modify an immutable List ((1 2
    /// 3))", the gist cut after 20 characters with `...` (ADR 0016 D3).
    /// The exception stays `X::AdHoc`.
    #[cold]
    #[inline(never)]
    pub fn immutable_error(&mut self, v: Value) -> Ctl {
        let mut m = String::from("Cannot modify an immutable ");
        m.push_str(self.class_name(self.class_of(v)));
        // A gist that needs Raku code (a user object inside) is left out.
        if let Ok(g) = self.format(v, crate::fmt::Mode::Gist) {
            m.push_str(" (");
            match g.char_indices().nth(20) {
                Some((i, _)) => {
                    m.push_str(&g[..i]);
                    m.push_str("...");
                }
                None => m.push_str(&g),
            }
            m.push(')');
        }
        self.die_str(&m)
    }

    /// A throw of a builtin exception class.
    #[inline(never)]
    pub fn throw_bt(&mut self, bt: Bt, msg: &str) -> Ctl {
        match self.new_exception(bt, msg) {
            Ok(e) => Ctl::Throw(e),
            Err(c) => c,
        }
    }

    /// `die $value`: throws an exception object as is; anything else is
    /// wrapped in `X::AdHoc`.
    pub fn die_value(&mut self, v: Value) -> Ctl {
        if self.is_exception(v) {
            return Ctl::Throw(v);
        }
        if self.is_failure(v) {
            self.failure_handle(v);
            return Ctl::Throw(self.field(v, 0));
        }
        let mark = self.heap.save();
        self.heap.push(v.0);
        let e = self.new_instance(self.classes[Bt::X_AdHoc as usize]);
        self.heap.restore(mark);
        match e {
            Ok(e) => {
                self.set_field(e, 1, v);
                Ctl::Throw(e)
            }
            Err(c) => c,
        }
    }

    /// True if `v` is an exception object.
    pub fn is_exception(&self, v: Value) -> bool {
        self.heap_kind(v) == kind::INSTANCE
            && self.class_isa(self.class_of(v), self.classes[Bt::Exception as usize])
    }

    /// The message of a builtin exception, without calling user code:
    /// `$message`, else `$payload` stringified, else a generic text.
    pub fn builtin_message(&self, e: Value) -> String {
        if self.heap_kind(e) == kind::INSTANCE {
            let cls = self.class_of(e);
            if let Some(i) = self.attr_slot(cls, b"$message") {
                return String::from(self.str_of(self.field(e, 1 + i)));
            }
            if let Some(i) = self.attr_slot(cls, b"$payload") {
                let p = self.field(e, 1 + i);
                return self.plain_str(p);
            }
            let mut s = String::from("Something went wrong in (");
            s.push_str(self.class_name(cls));
            s.push(')');
            return s;
        }
        self.plain_str(e)
    }

    /// A Failure wrapping a new builtin exception (soft failure).
    pub fn fail_bt(&mut self, bt: Bt, msg: &str) -> VmResult<Value> {
        let e = self.new_exception(bt, msg)?;
        let mark = self.heap.save();
        self.heap.push(e.0);
        let f = self.new_failure(e);
        self.heap.restore(mark);
        f
    }

    /// Throws the exception inside a Failure (using a Failure where a value
    /// is needed); other values pass through.
    #[inline]
    pub fn check_failure(&mut self, v: Value) -> VmResult<Value> {
        if self.is_failure(v) {
            self.failure_handle(v);
            return Err(Ctl::Throw(self.field(v, 0)));
        }
        Ok(v)
    }
}
