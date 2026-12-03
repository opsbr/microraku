//! Event scripts: deterministic external stimuli at virtual times.
//!
//! One stimulus per line; `#` starts a comment (outside quotes):
//!
//! ```text
//! # time            action
//! at 500ms          pin 15 falling        # always one edge (falling)
//! at 1.2s           uart0 rx 'a'          # one UartRx event per byte
//! after 10ms        uart 0 rx "hi\n" 0x00 # strings and byte values concatenate
//! at 2s             pin 15 high           # level; an edge only if it changes
//! at 2.5s           console "say 42\n"    # REPL / console input
//! at 3s             mmio 0x4000_0000 = 7  # set a simulated register
//! at 0s             map 0x4000_0008 ro = 5 # map a register (ro, rw or wo)
//! at 3s             custom 1 42           # port-defined event, payload 42
//! ```
//!
//! * `at T` is absolute virtual time; `after T` is relative to the previous
//!   line's time (0 for the first line).
//! * Times are a decimal number with unit `us`, `ms` or `s` (`1.5ms`,
//!   `0.25s`); they must be whole microseconds.
//! * Numbers are decimal or `0x` hex; `_` separators are allowed.
//! * Strings use `'...'` or `"..."` with escapes `\n \r \t \0 \\ \' \" \xHH`.
//! * Lines need not be in time order; entries are stably sorted by time, so
//!   entries at equal times keep their file order.
//!
//! Pin actions: `rising` / `falling` always produce exactly one edge (the pin
//! is first moved to the opposite level silently if needed); `high` / `low`
//! set a level and produce an edge only on a change.

use std::fmt;
use std::path::Path;

use hal::{PinId, UartId};

/// One external stimulus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Exactly one edge on an input pin (`rising` = `true`).
    PinEdge {
        /// The pin.
        pin: PinId,
        /// `true` for a rising edge, `false` for falling.
        rising: bool,
    },
    /// Drive an input pin to a level; an edge only if the level changes.
    PinLevel {
        /// The pin.
        pin: PinId,
        /// The new level.
        high: bool,
    },
    /// Bytes arriving on a UART.
    UartRx {
        /// The UART.
        uart: UartId,
        /// The received bytes, in order.
        bytes: Vec<u8>,
    },
    /// Bytes arriving on the console (REPL input). Queues a `ConsoleRx` event
    /// only while the console is listened to.
    ConsoleInput(Vec<u8>),
    /// Hardware changes a simulated register (defines it read-write if it is
    /// not mapped yet).
    MmioSet {
        /// Register address (4-byte aligned).
        addr: u32,
        /// New value.
        value: u32,
    },
    /// Maps a simulated register with access rights and a value (`map
    /// ADDR ro|rw|wo [= VALUE]`), replacing any previous definition: lets a
    /// script give a program registers to reach through `repr('MMIO')`.
    MmioMap {
        /// Register address (4-byte aligned).
        addr: u32,
        /// What the program may do with it.
        access: crate::Access,
        /// Initial value (0 when omitted).
        value: u32,
    },
    /// A port-defined event: `SourceId::custom(index)`, `EventKind::Custom(data)`.
    Custom {
        /// Custom source index.
        index: u16,
        /// Payload.
        data: u16,
    },
}

/// A scheduled [`Action`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptEntry {
    /// Virtual time in microseconds.
    pub at_us: u64,
    /// What happens.
    pub action: Action,
    /// 1-based source line, or 0 for entries built in code.
    pub line: usize,
}

/// A parse or validation error, with its 1-based line (0 = not line-specific).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptError {
    /// 1-based line number, 0 when not tied to a line.
    pub line: usize,
    /// What is wrong.
    pub message: String,
}

impl ScriptError {
    pub(crate) fn new(line: usize, message: impl Into<String>) -> Self {
        ScriptError {
            line,
            message: message.into(),
        }
    }
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 {
            write!(f, "event script: {}", self.message)
        } else {
            write!(f, "event script line {}: {}", self.line, self.message)
        }
    }
}

impl std::error::Error for ScriptError {}

/// A parsed event script: entries sorted by time (stable).
///
/// ```
/// use hal_fake::{Action, Script};
/// let s = Script::parse("at 1.5s pin 15 falling\nafter 250ms uart0 rx 'a'").unwrap();
/// assert_eq!(s.entries()[0].at_us, 1_500_000);
/// assert_eq!(s.entries()[1].at_us, 1_750_000);
/// assert_eq!(s.entries()[1].action, Action::UartRx { uart: 0, bytes: b"a".to_vec() });
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Script {
    entries: Vec<ScriptEntry>,
}

impl Script {
    /// An empty script.
    pub fn new() -> Self {
        Script::default()
    }

    /// Parses the text format described in the [module docs](self).
    pub fn parse(src: &str) -> Result<Script, ScriptError> {
        let mut entries = Vec::new();
        let mut prev_us = 0u64;
        for (i, raw) in src.lines().enumerate() {
            let line = i + 1;
            let toks = tokenize(raw).map_err(|m| ScriptError::new(line, m))?;
            if toks.is_empty() {
                continue;
            }
            let (at_us, action) =
                parse_line(&toks, prev_us).map_err(|m| ScriptError::new(line, m))?;
            prev_us = at_us;
            entries.push(ScriptEntry {
                at_us,
                action,
                line,
            });
        }
        entries.sort_by_key(|e| e.at_us);
        Ok(Script { entries })
    }

    /// Reads and parses a script file.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Script, ScriptError> {
        let path = path.as_ref();
        let src = std::fs::read_to_string(path)
            .map_err(|e| ScriptError::new(0, format!("cannot read {}: {e}", path.display())))?;
        Script::parse(&src)
    }

    /// Adds an entry (keeps the time order; after existing entries at the same time).
    pub fn push(&mut self, at_us: u64, action: Action) {
        let pos = self.entries.partition_point(|e| e.at_us <= at_us);
        self.entries.insert(
            pos,
            ScriptEntry {
                at_us,
                action,
                line: 0,
            },
        );
    }

    /// The entries, sorted by time.
    pub fn entries(&self) -> &[ScriptEntry] {
        &self.entries
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` if there are no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Time of the last entry (0 for an empty script).
    pub fn end_us(&self) -> u64 {
        self.entries.last().map_or(0, |e| e.at_us)
    }

    pub(crate) fn into_entries(self) -> Vec<ScriptEntry> {
        self.entries
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    Word(String),
    Str(Vec<u8>),
}

fn tokenize(line: &str) -> Result<Vec<Tok>, String> {
    let mut toks = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '#' {
            break;
        } else if c == '\'' || c == '"' {
            chars.next();
            toks.push(Tok::Str(lex_string(&mut chars, c)?));
        } else {
            let mut w = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() || matches!(c, '#' | '\'' | '"') {
                    break;
                }
                w.push(c);
                chars.next();
            }
            toks.push(Tok::Word(w));
        }
    }
    Ok(toks)
}

/// Lexes the body of a string literal whose opening `quote` was consumed.
fn lex_string(chars: &mut impl Iterator<Item = char>, quote: char) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut utf8 = [0u8; 4];
    loop {
        let c = chars
            .next()
            .ok_or_else(|| format!("unterminated string (missing {quote})"))?;
        if c == quote {
            return Ok(bytes);
        }
        if c != '\\' {
            bytes.extend_from_slice(c.encode_utf8(&mut utf8).as_bytes());
            continue;
        }
        let esc = chars.next().ok_or("unterminated escape")?;
        let b = match esc {
            'n' => b'\n',
            'r' => b'\r',
            't' => b'\t',
            '0' => 0,
            '\\' => b'\\',
            '\'' => b'\'',
            '"' => b'"',
            'x' => {
                let hex: String = [chars.next(), chars.next()].into_iter().flatten().collect();
                u8::from_str_radix(&hex, 16)
                    .ok()
                    .filter(|_| hex.len() == 2)
                    .ok_or_else(|| format!("bad escape \\x{hex} (need two hex digits)"))?
            }
            other => return Err(format!("unknown escape \\{other}")),
        };
        bytes.push(b);
    }
}

fn word(tok: Option<&Tok>, what: &str) -> Result<String, String> {
    match tok {
        Some(Tok::Word(w)) => Ok(w.to_ascii_lowercase()),
        Some(Tok::Str(_)) => Err(format!("expected {what}, found a string")),
        None => Err(format!("expected {what}")),
    }
}

/// Parses `at T action` / `after T action`.
fn parse_line(toks: &[Tok], prev_us: u64) -> Result<(u64, Action), String> {
    let at_us = match word(toks.first(), "`at` or `after`")?.as_str() {
        "at" => parse_duration(&word(toks.get(1), "a time")?)?,
        "after" => prev_us
            .checked_add(parse_duration(&word(toks.get(1), "a time")?)?)
            .ok_or("time overflows")?,
        other => return Err(format!("expected `at` or `after`, found `{other}`")),
    };
    let action = parse_action(&toks[2..])?;
    Ok((at_us, action))
}

fn parse_action(toks: &[Tok]) -> Result<Action, String> {
    let head = word(
        toks.first(),
        "an action (pin, uartN, console, mmio, map, custom)",
    )?;
    let (action, used) = match head.as_str() {
        "pin" => {
            let pin = parse_u16(&word(toks.get(1), "a pin number")?)?;
            let action = match word(toks.get(2), "rising, falling, high or low")?.as_str() {
                "rising" => Action::PinEdge { pin, rising: true },
                "falling" => Action::PinEdge { pin, rising: false },
                "high" => Action::PinLevel { pin, high: true },
                "low" => Action::PinLevel { pin, high: false },
                other => {
                    return Err(format!(
                        "expected rising, falling, high or low, found `{other}`"
                    ))
                }
            };
            (action, 3)
        }
        "console" => (Action::ConsoleInput(parse_bytes(&toks[1..])?), toks.len()),
        "mmio" => {
            let addr = parse_u32(&word(toks.get(1), "a register address")?)?;
            if !addr.is_multiple_of(4) {
                return Err(format!("mmio address {addr:#x} is not 4-byte aligned"));
            }
            let mut i = 2;
            if matches!(toks.get(2), Some(Tok::Word(w)) if w == "=") {
                i = 3;
            }
            let value = parse_u32(&word(toks.get(i), "a register value")?)?;
            (Action::MmioSet { addr, value }, i + 1)
        }
        "map" => {
            let addr = parse_u32(&word(toks.get(1), "a register address")?)?;
            if !addr.is_multiple_of(4) {
                return Err(format!("map address {addr:#x} is not 4-byte aligned"));
            }
            let access = match word(toks.get(2), "ro, rw or wo")?.as_str() {
                "ro" => crate::Access::ReadOnly,
                "rw" => crate::Access::ReadWrite,
                "wo" => crate::Access::WriteOnly,
                other => return Err(format!("expected ro, rw or wo, found `{other}`")),
            };
            let mut i = 3;
            let mut value = 0;
            if matches!(toks.get(3), Some(Tok::Word(w)) if w == "=") {
                value = parse_u32(&word(toks.get(4), "a register value")?)?;
                i = 5;
            }
            (
                Action::MmioMap {
                    addr,
                    access,
                    value,
                },
                i,
            )
        }
        "custom" => {
            let index = parse_u16(&word(toks.get(1), "a custom source index")?)?;
            if index > hal::SourceId::MAX_INDEX {
                return Err(format!(
                    "custom index {index} exceeds {}",
                    hal::SourceId::MAX_INDEX
                ));
            }
            let data = parse_u16(&word(toks.get(2), "a payload")?)?;
            (Action::Custom { index, data }, 3)
        }
        uart if uart.starts_with("uart") => {
            let (uart, rest) = if uart == "uart" {
                (parse_u16(&word(toks.get(1), "a UART number")?)?, 2)
            } else {
                (parse_u16(&uart[4..])?, 1)
            };
            if word(toks.get(rest), "`rx`")? != "rx" {
                return Err("expected `rx` after the UART".into());
            }
            let bytes = parse_bytes(&toks[rest + 1..])?;
            (Action::UartRx { uart, bytes }, toks.len())
        }
        other => return Err(format!("unknown action `{other}`")),
    };
    if used < toks.len() {
        return Err("unexpected text after the action".into());
    }
    Ok(action)
}

/// One or more strings and byte values, concatenated.
fn parse_bytes(toks: &[Tok]) -> Result<Vec<u8>, String> {
    if toks.is_empty() {
        return Err("expected a string or byte values".into());
    }
    let mut out = Vec::new();
    for t in toks {
        match t {
            Tok::Str(s) => out.extend_from_slice(s),
            Tok::Word(w) => {
                let v = parse_u32(w)?;
                out.push(u8::try_from(v).map_err(|_| format!("byte value {w} out of range"))?);
            }
        }
    }
    Ok(out)
}

fn parse_u32(w: &str) -> Result<u32, String> {
    let clean: String = w.chars().filter(|&c| c != '_').collect();
    let parsed = match clean
        .strip_prefix("0x")
        .or_else(|| clean.strip_prefix("0X"))
    {
        Some(hex) => u32::from_str_radix(hex, 16),
        None => clean.parse(),
    };
    parsed.map_err(|_| format!("bad number `{w}`"))
}

fn parse_u16(w: &str) -> Result<u16, String> {
    u16::try_from(parse_u32(w)?).map_err(|_| format!("number `{w}` out of range"))
}

/// Parses `1.25ms`, `3s`, `250us` into whole microseconds.
pub(crate) fn parse_duration(w: &str) -> Result<u64, String> {
    let split = w
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '_'))
        .ok_or_else(|| format!("time `{w}` needs a unit (us, ms, s)"))?;
    let (num, unit) = w.split_at(split);
    let scale: u64 = match unit {
        "us" => 1,
        "ms" => 1_000,
        "s" => 1_000_000,
        _ => return Err(format!("unknown time unit `{unit}` (use us, ms, s)")),
    };
    let num: String = num.chars().filter(|&c| c != '_').collect();
    let (int, frac) = num.split_once('.').unwrap_or((&num, ""));
    if int.is_empty() && frac.is_empty() {
        return Err(format!("bad time `{w}`"));
    }
    let bad = || format!("bad time `{w}`");
    let int: u64 = if int.is_empty() {
        0
    } else {
        int.parse().map_err(|_| bad())?
    };
    let mut us = int.checked_mul(scale).ok_or_else(bad)?;
    if !frac.is_empty() {
        let digits = u32::try_from(frac.len()).map_err(|_| bad())?;
        let frac_v: u128 = frac.parse().map_err(|_| bad())?;
        let denom = 10u128.checked_pow(digits).ok_or_else(bad)?;
        let scaled = frac_v * u128::from(scale);
        if !scaled.is_multiple_of(denom) {
            return Err(format!("time `{w}` is finer than one microsecond"));
        }
        us = us
            .checked_add(u64::try_from(scaled / denom).map_err(|_| bad())?)
            .ok_or_else(bad)?;
    }
    Ok(us)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("0us"), Ok(0));
        assert_eq!(parse_duration("250us"), Ok(250));
        assert_eq!(parse_duration("500ms"), Ok(500_000));
        assert_eq!(parse_duration("1.2s"), Ok(1_200_000));
        assert_eq!(parse_duration("0.5ms"), Ok(500));
        assert_eq!(parse_duration(".25s"), Ok(250_000));
        assert_eq!(parse_duration("1_000ms"), Ok(1_000_000));
        assert_eq!(parse_duration("2.000001s"), Ok(2_000_001));
        assert!(parse_duration("0.0005ms").is_err());
        assert!(parse_duration("5").is_err());
        assert!(parse_duration("5min").is_err());
        assert!(parse_duration("ms").is_err());
        assert!(parse_duration("1.2.3s").is_err());
        assert!(parse_duration("99999999999999999999s").is_err());
    }

    #[test]
    fn full_example() {
        let src = r#"
            # comment line
            at 500ms pin 15 falling      # trailing comment
            at 1.2s uart0 rx 'a'
            after 10ms uart 1 rx "hi\n" 0x00 '#'
            at 2s pin 15 high
            at 2s pin 3 low
            at 2.5s console "say 42\n"
            at 3s mmio 0x4000_0000 = 7
            at 3s mmio 0x40000004 0xFF
            at 4s custom 1 42
            at 5s pin 2 rising
        "#;
        let s = Script::parse(src).unwrap();
        let got: Vec<(u64, Action)> = s
            .entries()
            .iter()
            .map(|e| (e.at_us, e.action.clone()))
            .collect();
        assert_eq!(
            got,
            vec![
                (
                    500_000,
                    Action::PinEdge {
                        pin: 15,
                        rising: false
                    }
                ),
                (
                    1_200_000,
                    Action::UartRx {
                        uart: 0,
                        bytes: b"a".to_vec()
                    }
                ),
                (
                    1_210_000,
                    Action::UartRx {
                        uart: 1,
                        bytes: b"hi\n\0#".to_vec()
                    }
                ),
                (
                    2_000_000,
                    Action::PinLevel {
                        pin: 15,
                        high: true
                    }
                ),
                (
                    2_000_000,
                    Action::PinLevel {
                        pin: 3,
                        high: false
                    }
                ),
                (2_500_000, Action::ConsoleInput(b"say 42\n".to_vec())),
                (
                    3_000_000,
                    Action::MmioSet {
                        addr: 0x4000_0000,
                        value: 7
                    }
                ),
                (
                    3_000_000,
                    Action::MmioSet {
                        addr: 0x4000_0004,
                        value: 0xFF
                    }
                ),
                (4_000_000, Action::Custom { index: 1, data: 42 }),
                (
                    5_000_000,
                    Action::PinEdge {
                        pin: 2,
                        rising: true
                    }
                ),
            ]
        );
        assert_eq!(s.entries()[0].line, 3);
        assert_eq!(s.end_us(), 5_000_000);
    }

    #[test]
    fn out_of_order_lines_are_sorted_stably() {
        let s = Script::parse("at 2s pin 1 high\nat 1s pin 2 high\nat 2s pin 3 high").unwrap();
        let pins: Vec<u64> = s.entries().iter().map(|e| e.at_us).collect();
        assert_eq!(pins, [1_000_000, 2_000_000, 2_000_000]);
        assert_eq!(
            s.entries()[1].action,
            Action::PinLevel { pin: 1, high: true }
        );
        assert_eq!(
            s.entries()[2].action,
            Action::PinLevel { pin: 3, high: true }
        );
    }

    #[test]
    fn after_is_relative_to_previous_line() {
        let s = Script::parse(
            "after 1s pin 1 high\nafter 1s pin 1 low\nat 10s pin 1 high\nafter 5ms pin 1 low",
        )
        .unwrap();
        let times: Vec<u64> = s.entries().iter().map(|e| e.at_us).collect();
        assert_eq!(times, [1_000_000, 2_000_000, 10_000_000, 10_005_000]);
    }

    #[test]
    fn string_escapes() {
        let s = Script::parse(r#"at 0s console "a\tb\r\n\\\"\x41\'é""#).unwrap();
        assert_eq!(
            s.entries()[0].action,
            Action::ConsoleInput("a\tb\r\n\\\"A'é".as_bytes().to_vec())
        );
        let s = Script::parse(r"at 0s console 'it''s' ").unwrap();
        assert_eq!(s.entries()[0].action, Action::ConsoleInput(b"its".to_vec()));
    }

    #[test]
    fn errors_carry_line_numbers() {
        let cases = [
            ("pin 1 high", "expected `at` or `after`"),
            ("at 1s", "expected an action"),
            ("at 1s pin x high", "bad number"),
            ("at 1s pin 1 sideways", "expected rising"),
            ("at 1s pin 1 high extra", "unexpected text"),
            ("at 1s uart0 tx 'a'", "expected `rx`"),
            ("at 1s uart0 rx", "expected a string"),
            ("at 1s uart0 rx 256", "out of range"),
            ("at 1s console 'abc", "unterminated string"),
            ("at 1s console '\\q'", "unknown escape"),
            ("at 1s console '\\x4'", "bad escape"),
            ("at 1s mmio 0x3 = 1", "not 4-byte aligned"),
            ("at 1s custom 5000 1", "exceeds"),
            ("at 1s teleport", "unknown action"),
            ("at 1 pin 1 high", "needs a unit"),
            ("at 1s pin 70000 high", "out of range"),
        ];
        for (line, want) in cases {
            let err = Script::parse(&format!("# header\n{line}")).unwrap_err();
            assert_eq!(err.line, 2, "{line}");
            assert!(
                err.message.contains(want),
                "{line}: {} lacks {want}",
                err.message
            );
            assert!(err.to_string().starts_with("event script line 2: "));
        }
    }

    #[test]
    fn push_keeps_order() {
        let mut s = Script::new();
        assert!(s.is_empty());
        s.push(20, Action::Custom { index: 0, data: 2 });
        s.push(10, Action::Custom { index: 0, data: 1 });
        s.push(20, Action::Custom { index: 0, data: 3 });
        let data: Vec<_> = s
            .entries()
            .iter()
            .map(|e| match e.action {
                Action::Custom { data, .. } => data,
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(data, [1, 2, 3]);
        assert_eq!(s.len(), 3);
    }

    #[test]
    fn from_file_reads_and_reports_missing_files() {
        let dir = std::env::temp_dir().join(format!("hal-fake-script-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("blink.events");
        std::fs::write(&path, "at 1s pin 15 falling\n").unwrap();
        assert_eq!(Script::from_file(&path).unwrap().len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
        let err = Script::from_file(&path).unwrap_err();
        assert_eq!(err.line, 0);
        assert!(err.to_string().starts_with("event script: cannot read"));
    }
}
