//! A small TOML subset, enough for `budgets.toml` and `roast.lock`.
//!
//! Supported: `[table]` and `[dotted.table]` headers, `key = value` with bare
//! or quoted keys, integers (with `_` separators, optional sign), floats,
//! booleans, basic `"strings"` (with `\" \\ \n \t` escapes) and literal
//! `'strings'`, and `#` comments. Arrays, inline tables and multi-line
//! strings are rejected with an error.

use std::fmt;

/// A scalar TOML value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// An integer.
    Int(i64),
    /// A float.
    Float(f64),
    /// A boolean.
    Bool(bool),
    /// A string.
    Str(String),
}

impl Value {
    /// The value as a number, if it is one.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(i) => Some(*i as f64),
            Value::Float(f) => Some(*f),
            _ => None,
        }
    }

    /// The value as a string, if it is one.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
}

/// One `key = value` entry.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// The table the entry is in (`""` for the root table).
    pub table: String,
    /// The key.
    pub key: String,
    /// The value.
    pub value: Value,
}

/// A parsed document: entries in file order, plus every table header seen.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Doc {
    /// Entries in file order.
    pub entries: Vec<Entry>,
    /// Table names in file order (including empty tables).
    pub tables: Vec<String>,
}

/// A parse error with its 1-based line number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    /// 1-based line number.
    pub line: usize,
    /// What went wrong.
    pub message: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl Doc {
    /// Looks up `table.key` (`key` alone for the root table).
    pub fn get(&self, table: &str, key: &str) -> Option<&Value> {
        self.entries
            .iter()
            .find(|e| e.table == table && e.key == key)
            .map(|e| &e.value)
    }

    /// Entries of one table, in file order.
    pub fn table<'a>(&'a self, table: &'a str) -> impl Iterator<Item = &'a Entry> + 'a {
        self.entries.iter().filter(move |e| e.table == table)
    }
}

/// Parses a document.
pub fn parse(text: &str) -> Result<Doc, Error> {
    let mut doc = Doc::default();
    let mut table = String::new();
    for (i, raw) in text.lines().enumerate() {
        let err = |message: &str| Error {
            line: i + 1,
            message: message.to_string(),
        };
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            if rest.starts_with('[') {
                return Err(err("arrays of tables are not supported"));
            }
            let close = rest
                .find(']')
                .ok_or_else(|| err("unterminated table header"))?;
            let after = rest[close + 1..].trim();
            if !after.is_empty() && !after.starts_with('#') {
                return Err(err("unexpected text after table header"));
            }
            let name = rest[..close].trim();
            if name.is_empty() || !name.split('.').all(is_bare_key) {
                return Err(err("invalid table name"));
            }
            table = name.to_string();
            if doc.tables.contains(&table) {
                return Err(err("duplicate table"));
            }
            doc.tables.push(table.clone());
            continue;
        }
        let (key, rest) = parse_key(line).ok_or_else(|| err("expected `key = value`"))?;
        let rest = rest
            .trim_start()
            .strip_prefix('=')
            .ok_or_else(|| err("expected `=` after key"))?;
        let (value, rest) = parse_value(rest.trim_start()).map_err(|m| err(&m))?;
        let rest = rest.trim();
        if !rest.is_empty() && !rest.starts_with('#') {
            return Err(err("unexpected text after value"));
        }
        if doc.get(&table, &key).is_some() {
            return Err(err("duplicate key"));
        }
        doc.entries.push(Entry {
            table: table.clone(),
            key,
            value,
        });
    }
    Ok(doc)
}

fn is_bare_key(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn parse_key(line: &str) -> Option<(String, &str)> {
    if let Some(rest) = line.strip_prefix('"') {
        let (s, rest) = parse_basic_string(rest).ok()?;
        return Some((s, rest));
    }
    let end = line
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .unwrap_or(line.len());
    (end > 0).then(|| (line[..end].to_string(), &line[end..]))
}

fn parse_value(s: &str) -> Result<(Value, &str), String> {
    if let Some(rest) = s.strip_prefix("\"\"\"") {
        let _ = rest;
        return Err("multi-line strings are not supported".into());
    }
    if let Some(rest) = s.strip_prefix('"') {
        let (v, rest) = parse_basic_string(rest)?;
        return Ok((Value::Str(v), rest));
    }
    if let Some(rest) = s.strip_prefix('\'') {
        let end = rest.find('\'').ok_or("unterminated string")?;
        return Ok((Value::Str(rest[..end].to_string()), &rest[end + 1..]));
    }
    if s.starts_with('[') || s.starts_with('{') {
        return Err("arrays and inline tables are not supported".into());
    }
    let end = s
        .find(|c: char| c.is_whitespace() || c == '#')
        .unwrap_or(s.len());
    let token = &s[..end];
    let rest = &s[end..];
    match token {
        "true" => return Ok((Value::Bool(true), rest)),
        "false" => return Ok((Value::Bool(false), rest)),
        "" => return Err("missing value".into()),
        _ => {}
    }
    let clean: String = token.chars().filter(|&c| c != '_').collect();
    if let Ok(i) = clean.parse::<i64>() {
        return Ok((Value::Int(i), rest));
    }
    if clean.contains(['.', 'e', 'E']) {
        if let Ok(f) = clean.parse::<f64>() {
            return Ok((Value::Float(f), rest));
        }
    }
    Err(format!("invalid value `{token}`"))
}

/// Parses the rest of a basic string after the opening quote.
fn parse_basic_string(s: &str) -> Result<(String, &str), String> {
    let mut out = String::new();
    let mut chars = s.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Ok((out, &s[i + 1..])),
            '\\' => match chars.next().map(|(_, c)| c) {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                _ => return Err("unsupported escape in string".into()),
            },
            c => out.push(c),
        }
    }
    Err("unterminated string".into())
}

/// Formats a value as TOML.
pub fn format_value(v: &Value) -> String {
    match v {
        Value::Int(i) => i.to_string(),
        Value::Float(f) => {
            let s = f.to_string();
            if s.contains(['.', 'e', 'E', 'i', 'N']) {
                s
            } else {
                format!("{s}.0")
            }
        }
        Value::Bool(b) => b.to_string(),
        Value::Str(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
    }
}

/// Sets `table.key` to `value` in `text`, keeping formatting and comments.
///
/// An existing key is updated in place (its trailing comment is kept); a
/// missing key is appended at the end of its table; a missing table is
/// appended at the end of the document.
pub fn set_value(text: &str, table: &str, key: &str, value: &Value) -> String {
    let lines: Vec<&str> = text.lines().collect();
    // Index after the table's last entry (or its header); the root table
    // starts at the top of the file.
    let mut table_end: Option<usize> = table.is_empty().then_some(0);
    let mut in_table = table.is_empty();
    for (i, raw) in lines.iter().enumerate() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix('[') {
            if let Some(close) = rest.find(']') {
                in_table = rest[..close].trim() == table;
                if in_table {
                    table_end = Some(i + 1);
                }
                continue;
            }
        }
        if !in_table || line.is_empty() || line.starts_with('#') {
            continue;
        }
        table_end = Some(i + 1);
        if let Some((k, rest)) = parse_key(line) {
            if k == key {
                let indent = &raw[..raw.len() - raw.trim_start().len()];
                let after_eq = rest
                    .trim_start()
                    .strip_prefix('=')
                    .unwrap_or("")
                    .trim_start();
                let comment = match parse_value(after_eq) {
                    Ok((_, tail)) => tail.to_string(),
                    Err(_) => String::new(),
                };
                let mut out: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
                out[i] = format!(
                    "{indent}{key} = {}{}",
                    format_value(value),
                    comment.trim_end()
                );
                return join_lines(&out, text);
            }
        }
    }
    let mut out: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
    let new_line = format!("{key} = {}", format_value(value));
    match table_end {
        Some(at) => out.insert(at, new_line),
        None => {
            if !out.last().is_none_or(|l| l.trim().is_empty()) {
                out.push(String::new());
            }
            out.push(format!("[{table}]"));
            out.push(new_line);
        }
    }
    join_lines(&out, text)
}

fn join_lines(lines: &[String], original: &str) -> String {
    let mut s = lines.join("\n");
    if original.ends_with('\n') || original.is_empty() {
        s.push('\n');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUDGETS: &str = r#"# Ratchets
[roast]
passing_min = 0            # never decreases

[flash]
vm_bytes_max = 102_400      # provisional
ratio = 1.5
name = "vm \"core\""
lit = 'raw\path'
on = true

[qemu]
# per benchmark

[cycle]
"quoted key" = -10
"#;

    #[test]
    fn parses_budgets() {
        let d = parse(BUDGETS).unwrap();
        assert_eq!(d.get("roast", "passing_min"), Some(&Value::Int(0)));
        assert_eq!(d.get("flash", "vm_bytes_max"), Some(&Value::Int(102_400)));
        assert_eq!(d.get("flash", "ratio"), Some(&Value::Float(1.5)));
        assert_eq!(
            d.get("flash", "name"),
            Some(&Value::Str("vm \"core\"".into()))
        );
        assert_eq!(d.get("flash", "lit"), Some(&Value::Str("raw\\path".into())));
        assert_eq!(d.get("flash", "on"), Some(&Value::Bool(true)));
        assert_eq!(d.get("cycle", "quoted key"), Some(&Value::Int(-10)));
        assert_eq!(d.tables, ["roast", "flash", "qemu", "cycle"]);
        assert_eq!(d.table("qemu").count(), 0);
        assert_eq!(d.get("qemu", "x"), None);
    }

    #[test]
    fn root_table_keys() {
        let d = parse("url = \"https://x\"\ncommit = \"abc\" # pinned\n").unwrap();
        assert_eq!(d.get("", "commit").and_then(Value::as_str), Some("abc"));
    }

    #[test]
    fn errors_have_line_numbers() {
        let e = parse("[a]\nx = [1, 2]\n").unwrap_err();
        assert_eq!(e.line, 2);
        assert!(parse("x = 1\nx = 2\n").is_err());
        assert!(parse("[a\n").is_err());
        assert!(parse("x = \"open\n").is_err());
        assert!(parse("x = 1 2\n").is_err());
        assert!(parse("x = nope\n").is_err());
        assert!(parse("[a]\n[a]\n").is_err());
        assert!(parse("[[a]]\n").is_err());
        assert_eq!(
            e.to_string(),
            "line 2: arrays and inline tables are not supported"
        );
    }

    #[test]
    fn set_existing_keeps_comment() {
        let out = set_value(BUDGETS, "roast", "passing_min", &Value::Int(42));
        assert!(out.contains("passing_min = 42            # never decreases\n"));
        assert_eq!(
            parse(&out).unwrap().get("roast", "passing_min"),
            Some(&Value::Int(42))
        );
    }

    #[test]
    fn set_appends_to_table_and_creates_tables() {
        let out = set_value(BUDGETS, "qemu", "fib", &Value::Int(1234));
        let d = parse(&out).unwrap();
        assert_eq!(d.get("qemu", "fib"), Some(&Value::Int(1234)));
        assert!(
            out.contains("[qemu]\n# per benchmark\nfib = 1234\n")
                || out.contains("[qemu]\nfib = 1234\n")
        );
        let out = set_value(&out, "gc", "max_pause_us", &Value::Int(5));
        assert!(out.ends_with("[gc]\nmax_pause_us = 5\n"));
        assert_eq!(
            parse(&out).unwrap().get("gc", "max_pause_us"),
            Some(&Value::Int(5))
        );
        assert_eq!(
            set_value("", "", "commit", &Value::Str("abc".into())),
            "commit = \"abc\"\n"
        );
        assert_eq!(
            set_value("# c\n[a]\nx = 1\n", "", "k", &Value::Int(1)),
            "k = 1\n# c\n[a]\nx = 1\n"
        );
        assert_eq!(
            set_value("a = 1\n[t]\n", "", "b", &Value::Int(2)),
            "a = 1\nb = 2\n[t]\n"
        );
    }

    #[test]
    fn format_values() {
        assert_eq!(format_value(&Value::Float(2.0)), "2.0");
        assert_eq!(format_value(&Value::Str("a\"b".into())), "\"a\\\"b\"");
    }
}
