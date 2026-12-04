//! `.Str`, `.gist` and `.raku` of builtin values, Rakudo-compatible.
//!
//! Formatting is done in Rust for every builtin type. When a value (or an
//! element of a list) is an object whose class defines its own
//! `Str`/`gist`/`raku` (or an exception with its own `message`), Rust must
//! not call it: [`Vm::format`] instead returns a call request, either for
//! that method on the object itself or for the prelude's `&__fmt-slow`,
//! which formats containers element by element in Raku. Those requests
//! are tail calls: the formatted string is the caller's final result.

use alloc::string::String;
use alloc::vec::Vec;

use crate::class::{cw, Bt};
use crate::native::{CallReq, Ctl};
use crate::numfmt;
use crate::object::{kind, RF_EXMAX, RF_EXMIN};
use crate::value::Value;
use crate::vm::{Vm, VmResult};

/// Which stringification.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// `.Str` / `~`
    Str,
    /// `.gist` / `say`
    Gist,
    /// `.raku`
    Raku,
}

impl Mode {
    /// The method name.
    pub fn method(self) -> &'static str {
        match self {
            Mode::Str => "Str",
            Mode::Gist => "gist",
            Mode::Raku => "raku",
        }
    }
}

enum FmtErr {
    /// User code is needed for `.0` (an object).
    User(Value),
    Ctl(Ctl),
}

impl From<Ctl> for FmtErr {
    fn from(c: Ctl) -> Self {
        FmtErr::Ctl(c)
    }
}

/// Maximum nesting printed before `...` (cycles).
const MAX_DEPTH: u32 = 64;
/// Lists longer than this are cut in `.gist` (as Rakudo does).
const GIST_MAX_ELEMS: usize = 100;

impl Vm {
    /// Formats `v`. See the module documentation for the call-request
    /// behaviour.
    pub fn format(&mut self, v: Value, mode: Mode) -> VmResult<String> {
        let mut out = String::new();
        match self.fmt_into(v, mode, &mut out, 0) {
            Ok(()) => Ok(out),
            Err(FmtErr::Ctl(c)) => Err(c),
            Err(FmtErr::User(obj)) => {
                if obj.same(v) {
                    Err(Ctl::Call(CallReq::method(v, mode.method(), &[], None)))
                } else {
                    let f = self.global("&__fmt-slow").unwrap_or(Value::NIL);
                    Err(Ctl::Call(CallReq::call(
                        f,
                        &[v, Value::int(mode as i32)],
                        None,
                    )))
                }
            }
        }
    }

    /// `.gist` for a REPL: `Ok(Some(text))` when it needs no Raku code;
    /// `Ok(None)` when it does (a class's own `gist`, or a container
    /// holding such objects), and that call has been started: run the VM
    /// to [`Status::Done`](crate::Status::Done), whose value's
    /// [`plain_str`](Self::plain_str) is the text. `Err` when the call
    /// cannot start. The VM must be idle.
    pub fn start_gist(&mut self, v: Value) -> Result<Option<String>, String> {
        match self.format(v, Mode::Gist) {
            Ok(s) => Ok(Some(s)),
            Err(Ctl::Call(req)) => {
                let n = usize::from(req.nargs).min(req.args.len());
                let args = &req.args[..n];
                match req.method {
                    Some(m) => self.start_method(req.callee, m, args)?,
                    None => self.start_call(req.callee, args)?,
                }
                Ok(None)
            }
            Err(_) => Err(String::from("cannot format the value")),
        }
    }

    /// `.Str` of a value without calling user code: objects with their own
    /// `Str` render as `Name<id>`. For messages and diagnostics.
    pub fn plain_str(&self, v: Value) -> String {
        let mut out = String::new();
        // `self` is only read: build a throwaway formatter over a shared
        // borrow by handling the common cases here.
        if let Some((b, _)) = self.str_parts(v) {
            out.push_str(core::str::from_utf8(b).unwrap_or(""));
        } else if let Some(i) = self.int_of(v) {
            numfmt::push_i64(&mut out, i);
        } else if let Some(f) = self.num_of(v) {
            numfmt::push_num(&mut out, f);
        } else if let Some((secs, duration)) = self.instant_of(v) {
            push_instant(&mut out, secs, duration, Mode::Str);
        } else if v == Value::TRUE {
            out.push_str("True");
        } else if v == Value::FALSE {
            out.push_str("False");
        } else if v == Value::NIL {
            out.push_str("Nil");
        } else if v.is_type_object() {
            out.push('(');
            out.push_str(self.class_name(self.class_of(v)));
            out.push(')');
        } else if self.kind_of(v) == kind::LIST {
            for i in 0..self.list_len(v) {
                if i > 0 {
                    out.push(' ');
                }
                out.push_str(&self.plain_str(self.list_get(v, i)));
            }
        } else if self.heap_kind(v) == kind::INSTANCE && self.is_exception(v) {
            out.push_str(&self.builtin_message(v));
        } else {
            out.push_str(self.class_name(self.class_of(v)));
        }
        out
    }

    fn user_method(&self, v: Value, name: &[u8]) -> bool {
        match self.find_method(self.class_of(v), name) {
            Some(m) => self.heap_kind(m) != kind::NATIVE,
            None => false,
        }
    }

    fn fmt_into(
        &mut self,
        v: Value,
        mode: Mode,
        out: &mut String,
        depth: u32,
    ) -> Result<(), FmtErr> {
        if depth > MAX_DEPTH {
            out.push_str("...");
            return Ok(());
        }
        if depth > 0 && self.stack_low() {
            return Err(FmtErr::Ctl(self.too_deep_for_stack()));
        }
        // An unset element (array hole) reads as Any.
        let v = if v.is_empty() {
            self.type_object(crate::class::Bt::Any)
        } else {
            v
        };
        // The values that hold no others, out of line: this function is
        // one frame of every nesting level, so its frame is kept small (on
        // the Pico's 32 KiB thread stack 64 levels must fit, ADR 0014
        // D3.4; ARMv6-M measured 368 B per level before this split).
        if self.fmt_leaf(v, mode, out) {
            return Ok(());
        }
        match self.kind_of(v) {
            kind::LIST => {
                if self.is_lazy_list(v) {
                    return self.fmt_lazy_list(v, mode, out, depth);
                }
                self.fmt_list_need(v, mode)?;
                self.fmt_list(v, mode, out, depth)
            }
            kind::SLIP => {
                let l = self.field(v, 0);
                if mode == Mode::Raku {
                    out.push_str("slip");
                }
                self.fmt_list_as(l, mode, out, depth, false)
            }
            kind::HASH if mode != Mode::Str && self.is_map(v) => self.fmt_map(v, mode, out, depth),
            kind::HASH => self.fmt_hash(v, mode, out, depth),
            kind::PAIR => self.fmt_pair(v, mode, out, depth),
            kind::RANGE => self.fmt_any_range(v, mode, out, depth),
            kind::FAILURE => {
                if mode == Mode::Raku {
                    out.push_str("Failure.new(exception => ");
                    let e = self.field(v, 0);
                    self.fmt_into(e, Mode::Raku, out, depth + 1)?;
                    out.push(')');
                    return Ok(());
                }
                self.failure_handle(v);
                Err(FmtErr::Ctl(Ctl::Throw(self.field(v, 0))))
            }
            kind::BOX => {
                let inner = self.field(v, 0);
                self.fmt_into(inner, mode, out, depth + 1)
            }
            kind::INSTANCE => self.fmt_instance(v, mode, out, depth),
            _ => {
                if v.is_image() {
                    self.fmt_code(v, mode, out);
                } else {
                    out.push_str("(Mu)");
                }
                Ok(())
            }
        }
    }

    /// Formats `v` when it holds no other values (strings, numbers, Bool,
    /// Nil, type objects, Instants, Promises, code, enums, classes,
    /// iterators): `true` when done. Out of line ([`Self::fmt_into`]).
    #[inline(never)]
    fn fmt_leaf(&mut self, v: Value, mode: Mode, out: &mut String) -> bool {
        if let Some((b, _)) = self.str_parts(v) {
            if mode == Mode::Raku {
                push_raku_str(out, core::str::from_utf8(b).unwrap_or(""));
            } else {
                out.push_str(core::str::from_utf8(b).unwrap_or(""));
            }
            return true;
        }
        if let Some(i) = self.int_of(v) {
            numfmt::push_i64(out, i);
            return true;
        }
        if let Some(f) = self.num_of(v) {
            if mode == Mode::Raku {
                numfmt::push_num_raku(out, f);
            } else {
                numfmt::push_num(out, f);
            }
            return true;
        }
        match v {
            Value::TRUE | Value::FALSE => {
                if mode == Mode::Raku {
                    out.push_str("Bool::");
                }
                out.push_str(if v == Value::TRUE { "True" } else { "False" });
                return true;
            }
            Value::NIL | Value::EMPTY => {
                if mode != Mode::Str {
                    out.push_str("Nil");
                }
                return true;
            }
            Value::EMPTY_SLIP => {
                out.push_str(match mode {
                    Mode::Str => "",
                    Mode::Gist => "()",
                    Mode::Raku => "Empty",
                });
                return true;
            }
            _ => {}
        }
        if v.is_type_object() {
            let name = String::from(self.class_name(self.class_of(v)));
            match mode {
                Mode::Str => {}
                Mode::Gist => {
                    // Rakudo shows the short name: `(AdHoc)` for X::AdHoc.
                    out.push('(');
                    out.push_str(name.rsplit("::").next().unwrap_or(&name));
                    out.push(')');
                }
                Mode::Raku => out.push_str(&name),
            }
            return true;
        }
        match self.kind_of(v) {
            kind::INSTANT => {
                let (secs, duration) = self.instant_of(v).unwrap_or((0.0, false));
                push_instant(out, secs, duration, mode);
            }
            kind::PROMISE => {
                let st = self.promise_status(v);
                out.push_str(
                    "Promise.new(scheduler => ThreadPoolScheduler.new(uncaught_handler => Callable), status => PromiseStatus::",
                );
                out.push_str(["Planned", "Kept", "Broken"][st.clamp(0, 2) as usize]);
                out.push(')');
            }
            kind::CLOSURE | kind::NATIVE => self.fmt_code(v, mode, out),
            kind::ENUM => {
                if mode == Mode::Raku {
                    out.push_str(self.class_name(self.field(v, 0)));
                    out.push_str("::");
                }
                let n = String::from(self.str_of(self.field(v, 1)));
                out.push_str(&n);
            }
            kind::CLASS => {
                out.push('(');
                out.push_str(self.class_name(v));
                out.push(')');
            }
            kind::ITER => out.push_str("Iterator"),
            _ => return false,
        }
        true
    }

    /// An `.is-lazy` list: never reified for printing: `.gist` is `(...)`,
    /// `.Str` the elements reified so far and `...` (as in Rakudo).
    #[inline(never)]
    fn fmt_lazy_list(
        &mut self,
        v: Value,
        mode: Mode,
        out: &mut String,
        depth: u32,
    ) -> Result<(), FmtErr> {
        if mode != Mode::Str {
            out.push_str(if self.is_array(v) { "[...]" } else { "(...)" });
            return Ok(());
        }
        for i in 0..self.list_len(v) {
            let x = self.list_get(v, i);
            self.fmt_into(x, Mode::Str, out, depth + 1)?;
            out.push(' ');
        }
        out.push_str("...");
        Ok(())
    }

    /// A Range in any mode. Out of line ([`Self::fmt_into`]).
    #[inline(never)]
    fn fmt_any_range(
        &mut self,
        v: Value,
        mode: Mode,
        out: &mut String,
        depth: u32,
    ) -> Result<(), FmtErr> {
        if mode != Mode::Str {
            return self.fmt_range(v, out, depth);
        }
        if let Some((lo, hi)) = self.int_range_bounds(v) {
            // Int ranges are streamed: no temporaries, no roots.
            for i in lo..=hi {
                if i > lo {
                    out.push(' ');
                }
                crate::numfmt::push_i64(out, i);
            }
            return Ok(());
        }
        // Other ranges: one rooted list of the elements.
        let items = self.range_list(v)?;
        let mark = self.heap.save();
        self.root(items.0)?;
        let mut r = Ok(());
        for i in 0..self.list_len(items) {
            if i > 0 {
                out.push(' ');
            }
            let x = self.list_get(items, i);
            r = self.fmt_into(x, Mode::Str, out, depth + 1);
            if r.is_err() {
                break;
            }
        }
        self.heap.restore(mark);
        r
    }

    fn fmt_code(&self, v: Value, mode: Mode, out: &mut String) {
        let name = if self.heap_kind(v) == kind::NATIVE {
            Some(self.native_name(v))
        } else {
            self.code_view(v).and_then(|(_, c)| c.name())
        };
        match (mode, name) {
            (Mode::Str, Some(n)) => out.push_str(n),
            (Mode::Str, None) => {}
            (_, Some(n)) => {
                out.push('&');
                out.push_str(n);
            }
            (_, None) => out.push_str("-> { #`(Block) ... }"),
        }
    }

    /// A lazy Seq is reified as far as it is printed (`.gist` shows 100
    /// elements and `...`). Out of [`fmt_into`]'s frame (one per nesting
    /// level, ADR 0014 D3.4).
    #[inline(never)]
    fn fmt_list_need(&self, v: Value, mode: Mode) -> Result<(), FmtErr> {
        let need = if mode == Mode::Gist {
            GIST_MAX_ELEMS + 1
        } else {
            crate::object::REIFY_ALL as usize
        };
        self.need_elems(v, need)?;
        Ok(())
    }

    fn fmt_list(
        &mut self,
        v: Value,
        mode: Mode,
        out: &mut String,
        depth: u32,
    ) -> Result<(), FmtErr> {
        let is_array = self.is_array(v);
        self.fmt_list_as(v, mode, out, depth, is_array)
    }

    fn fmt_list_as(
        &mut self,
        v: Value,
        mode: Mode,
        out: &mut String,
        depth: u32,
        is_array: bool,
    ) -> Result<(), FmtErr> {
        let n = self.list_len(v);
        match mode {
            Mode::Str => {
                for i in 0..n {
                    if i > 0 {
                        out.push(' ');
                    }
                    let x = self.list_get(v, i);
                    self.fmt_into(x, Mode::Str, out, depth + 1)?;
                }
            }
            Mode::Gist => {
                out.push(if is_array { '[' } else { '(' });
                for i in 0..n.min(GIST_MAX_ELEMS) {
                    if i > 0 {
                        out.push(' ');
                    }
                    let x = self.list_get(v, i);
                    self.fmt_into(x, Mode::Gist, out, depth + 1)?;
                }
                if n > GIST_MAX_ELEMS {
                    out.push_str(" ...");
                }
                out.push(if is_array { ']' } else { ')' });
            }
            Mode::Raku => {
                if v.is_itemized() && !is_array {
                    out.push('$');
                }
                out.push(if is_array { '[' } else { '(' });
                for i in 0..n {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    let x = self.list_get(v, i);
                    self.fmt_into(x, Mode::Raku, out, depth + 1)?;
                }
                if n == 1 && !is_array {
                    out.push(',');
                }
                out.push(if is_array { ']' } else { ')' });
                if !is_array && self.list_flags(v) & crate::object::LF_SEQ != 0 {
                    out.push_str(".Seq");
                }
            }
        }
        Ok(())
    }

    /// Live entries of a hash sorted by key.
    pub fn hash_sorted_entries(&self, h: Value) -> Vec<(Value, Value)> {
        let mut e: Vec<(Value, Value)> = (0..self.hash_used(h))
            .map(|i| self.hash_slot(h, i))
            .filter(|(k, _)| !k.is_empty())
            .collect();
        e.sort_by(|a, b| self.str_bytes(a.0).cmp(self.str_bytes(b.0)));
        e
    }

    #[inline(never)]
    fn fmt_hash(
        &mut self,
        h: Value,
        mode: Mode,
        out: &mut String,
        depth: u32,
    ) -> Result<(), FmtErr> {
        let entries = self.hash_sorted_entries(h);
        match mode {
            Mode::Str => {
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push('\n');
                    }
                    self.fmt_into(*k, Mode::Str, out, depth + 1)?;
                    out.push('\t');
                    self.fmt_into(*v, Mode::Str, out, depth + 1)?;
                }
            }
            Mode::Gist => {
                out.push('{');
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    self.fmt_into(*k, Mode::Gist, out, depth + 1)?;
                    out.push_str(" => ");
                    self.fmt_into(*v, Mode::Gist, out, depth + 1)?;
                }
                out.push('}');
            }
            Mode::Raku => {
                out.push('{');
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    self.fmt_pair_raku(*k, *v, out, depth)?;
                }
                out.push('}');
            }
        }
        Ok(())
    }

    /// A Map (ADR 0016 D4), as Rakudo prints it: `Map.new((a => 1, b =>
    /// 2))`, `.raku` `Map.new((:a(1),:b(2)))` (`Map.new` when empty);
    /// `.Str` as a Hash. Out of line, so a Hash's frame on the formatter's
    /// recursion stays as it was.
    #[cold]
    #[inline(never)]
    fn fmt_map(
        &mut self,
        h: Value,
        mode: Mode,
        out: &mut String,
        depth: u32,
    ) -> Result<(), FmtErr> {
        let entries = self.hash_sorted_entries(h);
        if mode == Mode::Raku && entries.is_empty() {
            out.push_str("Map.new");
            return Ok(());
        }
        out.push_str("Map.new((");
        for (i, (k, v)) in entries.iter().enumerate() {
            if mode == Mode::Raku {
                if i > 0 {
                    out.push(',');
                }
                self.fmt_pair_raku(*k, *v, out, depth)?;
            } else {
                if i > 0 {
                    out.push_str(", ");
                }
                self.fmt_into(*k, Mode::Gist, out, depth + 1)?;
                out.push_str(" => ");
                self.fmt_into(*v, Mode::Gist, out, depth + 1)?;
            }
        }
        out.push_str("))");
        Ok(())
    }

    /// A Pair (heap or image), out of [`fmt_into`]'s frame, which is one
    /// frame of every nesting level (ADR 0014 D3.4): inline, its two reads
    /// through the pair accessors cost every level 8 bytes on ARMv6-M.
    #[inline(never)]
    fn fmt_pair(
        &mut self,
        v: Value,
        mode: Mode,
        out: &mut String,
        depth: u32,
    ) -> Result<(), FmtErr> {
        let (k, val) = (self.pair_key(v), self.pair_value(v));
        match mode {
            Mode::Str => {
                self.fmt_into(k, Mode::Str, out, depth + 1)?;
                out.push('\t');
                self.fmt_into(val, Mode::Str, out, depth + 1)?;
            }
            Mode::Gist => {
                self.fmt_into(k, Mode::Gist, out, depth + 1)?;
                out.push_str(" => ");
                self.fmt_into(val, Mode::Gist, out, depth + 1)?;
            }
            Mode::Raku => self.fmt_pair_raku(k, val, out, depth)?,
        }
        Ok(())
    }

    fn fmt_pair_raku(
        &mut self,
        k: Value,
        v: Value,
        out: &mut String,
        depth: u32,
    ) -> Result<(), FmtErr> {
        // Container values of hashes show their item container (`$[1, 2]`).
        let show_item = |vm: &Self, v: Value| {
            v.is_itemized() && matches!(vm.kind_of(v), kind::LIST | kind::HASH)
        };
        let key_ident = self
            .str_parts(k)
            .map(|(b, _)| is_identifier(core::str::from_utf8(b).unwrap_or("")))
            .unwrap_or(false);
        if key_ident {
            out.push(':');
            if v == Value::FALSE {
                out.push('!');
                out.push_str(self.str_of(k));
                return Ok(());
            }
            out.push_str(self.str_of(k));
            if v == Value::TRUE {
                return Ok(());
            }
            out.push('(');
            if show_item(self, v) {
                out.push('$');
            }
            self.fmt_into(v, Mode::Raku, out, depth + 1)?;
            out.push(')');
            return Ok(());
        }
        self.fmt_into(k, Mode::Raku, out, depth + 1)?;
        out.push_str(" => ");
        if show_item(self, v) {
            out.push('$');
        }
        self.fmt_into(v, Mode::Raku, out, depth + 1)
    }

    fn fmt_range(&mut self, r: Value, out: &mut String, depth: u32) -> Result<(), FmtErr> {
        let (min, max) = (self.field(r, 0), self.field(r, 1));
        let flags = self.field(r, 2).as_int();
        if min == Value::int(0) && flags == RF_EXMAX {
            if let Some(m) = self.int_of(max) {
                out.push('^');
                numfmt::push_i64(out, m);
                return Ok(());
            }
        }
        self.fmt_endpoint(min, out, depth)?;
        if flags & RF_EXMIN != 0 {
            out.push('^');
        }
        out.push_str("..");
        if flags & RF_EXMAX != 0 {
            out.push('^');
        }
        self.fmt_endpoint(max, out, depth)
    }

    fn fmt_endpoint(&mut self, v: Value, out: &mut String, depth: u32) -> Result<(), FmtErr> {
        if v == self.wk.whatever {
            out.push_str("Inf");
            return Ok(());
        }
        if let Some(f) = self.num_of(v) {
            numfmt::push_num(out, f);
            return Ok(());
        }
        self.fmt_into(v, Mode::Raku, out, depth + 1)
    }

    #[inline(never)]
    fn fmt_instance(
        &mut self,
        v: Value,
        mode: Mode,
        out: &mut String,
        depth: u32,
    ) -> Result<(), FmtErr> {
        if v.same(self.wk.whatever) {
            out.push('*');
            return Ok(());
        }
        let cls = self.class_of(v);
        let own = match mode {
            Mode::Str => b"Str".as_slice(),
            Mode::Gist => b"gist".as_slice(),
            Mode::Raku => b"raku".as_slice(),
        };
        if self.user_method(v, own) {
            return Err(FmtErr::User(v));
        }
        if self.is_exception(v) && mode != Mode::Raku {
            if self.user_method(v, b"message") {
                return Err(FmtErr::User(v));
            }
            out.push_str(&self.builtin_message(v));
            return Ok(());
        }
        if mode == Mode::Str {
            if mode == Mode::Str && self.user_method(v, b"gist") {
                // Mu.Str does not use gist; fall through to the default.
            }
            out.push_str(self.class_name(cls));
            out.push('<');
            numfmt::push_u64(out, v.heap_ref().offset() as u64);
            out.push('>');
            return Ok(());
        }
        // Default gist/raku: Foo.new(attr => value, ...) over public
        // attributes.
        let name = String::from(self.class_name(cls));
        out.push_str(&name);
        out.push_str(".new");
        // Most-derived class first, each in declaration order (as Rakudo).
        let mut order: Vec<(Value, usize)> = Vec::new();
        let mro = self.field(cls, cw::MRO);
        for c in 0..self.list_len(mro) {
            let attrs = self.field(self.list_get(mro, c), cw::ATTRS);
            for j in 0..self.list_len(attrs) {
                let d = self.list_get(attrs, j);
                if self.list_get(d, 1) != Value::TRUE {
                    continue;
                }
                let aname = self.list_get(d, 0);
                let slot = {
                    let ab: Vec<u8> = self.str_bytes(aname).to_vec();
                    self.attr_slot(cls, &ab)
                };
                if let Some(i) = slot {
                    if !order.iter().any(|&(_, s)| s == i) {
                        order.push((aname, i));
                    }
                }
            }
        }
        let mut first = true;
        let mut any = false;
        for (aname, i) in order {
            if first {
                out.push('(');
                first = false;
            } else {
                out.push_str(", ");
            }
            any = true;
            let an = String::from(self.str_of(aname));
            out.push_str(an.get(1..).unwrap_or(""));
            out.push_str(" => ");
            let val = self.field(v, 1 + i);
            let val = if val.is_empty() {
                self.type_object(Bt::Any)
            } else {
                val
            };
            self.fmt_into(val, Mode::Raku, out, depth + 1)?;
        }
        if any {
            out.push(')');
        }
        Ok(())
    }
}

/// Appends an Instant or Duration as Rakudo shows them (where an Instant
/// is a Rat of seconds): `.Str`/`.gist` `Instant:1.5` and `1.5`, `.raku`
/// `Instant.from-posix(1.5)` and `Duration.new(1.5)` (an integral value as
/// `2.0`, like a Rat).
pub fn push_instant(out: &mut String, secs: f64, duration: bool, mode: Mode) {
    match (mode, duration) {
        (Mode::Raku, _) => {
            out.push_str(if duration {
                "Duration.new("
            } else {
                "Instant.from-posix("
            });
            let start = out.len();
            numfmt::push_num(out, secs);
            if secs.is_finite() && !out[start..].contains(['.', 'e']) {
                out.push_str(".0");
            }
            out.push(')');
        }
        (_, false) => {
            out.push_str("Instant:");
            numfmt::push_num(out, secs);
        }
        (_, true) => numfmt::push_num(out, secs),
    }
}

/// True for a Raku identifier (`a`, `foo-bar`, `x1`).
pub fn is_identifier(s: &str) -> bool {
    let mut chars = s.chars().peekable();
    let Some(c) = chars.next() else {
        return false;
    };
    if !(c.is_alphabetic() || c == '_') {
        return false;
    }
    let b = s.as_bytes();
    for (i, ch) in s.char_indices().skip(1) {
        let ok = ch.is_alphanumeric()
            || ch == '_'
            || ((ch == '-' || ch == '\'')
                && i + 1 < b.len()
                && (b[i + 1] as char).is_alphabetic()
                && i > 0);
        if !ok {
            return false;
        }
    }
    true
}

/// Appends a double-quoted Raku string literal.
pub fn push_raku_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '$' => out.push_str("\\$"),
            '@' => out.push_str("\\@"),
            '%' => out.push_str("\\%"),
            '&' => out.push_str("\\&"),
            '{' => out.push_str("\\{"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\u{1b}' => out.push_str("\\e"),
            '\0' => out.push_str("\\0"),
            c if (c as u32) < 0x20 || c as u32 == 0x7F => {
                out.push_str("\\x[");
                numfmt::push_radix(out, c as i64, 16, true);
                out.push(']');
            }
            c => out.push(c),
        }
    }
    out.push('"');
}
