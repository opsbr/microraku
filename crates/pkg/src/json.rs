//! A strict JSON (RFC 8259) reader and writer for META6.json files and
//! the zef index.
//!
//! * Strict: no comments, trailing commas, `NaN`, single quotes, leading
//!   zeros or a byte-order mark; input must be UTF-8; control characters
//!   inside strings must be escaped; `\u` escapes pair surrogates (a lone
//!   surrogate is an error).
//! * Numbers are kept as their source text ([`Value::Number`]), so
//!   rewriting a META6.json keeps `1.0` as `1.0`.
//! * Objects keep their key order and reject duplicate keys.
//! * Limits: nesting depth [`MAX_DEPTH`], strings [`MAX_STRING`] bytes,
//!   numbers 64 characters ([`parse`]; [`ArrayStream`] only finds element
//!   ends and leaves the limits to the parse of each element).
//! * [`ArrayStream`] walks a top-level array one element at a time and
//!   returns each element's source text after checking its syntax, without
//!   building it, so the 11 MB index costs one pass and only the elements
//!   the caller keeps are parsed into values.

use std::collections::HashSet;
use std::fmt::Write as _;

/// Deepest nesting of arrays and objects accepted.
pub const MAX_DEPTH: usize = 64;
/// Longest string (after unescaping) accepted, in bytes.
pub const MAX_STRING: usize = 1024 * 1024;

/// A JSON value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    /// `null`
    Null,
    /// `true` or `false`
    Bool(bool),
    /// A number, as written.
    Number(String),
    /// A string.
    String(String),
    /// An array.
    Array(Vec<Value>),
    /// An object, in source order; keys are unique.
    Object(Vec<(String, Value)>),
}

impl Value {
    /// The member `key` of an object.
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The member `key` of an object, mutably.
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        match self {
            Value::Object(m) => m.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Sets `key` of an object: replaces the value in place, or appends.
    /// Does nothing on a non-object.
    pub fn set(&mut self, key: &str, value: Value) {
        if let Value::Object(m) = self {
            match m.iter_mut().find(|(k, _)| k == key) {
                Some(slot) => slot.1 = value,
                None => m.push((key.to_string(), value)),
            }
        }
    }

    /// The string, if this is one.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    /// The elements, if this is an array.
    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    /// The members, if this is an object.
    pub fn as_object(&self) -> Option<&[(String, Value)]> {
        match self {
            Value::Object(m) => Some(m),
            _ => None,
        }
    }

    /// Nesting depth: 0 for a scalar, 1 for an array or object of scalars.
    pub fn depth(&self) -> usize {
        // Iterative: a value built by [`parse`] is at most MAX_DEPTH deep,
        // but this must not overflow the stack for any value.
        let mut deepest = 0;
        let mut stack = vec![(self, 0usize)];
        while let Some((v, d)) = stack.pop() {
            match v {
                Value::Array(a) => stack.extend(a.iter().map(|x| (x, d + 1))),
                Value::Object(m) => stack.extend(m.iter().map(|(_, x)| (x, d + 1))),
                _ => {}
            }
            if matches!(v, Value::Array(_) | Value::Object(_)) {
                deepest = deepest.max(d + 1);
            }
        }
        deepest
    }

    /// A short name of the value's type, for messages.
    pub fn kind(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "a boolean",
            Value::Number(_) => "a number",
            Value::String(_) => "a string",
            Value::Array(_) => "an array",
            Value::Object(_) => "an object",
        }
    }
}

/// Parses one JSON document (surrounding whitespace allowed).
pub fn parse(text: &str) -> Result<Value, String> {
    let mut p = Parser::new(text);
    p.ws();
    let v = p.value(0)?;
    p.ws();
    if p.pos != p.b.len() {
        return Err(p.error("unexpected text after the JSON value"));
    }
    Ok(v)
}

/// Parses bytes: they must be UTF-8 without a byte-order mark.
pub fn parse_bytes(bytes: &[u8]) -> Result<Value, String> {
    parse(utf8(bytes)?)
}

/// Checks that `bytes` are UTF-8 without a byte-order mark.
pub fn utf8(bytes: &[u8]) -> Result<&str, String> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Err("JSON error: a byte-order mark is not allowed".into());
    }
    std::str::from_utf8(bytes)
        .map_err(|e| format!("JSON error: invalid UTF-8 at byte {}", e.valid_up_to()))
}

struct Parser<'a> {
    text: &'a str,
    b: &'a [u8],
    pos: usize,
    /// Apply the value limits (string and number length, lone
    /// surrogates); off while [`ArrayStream`] only finds element ends.
    strict: bool,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str) -> Self {
        Parser {
            text,
            b: text.as_bytes(),
            pos: 0,
            strict: true,
        }
    }

    fn error(&self, msg: &str) -> String {
        let upto = &self.text.as_bytes()[..self.pos.min(self.b.len())];
        let line = upto.iter().filter(|&&c| c == b'\n').count() + 1;
        let col = upto.len() - upto.iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1) + 1;
        format!("JSON error at line {line}, column {col}: {msg}")
    }

    fn ws(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.b.get(self.pos) {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.pos).copied()
    }

    fn literal(&mut self, word: &str) -> Result<(), String> {
        if self.b[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            Ok(())
        } else {
            Err(self.error("invalid literal"))
        }
    }

    /// Parses a value and builds it.
    fn value(&mut self, depth: usize) -> Result<Value, String> {
        match self.peek() {
            None => Err(self.error("unexpected end of input")),
            Some(b'{') => {
                if depth >= MAX_DEPTH {
                    return Err(self.error("nesting is too deep"));
                }
                self.pos += 1;
                let mut members: Vec<(String, Value)> = Vec::new();
                let mut seen: HashSet<String> = HashSet::new();
                self.ws();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Ok(Value::Object(members));
                }
                loop {
                    self.ws();
                    if self.peek() != Some(b'"') {
                        return Err(self.error("expected a string key"));
                    }
                    let key_pos = self.pos;
                    let mut key = String::new();
                    self.string(Some(&mut key))?;
                    if !seen.insert(key.clone()) {
                        self.pos = key_pos;
                        return Err(self.error(&format!("duplicate key \"{}\"", short(&key))));
                    }
                    self.ws();
                    if self.peek() != Some(b':') {
                        return Err(self.error("expected ':'"));
                    }
                    self.pos += 1;
                    self.ws();
                    let v = self.value(depth + 1)?;
                    members.push((key, v));
                    self.ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            return Ok(Value::Object(members));
                        }
                        _ => return Err(self.error("expected ',' or '}'")),
                    }
                }
            }
            Some(b'[') => {
                if depth >= MAX_DEPTH {
                    return Err(self.error("nesting is too deep"));
                }
                self.pos += 1;
                let mut items = Vec::new();
                self.ws();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Ok(Value::Array(items));
                }
                loop {
                    self.ws();
                    items.push(self.value(depth + 1)?);
                    self.ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            return Ok(Value::Array(items));
                        }
                        _ => return Err(self.error("expected ',' or ']'")),
                    }
                }
            }
            Some(b'"') => {
                let mut s = String::new();
                self.string(Some(&mut s))?;
                Ok(Value::String(s))
            }
            Some(b't') => self.literal("true").map(|_| Value::Bool(true)),
            Some(b'f') => self.literal("false").map(|_| Value::Bool(false)),
            Some(b'n') => self.literal("null").map(|_| Value::Null),
            Some(b'-' | b'0'..=b'9') => {
                let start = self.pos;
                self.number()?;
                Ok(Value::Number(self.text[start..self.pos].to_string()))
            }
            Some(_) => Err(self.error("unexpected character")),
        }
    }

    /// Checks a value's syntax without building it, for [`ArrayStream`].
    ///
    /// Only what decides where the value ends is checked here: brackets,
    /// separators, string quotes and escapes, number and literal shapes.
    /// The value parser's limits (nesting depth, string and number length,
    /// lone surrogates) are not applied: an element that breaks one is the
    /// element parser's to reject, on its own, so one odd element of a
    /// public index never makes the whole index unusable. The walk is
    /// iterative (no recursion, so no depth limit is needed for safety).
    fn skip(&mut self) -> Result<(), String> {
        // Closing brackets of the open containers.
        let mut open: Vec<u8> = Vec::new();
        loop {
            // At a value.
            match self.peek() {
                Some(c @ (b'{' | b'[')) => {
                    let close = if c == b'{' { b'}' } else { b']' };
                    self.pos += 1;
                    self.ws();
                    if self.peek() == Some(close) {
                        self.pos += 1;
                    } else {
                        open.push(close);
                        if close == b'}' {
                            self.skip_key()?;
                        }
                        continue;
                    }
                }
                Some(b'"') => self.string(None)?,
                Some(b't') => self.literal("true")?,
                Some(b'f') => self.literal("false")?,
                Some(b'n') => self.literal("null")?,
                Some(b'-' | b'0'..=b'9') => self.number()?,
                Some(_) => return Err(self.error("unexpected character")),
                None => return Err(self.error("unexpected end of input")),
            }
            // After a complete value: a separator or closing brackets.
            loop {
                let Some(&close) = open.last() else {
                    return Ok(());
                };
                self.ws();
                match self.peek() {
                    Some(b',') => {
                        self.pos += 1;
                        self.ws();
                        if close == b'}' {
                            self.skip_key()?;
                        }
                        break;
                    }
                    Some(c) if c == close => {
                        self.pos += 1;
                        open.pop();
                    }
                    _ => return Err(self.error("expected ',' or a closing bracket")),
                }
            }
        }
    }

    /// An object key and its `:`, then whitespace.
    fn skip_key(&mut self) -> Result<(), String> {
        if self.peek() != Some(b'"') {
            return Err(self.error("expected a string key"));
        }
        self.string(None)?;
        self.ws();
        if self.peek() != Some(b':') {
            return Err(self.error("expected ':'"));
        }
        self.pos += 1;
        self.ws();
        Ok(())
    }

    fn digits(&mut self) -> usize {
        let start = self.pos;
        while let Some(b'0'..=b'9') = self.peek() {
            self.pos += 1;
        }
        self.pos - start
    }

    fn number(&mut self) -> Result<(), String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if let Some(b'0'..=b'9') = self.peek() {
                    return Err(self.error("leading zero in a number"));
                }
            }
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(self.error("invalid number")),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if self.digits() == 0 {
                return Err(self.error("invalid number"));
            }
        }
        if let Some(b'e' | b'E') = self.peek() {
            self.pos += 1;
            if let Some(b'+' | b'-') = self.peek() {
                self.pos += 1;
            }
            if self.digits() == 0 {
                return Err(self.error("invalid number"));
            }
        }
        if self.strict && self.pos - start > 64 {
            return Err(self.error("number is too long"));
        }
        Ok(())
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let mut v = 0u32;
        for _ in 0..4 {
            let d = self
                .peek()
                .and_then(|c| (c as char).to_digit(16))
                .ok_or_else(|| self.error("invalid \\u escape"))?;
            v = v * 16 + d;
            self.pos += 1;
        }
        Ok(v)
    }

    /// A string at `"`; appends its value to `out` when given.
    fn string(&mut self, mut out: Option<&mut String>) -> Result<(), String> {
        self.pos += 1;
        let mut len = 0usize;
        loop {
            let start = self.pos;
            // Copy a run of plain characters at once.
            while let Some(c) = self.peek() {
                if c == b'"' || c == b'\\' || c < 0x20 {
                    break;
                }
                self.pos += 1;
            }
            len += self.pos - start;
            if let Some(o) = out.as_deref_mut() {
                o.push_str(&self.text[start..self.pos]);
            }
            if self.strict && len > MAX_STRING {
                return Err(self.error("string is too long"));
            }
            match self.peek() {
                None => return Err(self.error("unterminated string")),
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(());
                }
                Some(b'\\') => {
                    self.pos += 1;
                    let c = match self.peek() {
                        Some(b'"') => '"',
                        Some(b'\\') => '\\',
                        Some(b'/') => '/',
                        Some(b'b') => '\u{8}',
                        Some(b'f') => '\u{c}',
                        Some(b'n') => '\n',
                        Some(b'r') => '\r',
                        Some(b't') => '\t',
                        Some(b'u') => {
                            self.pos += 1;
                            let hi = self.hex4()?;
                            if !self.strict {
                                // Only finding the end: any four hex digits.
                                continue;
                            }
                            let code = if (0xD800..0xDC00).contains(&hi) {
                                if !self.b[self.pos..].starts_with(b"\\u") {
                                    return Err(self.error("lone surrogate in a \\u escape"));
                                }
                                self.pos += 2;
                                let lo = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&lo) {
                                    return Err(self.error("lone surrogate in a \\u escape"));
                                }
                                0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
                            } else if (0xDC00..0xE000).contains(&hi) {
                                return Err(self.error("lone surrogate in a \\u escape"));
                            } else {
                                hi
                            };
                            let ch = char::from_u32(code)
                                .ok_or_else(|| self.error("invalid \\u escape"))?;
                            len += ch.len_utf8();
                            if let Some(o) = out.as_deref_mut() {
                                o.push(ch);
                            }
                            continue;
                        }
                        _ => return Err(self.error("invalid escape")),
                    };
                    self.pos += 1;
                    len += 1;
                    if let Some(o) = out.as_deref_mut() {
                        o.push(c);
                    }
                }
                Some(_) => return Err(self.error("control character in a string")),
            }
        }
    }
}

fn short(s: &str) -> String {
    let t: String = s
        .chars()
        .take(60)
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    if t.len() < s.len() {
        format!("{t}...")
    } else {
        t
    }
}

/// Walks a top-level JSON array, returning each element's source text.
///
/// Each element's structure is checked (brackets, separators, strings and
/// escapes, number and literal shapes) but nothing is built; such a syntax
/// error ends the walk with an error, because element boundaries are then
/// unknown. The value limits (depth, string and number length, lone
/// surrogates) and duplicate keys are left to [`parse`] of the elements the
/// caller keeps, so they reject one element, never the whole array.
pub struct ArrayStream<'a> {
    p: Parser<'a>,
    state: StreamState,
}

#[derive(PartialEq)]
enum StreamState {
    Start,
    First,
    Next,
    Done,
}

impl<'a> ArrayStream<'a> {
    /// A stream over `text`, which must be one JSON array.
    pub fn new(text: &'a str) -> Self {
        let mut p = Parser::new(text);
        p.strict = false;
        ArrayStream {
            p,
            state: StreamState::Start,
        }
    }

    fn step(&mut self) -> Result<Option<&'a str>, String> {
        let p = &mut self.p;
        if self.state == StreamState::Start {
            p.ws();
            if p.peek() != Some(b'[') {
                return Err(p.error("expected a JSON array"));
            }
            p.pos += 1;
            self.state = StreamState::First;
        }
        p.ws();
        let end = match (&self.state, p.peek()) {
            (_, Some(b']')) => true,
            (StreamState::Next, Some(b',')) => {
                p.pos += 1;
                p.ws();
                false
            }
            (StreamState::Next, _) => return Err(p.error("expected ',' or ']'")),
            _ => false,
        };
        if end {
            p.pos += 1;
            p.ws();
            if p.pos != p.b.len() {
                return Err(p.error("unexpected text after the JSON array"));
            }
            self.state = StreamState::Done;
            return Ok(None);
        }
        let start = p.pos;
        p.skip()?;
        self.state = StreamState::Next;
        Ok(Some(&p.text[start..p.pos]))
    }
}

impl<'a> Iterator for ArrayStream<'a> {
    type Item = Result<&'a str, String>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.state == StreamState::Done {
            return None;
        }
        match self.step() {
            Ok(Some(s)) => Some(Ok(s)),
            Ok(None) => None,
            Err(e) => {
                self.state = StreamState::Done;
                Some(Err(e))
            }
        }
    }
}

fn write_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_value(out: &mut String, v: &Value, indent: Option<usize>) {
    let nl = |out: &mut String, level: usize| {
        if indent.is_some() {
            out.push('\n');
            for _ in 0..level {
                out.push_str("  ");
            }
        }
    };
    let level = indent.unwrap_or(0);
    let inner = indent.map(|l| l + 1);
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(n),
        Value::String(s) => write_string(out, s),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                nl(out, level + 1);
                write_value(out, item, inner);
            }
            nl(out, level);
            out.push(']');
        }
        Value::Object(members) => {
            if members.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, (k, item)) in members.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                nl(out, level + 1);
                write_string(out, k);
                out.push(':');
                if indent.is_some() {
                    out.push(' ');
                }
                write_value(out, item, inner);
            }
            nl(out, level);
            out.push('}');
        }
    }
}

/// Two-space indented JSON with a final newline (how `pkg` writes
/// META6.json).
pub fn to_pretty(v: &Value) -> String {
    let mut s = String::new();
    write_value(&mut s, v, Some(0));
    s.push('\n');
    s
}

/// JSON on one line, without spaces.
pub fn to_compact(v: &Value) -> String {
    let mut s = String::new();
    write_value(&mut s, v, None);
    s
}

/// A JSON string value.
pub fn string(s: &str) -> Value {
    Value::String(s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc8259_values() {
        let v = parse(
            r#" {"a": [1, -0.5e+3, true, false, null], "b": "x\u00e9\ud83d\ude00\n\/", "c": {}} "#,
        )
        .unwrap();
        assert_eq!(
            v.get("a").unwrap().as_array().unwrap()[1],
            Value::Number("-0.5e+3".into())
        );
        assert_eq!(v.get("b").unwrap().as_str(), Some("xé😀\n/"));
        assert_eq!(v.get("c"), Some(&Value::Object(vec![])));
        assert_eq!(parse("\"raw ü\"").unwrap(), string("raw ü"));
    }

    #[test]
    fn rejects_what_rfc8259_rejects() {
        for bad in [
            "",
            "[1,]",
            "{\"a\":1,}",
            "[01]",
            "[1.]",
            "[.5]",
            "[1e]",
            "[+1]",
            "NaN",
            "[Infinity]",
            "'a'",
            "[\"a\" \"b\"]",
            "{\"a\" 1}",
            "{a:1}",
            "// c\n1",
            "[1] x",
            "\"\t\"",
            "\"\\x\"",
            "\"\\ud800\"",
            "\"\\udc00\"",
            "\"\\ud800\\u0041\"",
            "\"abc",
            "tru",
            "[1 2]",
            "{\"a\":}",
        ] {
            assert!(parse(bad).is_err(), "{bad:?} should be rejected");
        }
        assert!(parse_bytes(b"\xEF\xBB\xBF{}").is_err());
        assert!(parse_bytes(b"\"\xff\"").is_err());
    }

    #[test]
    fn duplicate_keys_and_limits() {
        let e = parse(r#"{"a":1,"b":2,"a":3}"#).unwrap_err();
        assert!(e.contains("duplicate key \"a\""), "{e}");
        let deep = "[".repeat(MAX_DEPTH + 1) + &"]".repeat(MAX_DEPTH + 1);
        assert!(parse(&deep).unwrap_err().contains("too deep"));
        let ok = "[".repeat(MAX_DEPTH) + &"]".repeat(MAX_DEPTH);
        assert!(parse(&ok).is_ok());
        let huge = format!("\"{}\"", "a".repeat(MAX_STRING + 1));
        assert!(parse(&huge).unwrap_err().contains("too long"));
        let e = parse("{\n  \"a\": x\n}").unwrap_err();
        assert!(e.contains("line 2, column 8"), "{e}");
    }

    #[test]
    fn numbers_keep_their_text_and_writers_round_trip() {
        let src = "{\n  \"version\": \"1.0\",\n  \"api\": 1.0,\n  \"n\": -12e3,\n  \"l\": [],\n  \"o\": {},\n  \"d\": [\n    \"a\\\"b\\u0001\"\n  ]\n}\n";
        let v = parse(src).unwrap();
        assert_eq!(to_pretty(&v), src);
        assert_eq!(
            to_compact(&v),
            r#"{"version":"1.0","api":1.0,"n":-12e3,"l":[],"o":{},"d":["a\"b\u0001"]}"#
        );
        assert_eq!(parse(&to_compact(&v)).unwrap(), v);
    }

    #[test]
    fn set_keeps_order() {
        let mut v = parse(r#"{"a":1,"b":2}"#).unwrap();
        v.set("a", string("x"));
        v.set("c", Value::Null);
        assert_eq!(to_compact(&v), r#"{"a":"x","b":2,"c":null}"#);
    }

    #[test]
    fn array_stream_spans() {
        let items: Vec<&str> = ArrayStream::new(" [ {\"a\":[1,{\"b\":\"]\"}]} , 2,\"x\" ] ")
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(items, ["{\"a\":[1,{\"b\":\"]\"}]}", "2", "\"x\""]);
        assert_eq!(ArrayStream::new("[]").count(), 0);
        for bad in ["{}", "[1,]", "[1 2]", "[1] 2", "[\"\\q\"]", "[", "[1,"] {
            assert!(ArrayStream::new(bad).any(|r| r.is_err()), "{bad}");
        }
        // Duplicate keys pass the stream and fail the element parse.
        let span = ArrayStream::new(r#"[{"a":1,"a":2}]"#)
            .next()
            .unwrap()
            .unwrap();
        assert!(parse(span).is_err());
    }
}
