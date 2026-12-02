//! Minimal JSON support: a value type with a compact serializer, and a
//! lenient number-field extractor for reading `microraku --stats` output.
//! Hand-rolled to avoid a serde dependency.

use std::fmt::Write;

/// A JSON value.
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    /// `null`
    Null,
    /// `true` / `false`
    Bool(bool),
    /// An integer.
    Int(i64),
    /// A float (non-finite values serialise as `null`).
    Num(f64),
    /// A string.
    Str(String),
    /// An array.
    Arr(Vec<Json>),
    /// An object; keys keep insertion order.
    Obj(Vec<(String, Json)>),
}

impl Json {
    /// Builds an object from `(key, value)` pairs.
    pub fn obj<const N: usize>(pairs: [(&str, Json); N]) -> Json {
        Json::Obj(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    /// Builds a string value.
    pub fn str(s: impl Into<String>) -> Json {
        Json::Str(s.into())
    }

    /// Builds an array of strings.
    pub fn strs<S: AsRef<str>>(items: &[S]) -> Json {
        Json::Arr(items.iter().map(|s| Json::str(s.as_ref())).collect())
    }

    /// Serialises compactly.
    pub fn to_string_compact(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }

    fn write(&self, out: &mut String) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Json::Int(i) => {
                let _ = write!(out, "{i}");
            }
            Json::Num(n) if n.is_finite() => {
                let _ = write!(out, "{n}");
            }
            Json::Num(_) => out.push_str("null"),
            Json::Str(s) => write_str(out, s),
            Json::Arr(items) => {
                out.push('[');
                for (i, v) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    v.write(out);
                }
                out.push(']');
            }
            Json::Obj(pairs) => {
                out.push('{');
                for (i, (k, v)) in pairs.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_str(out, k);
                    out.push(':');
                    v.write(out);
                }
                out.push('}');
            }
        }
    }
}

fn write_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Finds `"key": <number>` anywhere in `text` and parses the number.
///
/// This is deliberately lenient (it does not validate the surrounding JSON)
/// so it works on a stats line mixed with other output.
pub fn number_field(text: &str, key: &str) -> Option<f64> {
    let needle = format!("\"{key}\"");
    let mut from = 0;
    while let Some(pos) = text[from..].find(&needle) {
        let after = text[from + pos + needle.len()..].trim_start();
        if let Some(v) = after.strip_prefix(':') {
            let v = v.trim_start();
            let end = v
                .find(|c: char| !(c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e' | 'E')))
                .unwrap_or(v.len());
            if let Ok(n) = v[..end].parse() {
                return Some(n);
            }
        }
        from += pos + needle.len();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialises() {
        let v = Json::obj([
            ("a", Json::Int(-3)),
            ("b", Json::str("q\"\\\n\u{1}é")),
            (
                "c",
                Json::Arr(vec![
                    Json::Null,
                    Json::Bool(true),
                    Json::Num(1.5),
                    Json::Num(f64::NAN),
                ]),
            ),
            ("d", Json::strs(&["x"])),
        ]);
        assert_eq!(
            v.to_string_compact(),
            r#"{"a":-3,"b":"q\"\\\n\u0001é","c":[null,true,1.5,null],"d":["x"]}"#
        );
    }

    #[test]
    fn number_field_extracts() {
        let s = r#"noise {"allocs": 12, "peak_bytes" : 4096, "x":1.5e3}"#;
        assert_eq!(number_field(s, "peak_bytes"), Some(4096.0));
        assert_eq!(number_field(s, "x"), Some(1500.0));
        assert_eq!(number_field(s, "missing"), None);
        assert_eq!(number_field(r#"{"k":"str","k":7}"#, "k"), Some(7.0));
    }
}
