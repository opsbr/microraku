//! A debug pretty-printer: the AST as compact S-expressions. Used by the
//! tests and available to host tools with the `dump` feature; not part of the
//! board build.
//!
//! Notation: `(op args...)` for operators (`(+ 1 2)`, prefix `(pre:- x)`,
//! postfix `(post:++ x)`), `(call name args...)`, `(.meth invocant args...)`
//! with `_` for the topic, `(:name value)` for named arguments, `(wc N body)`
//! for WhateverCode with parameters `*0`, `*1`..., `(block ...)` and
//! `(-> (sig ...) ...)` for blocks, regexes as `(rx ...)`.

use alloc::string::String;

use crate::ast::*;
use crate::error::push_u32;

/// Dump a whole compilation unit, one top-level statement per line.
pub fn dump_unit(u: &CompUnit) -> String {
    let mut d = String::new();
    for (i, s) in u.stmts.iter().enumerate() {
        if i > 0 {
            d.push('\n');
        }
        stmt(&mut d, s);
    }
    d
}

/// Dump one statement.
pub fn dump_stmt(s: &Stmt) -> String {
    let mut d = String::new();
    stmt(&mut d, s);
    d
}

/// Dump one expression.
pub fn dump_expr(e: &Expr) -> String {
    let mut d = String::new();
    expr(&mut d, e);
    d
}

/// Dump a regex.
pub fn dump_regex(r: &Regex) -> String {
    let mut d = String::new();
    rx(&mut d, &r.node);
    d
}

fn q(d: &mut String, s: &str) {
    d.push('"');
    for c in s.chars() {
        match c {
            '"' => d.push_str("\\\""),
            '\\' => d.push_str("\\\\"),
            '\n' => d.push_str("\\n"),
            '\t' => d.push_str("\\t"),
            '\r' => d.push_str("\\r"),
            '\0' => d.push_str("\\0"),
            '\x1b' => d.push_str("\\e"),
            c => d.push(c),
        }
    }
    d.push('"');
}

fn open(d: &mut String, head: &str) {
    d.push('(');
    d.push_str(head);
}

fn sp(d: &mut String) {
    d.push(' ');
}

fn stmt(d: &mut String, s: &Stmt) {
    for l in &s.labels {
        open(d, "label ");
        d.push_str(&l.name);
        sp(d);
    }
    match &s.kind {
        StmtKind::Expr(e) => expr(d, e),
        StmtKind::Block(b) => block(d, b),
        StmtKind::If(i) => {
            for (n, c) in i.clauses.iter().enumerate() {
                let head = match (n, c.kind) {
                    (0, CondKind::If) => "if",
                    (0, CondKind::Unless) => "unless",
                    (0, CondKind::With) => "with",
                    (0, CondKind::Without) => "without",
                    (_, CondKind::With) => "orwith",
                    _ => "elsif",
                };
                if n == 0 {
                    open(d, head);
                } else {
                    sp(d);
                    open(d, head);
                }
                sp(d);
                expr(d, &c.cond);
                sp(d);
                block(d, &c.body);
                if n > 0 {
                    d.push(')');
                }
            }
            if let Some(b) = &i.otherwise {
                d.push_str(" (else ");
                block(d, b);
                d.push(')');
            }
            d.push(')');
        }
        StmtKind::While(w) => {
            open(d, if w.until { "until " } else { "while " });
            expr(d, &w.cond);
            sp(d);
            block(d, &w.body);
            d.push(')');
        }
        StmtKind::Repeat(w) => {
            open(
                d,
                if w.until {
                    "repeat-until "
                } else {
                    "repeat-while "
                },
            );
            block(d, &w.body);
            sp(d);
            expr(d, &w.cond);
            d.push(')');
        }
        StmtKind::Loop(l) => {
            open(d, "loop");
            for part in [&l.init, &l.cond, &l.step] {
                sp(d);
                match part {
                    Some(e) => expr(d, e),
                    None => d.push('_'),
                }
            }
            sp(d);
            block(d, &l.body);
            d.push(')');
        }
        StmtKind::For(eb) => expr_block(d, "for ", eb),
        StmtKind::Given(eb) => expr_block(d, "given ", eb),
        StmtKind::When(eb) => expr_block(d, "when ", eb),
        StmtKind::Default(b) => {
            open(d, "default ");
            block(d, b);
            d.push(')');
        }
        StmtKind::Whenever(eb) => expr_block(d, "whenever ", eb),
        StmtKind::Use(u) => {
            open(
                d,
                match u.kind {
                    UseKind::Use => "use ",
                    UseKind::Need => "need ",
                    UseKind::Import => "import ",
                    UseKind::No => "no ",
                },
            );
            d.push_str(&u.module);
            for a in &u.adverbs {
                d.push(':');
                d.push_str(&a.name);
                match &a.value {
                    Some(v) => {
                        d.push('<');
                        d.push_str(v);
                        d.push('>');
                    }
                    None => d.push_str("(?)"),
                }
            }
            if let Some(a) = &u.args {
                sp(d);
                expr(d, a);
            }
            d.push(')');
        }
        StmtKind::Also(ts) => {
            open(d, "also");
            for t in ts {
                sp(d);
                trait_(d, t);
            }
            d.push(')');
        }
        StmtKind::Modified(m) => {
            let head = match m.modifier {
                Modifier::If => "if-mod ",
                Modifier::Unless => "unless-mod ",
                Modifier::With => "with-mod ",
                Modifier::Without => "without-mod ",
                Modifier::While => "while-mod ",
                Modifier::Until => "until-mod ",
                Modifier::For => "for-mod ",
                Modifier::Given => "given-mod ",
                Modifier::When => "when-mod ",
            };
            open(d, head);
            expr(d, &m.expr);
            sp(d);
            stmt(d, &m.stmt);
            d.push(')');
        }
    }
    for _ in &s.labels {
        d.push(')');
    }
}

fn expr_block(d: &mut String, head: &str, eb: &ExprBlock) {
    open(d, head);
    expr(d, &eb.expr);
    sp(d);
    block(d, &eb.body);
    d.push(')');
}

fn block(d: &mut String, b: &Block) {
    if b.implicit {
        for (i, s) in b.stmts.iter().enumerate() {
            if i > 0 {
                sp(d);
            }
            stmt(d, s);
        }
        return;
    }
    match &b.sig {
        Some(sig) => {
            open(d, "-> ");
            signature(d, sig);
        }
        None => open(d, "block"),
    }
    if !b.placeholders.is_empty() {
        d.push_str(" (ph");
        for p in &b.placeholders {
            sp(d);
            var(d, p);
        }
        d.push(')');
    }
    for s in &b.stmts {
        sp(d);
        stmt(d, s);
    }
    d.push(')');
}

fn var(d: &mut String, v: &VarName) {
    d.push_str(match v.sigil {
        Sigil::Scalar => "$",
        Sigil::Array => "@",
        Sigil::Hash => "%",
        Sigil::Code => "&",
        Sigil::None => "\\",
    });
    d.push_str(match v.twigil {
        Twigil::None => "",
        Twigil::Attr => "!",
        Twigil::Public => ".",
        Twigil::Dynamic => "*",
        Twigil::CompileTime => "?",
        Twigil::Placeholder => "^",
        Twigil::NamedPlaceholder => ":",
    });
    d.push_str(&v.name);
}

fn infix_op(d: &mut String, op: &InfixOp) {
    match op {
        InfixOp::Op(b) => d.push_str(b.symbol()),
        InfixOp::User(s) => d.push_str(s),
        InfixOp::Not(i) => {
            d.push('!');
            infix_op(d, i);
        }
        InfixOp::Reverse(i) => {
            d.push('R');
            infix_op(d, i);
        }
        InfixOp::Zip(i) => {
            d.push('Z');
            infix_op(d, i);
        }
        InfixOp::Cross(i) => {
            d.push('X');
            infix_op(d, i);
        }
        InfixOp::Hyper {
            op,
            dwim_left,
            dwim_right,
        } => {
            d.push_str(if *dwim_left { "«" } else { "»" });
            infix_op(d, op);
            d.push_str(if *dwim_right { "»" } else { "«" });
        }
    }
}

fn prefix_sym(op: &PrefixOp) -> &str {
    match op {
        PrefixOp::Not => "!",
        PrefixOp::Num => "+",
        PrefixOp::Neg => "-",
        PrefixOp::Str => "~",
        PrefixOp::Bool => "?",
        PrefixOp::BitNot => "+^",
        PrefixOp::Upto => "^",
        PrefixOp::Slip => "|",
        PrefixOp::PreInc => "++",
        PrefixOp::PreDec => "--",
        PrefixOp::So => "so",
        PrefixOp::LooseNot => "not",
        PrefixOp::Temp => "temp",
        PrefixOp::Let => "let",
        PrefixOp::User(s) => s,
    }
}

fn args(d: &mut String, a: &[Arg]) {
    for arg in a {
        sp(d);
        match arg {
            Arg::Pos(e) => expr(d, e),
            Arg::Named { name, value, .. } => {
                open(d, ":");
                d.push_str(name);
                sp(d);
                expr(d, value);
                d.push(')');
            }
        }
    }
}

fn type_ref(d: &mut String, t: &TypeRef) {
    if t.capture {
        d.push_str("::");
    }
    d.push_str(&t.name);
    if !t.params.is_empty() {
        d.push('[');
        for (i, p) in t.params.iter().enumerate() {
            if i > 0 {
                d.push(',');
            }
            type_ref(d, p);
        }
        d.push(']');
    }
    d.push_str(match t.smiley {
        Smiley::None => "",
        Smiley::Defined => ":D",
        Smiley::Undefined => ":U",
        Smiley::Any => ":_",
    });
    if let Some(c) = &t.coerce_from {
        d.push('(');
        type_ref(d, c);
        d.push(')');
    }
}

fn trait_(d: &mut String, t: &Trait) {
    open(
        d,
        match t.verb {
            TraitVerb::Is => "is",
            TraitVerb::Does => "does",
            TraitVerb::Returns => "returns",
            TraitVerb::Of => "of",
            TraitVerb::Handles => "handles",
            TraitVerb::Hides => "hides",
        },
    );
    if let Some(ty) = &t.ty {
        sp(d);
        type_ref(d, ty);
    }
    if let Some(a) = &t.arg {
        sp(d);
        expr(d, a);
    }
    d.push(')');
}

fn signature(d: &mut String, s: &Signature) {
    open(d, "sig");
    for p in &s.params {
        sp(d);
        param(d, p);
    }
    if let Some(r) = &s.returns {
        d.push_str(" --> ");
        type_ref(d, r);
    }
    d.push(')');
}

fn param(d: &mut String, p: &Param) {
    let mut s = String::new();
    if let Some(t) = &p.ty {
        type_ref(&mut s, t);
        s.push(' ');
    }
    if let Some(v) = p.value() {
        expr(&mut s, v);
        s.push(' ');
    }
    match p.kind {
        ParamKind::Positional => {}
        ParamKind::Named => {
            let simple = p.names.len() == 1 && p.var.as_ref().is_some_and(|v| v.name == p.names[0]);
            s.push(':');
            if !simple {
                for (i, n) in p.names.iter().enumerate() {
                    if i > 0 {
                        s.push(':');
                    }
                    s.push_str(n);
                }
                s.push('(');
            }
        }
        ParamKind::SlurpyFlat | ParamKind::SlurpyHash => s.push('*'),
        ParamKind::SlurpyLol => s.push_str("**"),
        ParamKind::SlurpyOneArg => s.push('+'),
        ParamKind::Capture => s.push('|'),
    }
    match &p.var {
        Some(v) if p.kind == ParamKind::Capture => s.push_str(&v.name),
        Some(v) => var(&mut s, v),
        None => {}
    }
    if p.kind == ParamKind::Named
        && !(p.names.len() == 1 && p.var.as_ref().is_some_and(|v| v.name == p.names[0]))
    {
        s.push(')');
    }
    match p.kind {
        ParamKind::Positional if p.optional && p.default().is_none() => s.push('?'),
        ParamKind::Named if !p.optional => s.push('!'),
        _ => {}
    }
    if p.invocant {
        s.push(':');
    }
    if let Some(ss) = p.sub_sig() {
        s.push(' ');
        signature(&mut s, ss);
    }
    for t in &p.traits {
        s.push(' ');
        trait_(&mut s, t);
    }
    if let Some(c) = p.constraint() {
        s.push_str(" where ");
        expr(&mut s, c);
    }
    if let Some(dv) = p.default() {
        s.push_str(" = ");
        expr(&mut s, dv);
    }
    let s = s.trim();
    if s.contains(' ') && !s.starts_with('(') {
        d.push('(');
        d.push_str(s);
        d.push(')');
    } else {
        d.push_str(s);
    }
}

fn scope_name(s: Scope) -> &'static str {
    match s {
        Scope::My => "my",
        Scope::Our => "our",
        Scope::State => "state",
        Scope::Has => "has",
        Scope::Anon => "anon",
    }
}

fn multi_prefix(d: &mut String, m: Multi) {
    d.push_str(match m {
        Multi::None => "",
        Multi::Only => "only-",
        Multi::Multi => "multi-",
        Multi::Proto => "proto-",
    });
}

fn expr(d: &mut String, e: &Expr) {
    match &e.kind {
        ExprKind::Int(i) => {
            d.push_str(match i.radix {
                16 => "0x",
                8 => "0o",
                2 => "0b",
                _ => "",
            });
            d.push_str(&i.digits);
        }
        ExprKind::Num(s) | ExprKind::Dec(s) => d.push_str(s),
        ExprKind::Str(s) => q(d, s),
        ExprKind::Interp(parts) => {
            open(d, "interp");
            str_parts(d, parts);
            d.push(')');
        }
        ExprKind::Words(ws) => {
            open(d, "words");
            for w in ws {
                sp(d);
                d.push_str(w);
            }
            d.push(')');
        }
        ExprKind::InterpWords(parts) => {
            open(d, "interp-words");
            str_parts(d, parts);
            d.push(')');
        }
        ExprKind::Regex(r) => regex_lit(d, r),
        ExprKind::Var(v) => var(d, v),
        ExprKind::AnonVar(s) => d.push_str(match s {
            Sigil::Scalar => "$",
            Sigil::Array => "@",
            Sigil::Hash => "%",
            Sigil::Code => "&",
            Sigil::None => "\\",
        }),
        ExprKind::MatchPos(n) => {
            d.push('$');
            push_u32(d, *n);
        }
        ExprKind::MatchNamed(n) => {
            d.push_str("$<");
            d.push_str(n);
            d.push('>');
        }
        ExprKind::SelfRef => d.push_str("self"),
        ExprKind::Ident(n) => d.push_str(n),
        ExprKind::Type(t) => {
            open(d, "type ");
            type_ref(d, t);
            d.push(')');
        }
        ExprKind::Whatever => d.push('*'),
        ExprKind::WhateverCode { arity, body } => {
            open(d, "wc ");
            push_u32(d, *arity);
            sp(d);
            expr(d, body);
            d.push(')');
        }
        ExprKind::WhateverParam(n) => {
            d.push('*');
            push_u32(d, *n);
        }
        ExprKind::Stub(k) => d.push_str(match k {
            StubKind::Fail => "...",
            StubKind::Die => "!!!",
            StubKind::Warn => "???",
        }),
        ExprKind::Call { name, args: a } => {
            open(d, "call ");
            d.push_str(name);
            args(d, a);
            d.push(')');
        }
        ExprKind::CallExpr { callee, args: a } => {
            open(d, "callexpr ");
            expr(d, callee);
            args(d, a);
            d.push(')');
        }
        ExprKind::MethodCall(m) => {
            d.push('(');
            if m.hyper {
                d.push('»');
            }
            d.push_str(match m.kind {
                CallKind::Plain => ".",
                CallKind::Maybe => ".?",
                CallKind::All => ".+",
                CallKind::Any => ".*",
                CallKind::Meta => ".^",
                CallKind::Private => "!",
            });
            if m.mutate {
                d.push('=');
            }
            match &m.name {
                MethodName::Named(n) => d.push_str(n),
                MethodName::Indirect(e) => {
                    open(d, "indirect ");
                    expr(d, e);
                    d.push(')');
                }
                MethodName::Code(e) => {
                    open(d, "code ");
                    expr(d, e);
                    d.push(')');
                }
            }
            sp(d);
            match &m.invocant {
                Some(i) => expr(d, i),
                None => d.push('_'),
            }
            args(d, &m.args);
            d.push(')');
        }
        ExprKind::Index(ix) => {
            open(d, if ix.assoc { "{} " } else { "[] " });
            expr(d, &ix.target);
            if let Some(i) = &ix.index {
                sp(d);
                expr(d, i);
            }
            args(d, &ix.adverbs);
            d.push(')');
        }
        ExprKind::Prefix { op, expr: x } => {
            open(d, "pre:");
            d.push_str(prefix_sym(op));
            sp(d);
            expr(d, x);
            d.push(')');
        }
        ExprKind::Postfix { op, expr: x } => {
            open(d, "post:");
            d.push_str(match op {
                PostfixOp::Inc => "++",
                PostfixOp::Dec => "--",
                PostfixOp::User(s) => s,
            });
            sp(d);
            expr(d, x);
            d.push(')');
        }
        ExprKind::Infix { op, lhs, rhs } => {
            d.push('(');
            infix_op(d, op);
            sp(d);
            expr(d, lhs);
            sp(d);
            expr(d, rhs);
            d.push(')');
        }
        ExprKind::ListInfix { op, items } => {
            d.push('(');
            infix_op(d, op);
            for i in items {
                sp(d);
                expr(d, i);
            }
            d.push(')');
        }
        ExprKind::Chain { first, rest } => {
            open(d, "chain ");
            expr(d, first);
            for (op, x) in rest {
                sp(d);
                infix_op(d, op);
                sp(d);
                expr(d, x);
            }
            d.push(')');
        }
        ExprKind::Ternary {
            cond,
            then,
            otherwise,
        } => {
            open(d, "?? ");
            expr(d, cond);
            sp(d);
            expr(d, then);
            sp(d);
            expr(d, otherwise);
            d.push(')');
        }
        ExprKind::Assign {
            target,
            value,
            op,
            list,
        } => {
            d.push('(');
            if let Some(op) = op {
                infix_op(d, op);
            }
            d.push('=');
            if *list {
                d.push_str("list");
            }
            sp(d);
            expr(d, target);
            sp(d);
            expr(d, value);
            d.push(')');
        }
        ExprKind::Bind {
            target,
            value,
            readonly,
        } => {
            open(d, if *readonly { "::= " } else { ":= " });
            expr(d, target);
            sp(d);
            expr(d, value);
            d.push(')');
        }
        ExprKind::Pair { key, value } => {
            open(d, "=> ");
            expr(d, key);
            sp(d);
            expr(d, value);
            d.push(')');
        }
        ExprKind::List(items) => {
            open(d, "list");
            for i in items {
                sp(d);
                expr(d, i);
            }
            d.push(')');
        }
        ExprKind::Array(x) => {
            open(d, "array");
            if let Some(x) = x {
                sp(d);
                expr(d, x);
            }
            d.push(')');
        }
        ExprKind::Hash(x) => {
            open(d, "hash");
            if let Some(x) = x {
                sp(d);
                expr(d, x);
            }
            d.push(')');
        }
        ExprKind::Contextualize { sigil, expr: x } => {
            open(
                d,
                match sigil {
                    Sigil::Scalar => "ctx$ ",
                    Sigil::Array => "ctx@ ",
                    Sigil::Hash => "ctx% ",
                    Sigil::Code => "ctx& ",
                    Sigil::None => "ctx ",
                },
            );
            expr(d, x);
            d.push(')');
        }
        ExprKind::Reduce {
            op,
            triangle,
            args: a,
        } => {
            open(d, if *triangle { "reduce\\" } else { "reduce" });
            infix_op(d, op);
            args(d, a);
            d.push(')');
        }
        ExprKind::Block(b) => block(d, b),
        ExprKind::Routine(r) => routine(d, r),
        ExprKind::Package(p) => {
            d.push('(');
            if let Some(s) = p.scope {
                d.push_str(scope_name(s));
                d.push('-');
            }
            if p.unit {
                d.push_str("unit-");
            }
            d.push_str(match p.kind {
                PackageKind::Class => "class",
                PackageKind::Role => "role",
                PackageKind::Grammar => "grammar",
                PackageKind::Module => "module",
                PackageKind::Package => "package",
            });
            if let Some(n) = &p.name {
                sp(d);
                d.push_str(&n.name);
            }
            if let Some(ps) = &p.params {
                sp(d);
                signature(d, ps);
            }
            for t in &p.traits {
                sp(d);
                trait_(d, t);
            }
            sp(d);
            block(d, &p.body);
            d.push(')');
        }
        ExprKind::VarDecl(v) => {
            d.push('(');
            d.push_str(scope_name(v.scope));
            if v.constant {
                d.push_str("-constant");
            }
            if let Some(t) = &v.ty {
                sp(d);
                type_ref(d, t);
            }
            sp(d);
            match &v.target {
                DeclTarget::Var(n) if n.sigil == Sigil::None && v.constant => d.push_str(&n.name),
                DeclTarget::Var(n) => var(d, n),
                DeclTarget::List(s) => signature(d, s),
            }
            if let Some(s) = &v.shape {
                d.push_str(" [");
                expr(d, s);
                d.push(']');
            }
            for t in &v.traits {
                sp(d);
                trait_(d, t);
            }
            if let Some(c) = &v.constraint {
                d.push_str(" (where ");
                expr(d, c);
                d.push(')');
            }
            match &v.init {
                None => {}
                Some(VarInit::Assign(x)) => {
                    d.push_str(" (= ");
                    expr(d, x);
                    d.push(')');
                }
                Some(VarInit::Bind(x)) => {
                    d.push_str(" (:= ");
                    expr(d, x);
                    d.push(')');
                }
                Some(VarInit::DotAssign(x)) => {
                    d.push_str(" (.= ");
                    expr(d, x);
                    d.push(')');
                }
            }
            d.push(')');
        }
        ExprKind::Enum(en) => {
            d.push('(');
            if let Some(s) = en.scope {
                d.push_str(scope_name(s));
                d.push('-');
            }
            d.push_str("enum");
            if let Some(n) = &en.name {
                sp(d);
                d.push_str(&n.name);
            }
            if let Some(b) = &en.base {
                d.push_str(" (of ");
                type_ref(d, b);
                d.push(')');
            }
            for t in &en.traits {
                sp(d);
                trait_(d, t);
            }
            sp(d);
            expr(d, &en.values);
            d.push(')');
        }
        ExprKind::Subset(s) => {
            open(d, "subset ");
            d.push_str(&s.name.name);
            if let Some(o) = &s.of {
                d.push_str(" (of ");
                type_ref(d, o);
                d.push(')');
            }
            for t in &s.traits {
                sp(d);
                trait_(d, t);
            }
            if let Some(c) = &s.constraint {
                d.push_str(" (where ");
                expr(d, c);
                d.push(')');
            }
            d.push(')');
        }
        ExprKind::RegexDecl(r) => {
            d.push('(');
            if let Some(s) = r.scope {
                d.push_str(scope_name(s));
                d.push('-');
            }
            multi_prefix(d, r.multi);
            d.push_str(match r.kind {
                RegexDeclKind::Token => "token ",
                RegexDeclKind::Rule => "rule ",
                RegexDeclKind::Regex => "regex ",
            });
            d.push_str(&r.name.name);
            if let Some(s) = &r.sig {
                sp(d);
                signature(d, s);
            }
            for t in &r.traits {
                sp(d);
                trait_(d, t);
            }
            sp(d);
            match &r.body {
                Some(b) => rx(d, &b.node),
                None => d.push_str("{*}"),
            }
            d.push(')');
        }
        ExprKind::StmtPrefix { prefix, body } => {
            open(
                d,
                match prefix {
                    StmtPrefix::Do => "do ",
                    StmtPrefix::Try => "try ",
                    StmtPrefix::Gather => "gather ",
                    StmtPrefix::Start => "start ",
                    StmtPrefix::React => "react ",
                    StmtPrefix::Supply => "supply ",
                    StmtPrefix::Lazy => "lazy ",
                    StmtPrefix::Eager => "eager ",
                    StmtPrefix::Sink => "sink ",
                    StmtPrefix::Quietly => "quietly ",
                    StmtPrefix::Once => "once ",
                },
            );
            block(d, body);
            d.push(')');
        }
        ExprKind::Phaser { kind, body } => {
            open(
                d,
                match kind {
                    PhaserKind::Begin => "BEGIN ",
                    PhaserKind::Check => "CHECK ",
                    PhaserKind::Init => "INIT ",
                    PhaserKind::End => "END ",
                    PhaserKind::Enter => "ENTER ",
                    PhaserKind::Leave => "LEAVE ",
                    PhaserKind::Keep => "KEEP ",
                    PhaserKind::Undo => "UNDO ",
                    PhaserKind::First => "FIRST ",
                    PhaserKind::Next => "NEXT ",
                    PhaserKind::Last => "LAST ",
                    PhaserKind::Pre => "PRE ",
                    PhaserKind::Post => "POST ",
                    PhaserKind::Catch => "CATCH ",
                    PhaserKind::Control => "CONTROL ",
                    PhaserKind::Quit => "QUIT ",
                    PhaserKind::Close => "CLOSE ",
                },
            );
            block(d, body);
            d.push(')');
        }
        ExprKind::Control(c) => {
            open(
                d,
                match c.kind {
                    ControlKind::Return => "return",
                    ControlKind::Take => "take",
                    ControlKind::Emit => "emit",
                    ControlKind::Done => "done",
                    ControlKind::Last => "last",
                    ControlKind::Next => "next",
                    ControlKind::Redo => "redo",
                    ControlKind::Succeed => "succeed",
                    ControlKind::Proceed => "proceed",
                },
            );
            if let Some(l) = &c.label {
                sp(d);
                d.push_str(&l.name);
            }
            if let Some(v) = &c.value {
                sp(d);
                expr(d, v);
            }
            d.push(')');
        }
    }
}

fn routine(d: &mut String, r: &RoutineDecl) {
    d.push('(');
    if let Some(s) = r.scope {
        d.push_str(scope_name(s));
        d.push('-');
    }
    multi_prefix(d, r.multi);
    d.push_str(match r.kind {
        RoutineKind::Sub => "sub",
        RoutineKind::Method => "method",
        RoutineKind::Submethod => "submethod",
    });
    if let Some(n) = &r.name {
        sp(d);
        if r.private {
            d.push('!');
        }
        if r.meta {
            d.push('^');
        }
        d.push_str(&n.name);
    }
    if let Some(s) = &r.sig {
        sp(d);
        signature(d, s);
    }
    for t in &r.traits {
        sp(d);
        trait_(d, t);
    }
    sp(d);
    if r.onlystar {
        d.push_str("{*}");
    } else {
        block(d, &r.body);
    }
    d.push(')');
}

fn str_parts(d: &mut String, parts: &[StrPart]) {
    for p in parts {
        sp(d);
        match p {
            StrPart::Lit(s) => q(d, s),
            StrPart::Expr(e) => expr(d, e),
        }
    }
}

fn regex_lit(d: &mut String, r: &RegexLit) {
    open(
        d,
        match r.kind {
            RegexLitKind::Rx => "rx",
            RegexLitKind::Match => "m",
            RegexLitKind::Subst => "s",
            RegexLitKind::SubstCopy => "S",
        },
    );
    args(d, &r.adverbs);
    sp(d);
    rx(d, &r.regex.node);
    if let Some(rep) = &r.replacement {
        sp(d);
        expr(d, rep);
    }
    d.push(')');
}

fn rx_list(d: &mut String, head: &str, items: &[RxNode]) {
    open(d, head);
    for i in items {
        sp(d);
        rx(d, i);
    }
    d.push(')');
}

fn builtin(d: &mut String, c: BuiltinClass, negated: bool) {
    let ch = match c {
        BuiltinClass::Digit => 'd',
        BuiltinClass::Word => 'w',
        BuiltinClass::Space => 's',
        BuiltinClass::HSpace => 'h',
        BuiltinClass::VSpace => 'v',
        BuiltinClass::Newline => 'n',
        BuiltinClass::Tab => 't',
        BuiltinClass::Return => 'r',
        BuiltinClass::Escape => 'e',
        BuiltinClass::FormFeed => 'f',
    };
    d.push('\\');
    d.push(if negated { ch.to_ascii_uppercase() } else { ch });
}

fn class_char(d: &mut String, c: char) {
    match c {
        '\n' => d.push_str("\\n"),
        '\t' => d.push_str("\\t"),
        ']' | '\\' | ' ' => {
            d.push('\\');
            d.push(c);
        }
        c => d.push(c),
    }
}

fn rx(d: &mut String, n: &RxNode) {
    match &n.kind {
        RxKind::Empty => d.push_str("(empty)"),
        RxKind::Literal { text, icase } => {
            d.push('\'');
            for c in text.chars() {
                match c {
                    '\'' => d.push_str("\\'"),
                    '\n' => d.push_str("\\n"),
                    '\t' => d.push_str("\\t"),
                    c => d.push(c),
                }
            }
            d.push('\'');
            if *icase {
                d.push('i');
            }
        }
        RxKind::Any => d.push('.'),
        RxKind::Builtin { class, negated } => builtin(d, *class, *negated),
        RxKind::Class { class, icase } => {
            open(d, "class");
            for (neg, set) in &class.terms {
                d.push_str(if *neg { " -" } else { " +" });
                match set {
                    ClassSet::Chars { ranges, classes } => {
                        d.push('[');
                        let mut first = true;
                        for (lo, hi) in ranges {
                            if !first {
                                sp(d);
                            }
                            first = false;
                            class_char(d, *lo);
                            if lo != hi {
                                d.push_str("..");
                                class_char(d, *hi);
                            }
                        }
                        for (c, neg) in classes {
                            if !first {
                                sp(d);
                            }
                            first = false;
                            builtin(d, *c, *neg);
                        }
                        d.push(']');
                    }
                    ClassSet::Named(n) => d.push_str(n),
                    ClassSet::Prop(n, neg) => {
                        d.push(':');
                        if *neg {
                            d.push('!');
                        }
                        d.push_str(n);
                    }
                }
            }
            if *icase {
                d.push_str(" :i");
            }
            d.push(')');
        }
        RxKind::Anchor(a) => d.push_str(match a {
            RxAnchor::Start => "^",
            RxAnchor::End => "$",
            RxAnchor::LineStart => "^^",
            RxAnchor::LineEnd => "$$",
            RxAnchor::WordStart => "<<",
            RxAnchor::WordEnd => ">>",
            RxAnchor::WordBoundary => "<|w>",
            RxAnchor::NotWordBoundary => "<!|w>",
        }),
        RxKind::Seq(items) => rx_list(d, "seq", items),
        RxKind::Alt(items) => rx_list(d, "|", items),
        RxKind::AltSeq(items) => rx_list(d, "||", items),
        RxKind::Conj(items) => rx_list(d, "&", items),
        RxKind::ConjSeq(items) => rx_list(d, "&&", items),
        RxKind::Group(x) => {
            open(d, "group ");
            rx(d, x);
            d.push(')');
        }
        RxKind::Capture(x) => {
            open(d, "cap ");
            rx(d, x);
            d.push(')');
        }
        RxKind::Quant(qn) => {
            d.push('(');
            match (qn.min, qn.max) {
                (0, None) => d.push('*'),
                (1, None) => d.push('+'),
                (0, Some(1)) => d.push('?'),
                (lo, hi) => {
                    d.push_str("** ");
                    push_u32(d, lo);
                    if hi != Some(lo) {
                        d.push_str("..");
                        match hi {
                            Some(h) => push_u32(d, h),
                            None => d.push('*'),
                        }
                    }
                }
            }
            d.push_str(match qn.greed {
                Greed::Greedy => "",
                Greed::Frugal => "?",
                Greed::Possessive => ":",
            });
            sp(d);
            rx(d, &qn.atom);
            if let Some(s) = &qn.sep {
                d.push_str(if qn.trailing_sep { " %% " } else { " % " });
                rx(d, s);
            }
            d.push(')');
        }
        RxKind::Named { name, node } => {
            open(d, "= ");
            d.push_str(name);
            sp(d);
            rx(d, node);
            d.push(')');
        }
        RxKind::Subrule(s) => {
            d.push('<');
            match s.zero_width {
                Some(false) => d.push('?'),
                Some(true) => d.push('!'),
                None => {
                    if s.lexical {
                        d.push('&');
                    } else if !s.capture {
                        d.push('.');
                    }
                }
            }
            if let Some(a) = &s.alias {
                d.push_str(a);
                d.push('=');
            }
            d.push_str(&s.name);
            if !s.args.is_empty() {
                d.push('(');
                let mut t = String::new();
                args(&mut t, &s.args);
                d.push_str(t.trim_start());
                d.push(')');
            }
            if let Some(a) = &s.regex_arg {
                sp(d);
                rx(d, a);
            }
            d.push('>');
        }
        RxKind::CodeAssert { code, negated } => {
            open(d, if *negated { "<!{}> " } else { "<?{}> " });
            block(d, code);
            d.push(')');
        }
        RxKind::Code(b) => {
            open(d, "code ");
            block(d, b);
            d.push(')');
        }
        RxKind::Decl(s) => {
            open(d, "decl ");
            stmt(d, s);
            d.push(')');
        }
        RxKind::Interp {
            expr: e,
            as_regex,
            icase,
        } => {
            open(d, if *as_regex { "interp-rx " } else { "interp " });
            expr(d, e);
            if *icase {
                d.push_str(" :i");
            }
            d.push(')');
        }
        RxKind::Backref(b) => match b {
            Backref::Pos(n) => {
                d.push('$');
                push_u32(d, *n);
            }
            Backref::Named(n) => {
                d.push_str("$<");
                d.push_str(n);
                d.push('>');
            }
        },
        RxKind::CaptureStart => d.push_str("<("),
        RxKind::CaptureEnd => d.push_str(")>"),
        RxKind::Pass => d.push_str("<?>"),
        RxKind::Fail => d.push_str("<!>"),
    }
}
