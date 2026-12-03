//! The trace log: every HAL call and external stimulus, with virtual time.
//!
//! Rendered as plain text (`500000 pin.set pin=25 level=1`) or JSON lines
//! (`{"t_us":500000,"op":"pin.set","pin":25,"level":1}`).

use std::fmt::Write as _;

use hal::{
    Edges, Event, EventKind, PinId, PinMode, Pull, SourceId, SourceKind, TimerId, UartId, Wake,
};

/// One trace record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraceEntry {
    /// Virtual time of the record, in microseconds.
    pub t_us: u64,
    /// What happened.
    pub op: TraceOp,
}

/// What a [`TraceEntry`] records.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(missing_docs)] // Field names are self-explanatory.
pub enum TraceOp {
    PinConfigure {
        pin: PinId,
        mode: PinMode,
        pull: Pull,
    },
    PinListen {
        pin: PinId,
        edges: Edges,
    },
    /// `pin_pull`: an input's pull changed (its level follows; see
    /// [`PinInput`](TraceOp::PinInput)).
    PinPull {
        pin: PinId,
        pull: Pull,
    },
    /// The VM (or an SIO register write) drove an output pin.
    PinSet {
        pin: PinId,
        high: bool,
    },
    /// The outside world (the script) changed an input pin's level.
    PinInput {
        pin: PinId,
        high: bool,
    },
    TimerStart {
        id: TimerId,
        delay_us: u64,
        period_us: u64,
    },
    TimerCancel {
        id: TimerId,
        was_running: bool,
    },
    UartConfigure {
        uart: UartId,
        baud: u32,
    },
    UartListen {
        uart: UartId,
        enable: bool,
    },
    UartWrite {
        uart: UartId,
        bytes: Vec<u8>,
    },
    /// Bytes arrived on a UART (from the script).
    UartRx {
        uart: UartId,
        bytes: Vec<u8>,
    },
    MmioRead {
        addr: u32,
        value: u32,
    },
    MmioWrite {
        addr: u32,
        value: u32,
    },
    /// Hardware (the script) set a register.
    MmioSet {
        addr: u32,
        value: u32,
    },
    ConsoleWrite {
        bytes: Vec<u8>,
    },
    ConsoleInput {
        bytes: Vec<u8>,
    },
    ConsoleListen {
        enable: bool,
    },
    EventQueued {
        event: Event,
    },
    EventDropped {
        event: Event,
    },
    EventPolled {
        event: Event,
    },
    /// Reconfiguring `source` removed `count` stale queued events.
    EventsPurged {
        source: SourceId,
        count: usize,
    },
    /// `wait_for_event` returned.
    Wait {
        deadline_us: Option<u64>,
        wake: Wake,
    },
}

enum Val {
    Int(u64),
    Str(String),
    /// Raw data (UART, console): rendered exactly, never lossily.
    Bytes(Vec<u8>),
}

impl TraceOp {
    /// The operation name used in both renderings, e.g. `"pin.set"`.
    pub fn name(&self) -> &'static str {
        match self {
            TraceOp::PinConfigure { .. } => "pin.configure",
            TraceOp::PinListen { .. } => "pin.listen",
            TraceOp::PinPull { .. } => "pin.pull",
            TraceOp::PinSet { .. } => "pin.set",
            TraceOp::PinInput { .. } => "pin.input",
            TraceOp::TimerStart { .. } => "timer.start",
            TraceOp::TimerCancel { .. } => "timer.cancel",
            TraceOp::UartConfigure { .. } => "uart.configure",
            TraceOp::UartListen { .. } => "uart.listen",
            TraceOp::UartWrite { .. } => "uart.write",
            TraceOp::UartRx { .. } => "uart.rx",
            TraceOp::MmioRead { .. } => "mmio.read",
            TraceOp::MmioWrite { .. } => "mmio.write",
            TraceOp::MmioSet { .. } => "mmio.set",
            TraceOp::ConsoleWrite { .. } => "console.write",
            TraceOp::ConsoleInput { .. } => "console.input",
            TraceOp::ConsoleListen { .. } => "console.listen",
            TraceOp::EventQueued { .. } => "event.queued",
            TraceOp::EventDropped { .. } => "event.dropped",
            TraceOp::EventPolled { .. } => "event.polled",
            TraceOp::EventsPurged { .. } => "event.purged",
            TraceOp::Wait { .. } => "wait",
        }
    }

    fn fields(&self) -> Vec<(&'static str, Val)> {
        use Val::{Int, Str};
        let s = |x: &str| Str(x.to_string());
        let bytes = |b: &[u8]| Val::Bytes(b.to_vec());
        let hex = |a: u32| Str(format!("{a:#010x}"));
        match self {
            TraceOp::PinConfigure { pin, mode, pull } => vec![
                ("pin", Int((*pin).into())),
                ("mode", s(mode_name(*mode))),
                ("pull", s(pull_name(*pull))),
            ],
            TraceOp::PinPull { pin, pull } => {
                vec![("pin", Int((*pin).into())), ("pull", s(pull_name(*pull)))]
            }
            TraceOp::PinListen { pin, edges } => {
                vec![
                    ("pin", Int((*pin).into())),
                    ("edges", s(edges_name(*edges))),
                ]
            }
            TraceOp::PinSet { pin, high } | TraceOp::PinInput { pin, high } => {
                vec![("pin", Int((*pin).into())), ("level", Int((*high).into()))]
            }
            TraceOp::TimerStart {
                id,
                delay_us,
                period_us,
            } => vec![
                ("id", Int((*id).into())),
                ("delay_us", Int(*delay_us)),
                ("period_us", Int(*period_us)),
            ],
            TraceOp::TimerCancel { id, was_running } => {
                vec![
                    ("id", Int((*id).into())),
                    ("was_running", Int((*was_running).into())),
                ]
            }
            TraceOp::UartConfigure { uart, baud } => {
                vec![("uart", Int((*uart).into())), ("baud", Int((*baud).into()))]
            }
            TraceOp::UartListen { uart, enable } => {
                vec![
                    ("uart", Int((*uart).into())),
                    ("enable", Int((*enable).into())),
                ]
            }
            TraceOp::UartWrite { uart, bytes: b } | TraceOp::UartRx { uart, bytes: b } => {
                vec![("uart", Int((*uart).into())), ("bytes", bytes(b))]
            }
            TraceOp::MmioRead { addr, value }
            | TraceOp::MmioWrite { addr, value }
            | TraceOp::MmioSet { addr, value } => {
                vec![("addr", hex(*addr)), ("value", hex(*value))]
            }
            TraceOp::ConsoleWrite { bytes: b } | TraceOp::ConsoleInput { bytes: b } => {
                vec![("bytes", bytes(b))]
            }
            TraceOp::ConsoleListen { enable } => vec![("enable", Int((*enable).into()))],
            TraceOp::EventsPurged { source, count } => vec![
                ("source", Str(source_name(*source))),
                ("count", Int(*count as u64)),
            ],
            TraceOp::EventQueued { event }
            | TraceOp::EventDropped { event }
            | TraceOp::EventPolled { event } => {
                let mut f = vec![
                    ("source", Str(source_name(event.source))),
                    ("kind", s(kind_name(event.kind))),
                    ("at_us", Int(event.timestamp_us)),
                ];
                match event.kind {
                    EventKind::UartRx(b) => f.push(("byte", Int(b.into()))),
                    EventKind::Custom(d) => f.push(("data", Int(d.into()))),
                    _ => {}
                }
                f
            }
            TraceOp::Wait { deadline_us, wake } => {
                let mut f = vec![("wake", s(wake_name(*wake)))];
                if let Some(d) = deadline_us {
                    f.push(("deadline_us", Int(*d)));
                }
                f
            }
        }
    }
}

impl TraceEntry {
    /// `500000 pin.set pin=25 level=1`.
    ///
    /// Strings are quoted and escaped like Rust string literals. Byte
    /// payloads render the same way when they are UTF-8; bytes that are not
    /// valid UTF-8 appear as `\xHH`, so distinct payloads never render alike.
    pub fn to_text(&self) -> String {
        let mut out = format!("{} {}", self.t_us, self.op.name());
        for (k, v) in self.op.fields() {
            match v {
                Val::Int(i) => write!(out, " {k}={i}"),
                Val::Str(s) if is_bare(&s) => write!(out, " {k}={s}"),
                Val::Str(s) => write!(out, " {k}={s:?}"),
                Val::Bytes(b) => match std::str::from_utf8(&b) {
                    Ok(s) if is_bare(s) => write!(out, " {k}={s}"),
                    _ => write!(out, " {k}={}", text_bytes(&b)),
                },
            }
            .expect("writing to a String cannot fail");
        }
        out
    }

    /// One JSON object (no trailing newline).
    ///
    /// Byte payloads are a JSON string when they are valid UTF-8 and an array
    /// of byte values otherwise, so the data is always recoverable exactly.
    pub fn to_json(&self) -> String {
        let mut out = format!("{{\"t_us\":{},\"op\":\"{}\"", self.t_us, self.op.name());
        for (k, v) in self.op.fields() {
            match v {
                Val::Int(i) => write!(out, ",\"{k}\":{i}"),
                Val::Str(s) => write!(out, ",\"{k}\":{}", json_string(&s)),
                Val::Bytes(b) => match std::str::from_utf8(&b) {
                    Ok(s) => write!(out, ",\"{k}\":{}", json_string(s)),
                    Err(_) => write!(out, ",\"{k}\":{b:?}"),
                },
            }
            .expect("writing to a String cannot fail");
        }
        out.push('}');
        out
    }
}

/// `bytes` as a quoted, escaped literal: valid UTF-8 runs escaped like a Rust
/// string, every other byte as `\xHH`.
fn text_bytes(bytes: &[u8]) -> String {
    let mut out = String::from("\"");
    for chunk in bytes.utf8_chunks() {
        let valid = format!("{:?}", chunk.valid());
        out.push_str(&valid[1..valid.len() - 1]);
        for b in chunk.invalid() {
            write!(out, "\\x{b:02x}").expect("writing to a String cannot fail");
        }
    }
    out.push('"');
    out
}

/// Renders entries as text, one per line.
pub fn render_text(entries: &[TraceEntry]) -> String {
    entries.iter().map(|e| e.to_text() + "\n").collect()
}

/// Renders entries as JSON lines.
pub fn render_jsonl(entries: &[TraceEntry]) -> String {
    entries.iter().map(|e| e.to_json() + "\n").collect()
}

fn is_bare(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                write!(out, "\\u{:04x}", c as u32).expect("writing to a String cannot fail")
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `pin15`, `timer0`, `uart1`, `console`, `custom3`.
pub fn source_name(s: SourceId) -> String {
    let kind = match s.kind() {
        SourceKind::Pin => "pin",
        SourceKind::Timer => "timer",
        SourceKind::Uart => "uart",
        SourceKind::Console => return "console".to_string(),
        SourceKind::Custom => "custom",
        SourceKind::Invalid => return format!("invalid{:#06x}", s.raw()),
    };
    format!("{kind}{}", s.index())
}

fn kind_name(k: EventKind) -> &'static str {
    match k {
        EventKind::PinRising => "rising",
        EventKind::PinFalling => "falling",
        EventKind::TimerFired => "fired",
        EventKind::UartRx(_) => "rx",
        EventKind::ConsoleRx => "input",
        EventKind::Custom(_) => "custom",
    }
}

fn mode_name(m: PinMode) -> &'static str {
    match m {
        PinMode::Input => "in",
        PinMode::Output => "out",
    }
}

fn pull_name(p: Pull) -> &'static str {
    match p {
        Pull::None => "none",
        Pull::Up => "up",
        Pull::Down => "down",
    }
}

fn edges_name(e: Edges) -> &'static str {
    match e.bits() {
        0 => "none",
        1 => "rising",
        2 => "falling",
        _ => "both",
    }
}

fn wake_name(w: Wake) -> &'static str {
    match w {
        Wake::Event => "event",
        Wake::Deadline => "deadline",
        Wake::Exhausted => "exhausted",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(t_us: u64, op: TraceOp) -> TraceEntry {
        TraceEntry { t_us, op }
    }

    #[test]
    fn text_and_json_renderings() {
        let e = entry(
            500_000,
            TraceOp::PinSet {
                pin: 25,
                high: true,
            },
        );
        assert_eq!(e.to_text(), "500000 pin.set pin=25 level=1");
        assert_eq!(
            e.to_json(),
            r#"{"t_us":500000,"op":"pin.set","pin":25,"level":1}"#
        );

        let e = entry(
            1,
            TraceOp::UartWrite {
                uart: 0,
                bytes: b"a \"b\"\n\x01".to_vec(),
            },
        );
        assert_eq!(e.to_text(), r#"1 uart.write uart=0 bytes="a \"b\"\n\u{1}""#);
        assert_eq!(
            e.to_json(),
            r#"{"t_us":1,"op":"uart.write","uart":0,"bytes":"a \"b\"\n\u0001"}"#
        );

        let ev = Event::new(SourceId::uart(1), EventKind::UartRx(b'a'), 7);
        let e = entry(9, TraceOp::EventDropped { event: ev });
        assert_eq!(
            e.to_text(),
            "9 event.dropped source=uart1 kind=rx at_us=7 byte=97"
        );

        let e = entry(
            0,
            TraceOp::MmioRead {
                addr: 0xD000_0004,
                value: 0x8000,
            },
        );
        assert_eq!(e.to_text(), "0 mmio.read addr=0xd0000004 value=0x00008000");

        let e = entry(
            3,
            TraceOp::Wait {
                deadline_us: None,
                wake: Wake::Exhausted,
            },
        );
        assert_eq!(e.to_json(), r#"{"t_us":3,"op":"wait","wake":"exhausted"}"#);
    }

    #[test]
    fn every_op_renders() {
        let ev = Event::new(SourceId::custom(2), EventKind::Custom(5), 0);
        let ops = vec![
            TraceOp::PinConfigure {
                pin: 1,
                mode: PinMode::Input,
                pull: Pull::Up,
            },
            TraceOp::PinListen {
                pin: 1,
                edges: Edges::BOTH,
            },
            TraceOp::PinInput {
                pin: 1,
                high: false,
            },
            TraceOp::TimerStart {
                id: 0,
                delay_us: 0,
                period_us: 500,
            },
            TraceOp::TimerCancel {
                id: 0,
                was_running: true,
            },
            TraceOp::UartConfigure {
                uart: 0,
                baud: 9600,
            },
            TraceOp::UartListen {
                uart: 0,
                enable: true,
            },
            TraceOp::UartRx {
                uart: 0,
                bytes: vec![],
            },
            TraceOp::MmioWrite { addr: 0, value: 0 },
            TraceOp::MmioSet { addr: 0, value: 0 },
            TraceOp::ConsoleWrite {
                bytes: b"x".to_vec(),
            },
            TraceOp::ConsoleInput {
                bytes: b"y".to_vec(),
            },
            TraceOp::ConsoleListen { enable: true },
            TraceOp::EventQueued { event: ev },
            TraceOp::EventPolled { event: ev },
            TraceOp::EventsPurged {
                source: SourceId::console(),
                count: 2,
            },
            TraceOp::Wait {
                deadline_us: Some(5),
                wake: Wake::Deadline,
            },
        ];
        let entries: Vec<_> = ops.into_iter().map(|op| entry(1, op)).collect();
        let text = render_text(&entries);
        let json = render_jsonl(&entries);
        assert_eq!(text.lines().count(), entries.len());
        for (line, e) in json.lines().zip(&entries) {
            assert!(line.starts_with("{\"t_us\":1,\"op\":\""));
            assert!(line.ends_with('}'));
            assert!(line.contains(e.op.name()));
        }
        assert!(text.contains("pin.configure pin=1 mode=in pull=up"));
        assert!(text.contains("pin.listen pin=1 edges=both"));
        assert!(text.contains("bytes=\"\""));
        assert!(text.contains("source=custom2 kind=custom at_us=0 data=5"));
        assert!(text.contains("console.listen enable=1"));
        assert!(text.contains("event.purged source=console count=2"));
    }

    #[test]
    fn byte_payloads_render_exactly() {
        let write = |bytes: &[u8]| {
            entry(
                0,
                TraceOp::UartWrite {
                    uart: 0,
                    bytes: bytes.to_vec(),
                },
            )
        };
        // Two different invalid payloads that a lossy rendering would merge.
        let (a, b) = (write(b"\xff\x00a"), write(b"\xfe\x00a"));
        assert_eq!(a.to_text(), r#"0 uart.write uart=0 bytes="\xff\0a""#);
        assert_ne!(a.to_text(), b.to_text());
        assert_eq!(
            a.to_json(),
            r#"{"t_us":0,"op":"uart.write","uart":0,"bytes":[255, 0, 97]}"#
        );
        assert_ne!(a.to_json(), b.to_json());
        // Literal backslashes stay distinguishable from escaped bytes.
        assert_eq!(
            write(br"\xff").to_text(),
            r#"0 uart.write uart=0 bytes="\\xff""#
        );
        // Mixed: UTF-8 runs stay readable.
        assert_eq!(
            write("é\u{80}".as_bytes()).to_text(),
            "0 uart.write uart=0 bytes=\"é\\u{80}\""
        );
        assert_eq!(
            write(b"\xc3").to_text(),
            r#"0 uart.write uart=0 bytes="\xc3""#
        );
        assert_eq!(write(b"ok").to_text(), "0 uart.write uart=0 bytes=ok");
        assert_eq!(
            write("é\n".as_bytes()).to_json(),
            r#"{"t_us":0,"op":"uart.write","uart":0,"bytes":"é\n"}"#
        );
    }

    #[test]
    fn source_names() {
        assert_eq!(source_name(SourceId::pin(15)), "pin15");
        assert_eq!(source_name(SourceId::timer(0)), "timer0");
        assert_eq!(source_name(SourceId::console()), "console");
        assert_eq!(source_name(SourceId::NONE), "invalid0x0000");
    }
}
