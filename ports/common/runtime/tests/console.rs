//! The plain console of a tethered-only board (ADR 0014 D3): the board
//! runtime built without `standalone-repl`, on the host simulator.
//!
//! * The `console` transcripts of `t/repl` (`tethered-only.txt`, and those
//!   that also run there, like `run-none.txt`), typed line by line.
//! * The banner says the board has no compiler and lists the commands.
//! * `HELLO` reports `repl` tethered-only and the chip, `INFO` page 1 the
//!   `repl` and `chip` keys (ADR 0014 D7).
//!
//! The simulator needs the prelude blob the host builds:
//! `MICRORAKU_PRELUDE_BLOB=FILE` (`microraku --compile-prelude --blob -o
//! FILE`; the justfile's `unit` recipe does this). Run with
//! `cargo test -p board-runtime --no-default-features --features sim --test
//! console`.
#![cfg(all(feature = "sim", not(feature = "standalone-repl")))]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use board_runtime::sim::{self, HostEnd, SimBoard, SimTransport};
use board_runtime::Config;
use port_common::proto::{self, cmd, kind, repl_kind, FrameReader, Hello, InfoValue, Received};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn board() -> (SimBoard, HostEnd) {
    let path = std::env::var("MICRORAKU_PRELUDE_BLOB").expect(
        "MICRORAKU_PRELUDE_BLOB=FILE: the prelude blob (`microraku --compile-prelude --blob -o FILE`)",
    );
    let blob = std::fs::read(&path).expect("read the prelude blob");
    let (b, h) = sim::loopback();
    let flash = sim::flash_with_prelude(Some(&blob));
    (
        SimBoard::spawn(flash, SimTransport::Loop(b), Config::default()),
        h,
    )
}

/// Reads until `done(text)` holds (console text, `\r\n` as `\n`).
fn read_until(h: &HostEnd, got: &mut Vec<u8>, done: &dyn Fn(&str) -> bool) -> String {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let text = String::from_utf8_lossy(got).replace("\r\n", "\n");
        if done(&text) {
            return text;
        }
        assert!(Instant::now() < end, "timed out; the board said: {text:?}");
        let mut buf = [0u8; 1024];
        let n = h.read_timeout(&mut buf, Duration::from_millis(20));
        got.extend_from_slice(&buf[..n]);
    }
}

fn prompts(text: &str) -> usize {
    text.split('\n')
        .filter(|l| l.starts_with("> ") || *l == ">")
        .count()
}

/// Runs a transcript's typed lines; returns the output in its form.
fn run(h: &HostEnd, keys: &[String]) -> String {
    let mut got = Vec::new();
    h.write(b":new\r");
    read_until(h, &mut got, &|s| s.ends_with("[new session]\n> "));
    let mut got: Vec<u8> = b"> ".to_vec();
    for (i, k) in keys.iter().enumerate() {
        let mut line = k.clone().into_bytes();
        line.push(b'\r');
        h.write(&line);
        read_until(h, &mut got, &|s| prompts(s) >= i + 2 && s.ends_with("> "));
    }
    let mut out = String::from_utf8_lossy(&got).replace("\r\n", "\n");
    out.truncate(out.len() - 2);
    out
}

#[test]
fn console_transcripts_banner_and_hello() {
    let (sim, h) = board();
    // The banner, at boot.
    let mut got = Vec::new();
    let banner = read_until(&h, &mut got, &|s| s.ends_with("> "));
    assert!(
        banner.contains(" on sim (tethered-only; bytecode "),
        "{banner}"
    );
    assert!(
        banner.contains("This board has no compiler: run programs and the REPL from your\ncomputer with `microraku --board PORT` (docs/board.md).\nno program installed\nCommands: :run, :info, :reset, :bootsel, :help.\n"),
        "{banner}"
    );

    // The `console` transcripts.
    let mut files: Vec<PathBuf> = std::fs::read_dir(root().join("t/repl"))
        .expect("t/repl")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "txt"))
        .collect();
    files.sort();
    let mut failures = Vec::new();
    let mut ran = 0;
    for p in files {
        let text = std::fs::read_to_string(&p).expect("read");
        let header: Vec<&str> = text.lines().take_while(|l| l.starts_with('#')).collect();
        let console = header.iter().any(|l| {
            l.strip_prefix("# targets:")
                .is_some_and(|t| t.split_whitespace().any(|w| w == "console"))
        });
        if !console {
            continue;
        }
        let body: String = text.split_inclusive('\n').skip(header.len()).collect();
        let keys: Vec<String> = body
            .lines()
            .filter_map(|l| l.strip_prefix("> ").or((l == ">").then_some("")))
            .map(String::from)
            .collect();
        let got = run(&h, &keys);
        ran += 1;
        if got != body {
            failures.push(format!(
                "{}:\n--- expected\n{body}--- got\n{got}",
                p.display()
            ));
        }
    }
    assert!(ran >= 2, "only {ran} console transcripts");
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));

    // HELLO and INFO say tethered-only.
    let hello = request(&h, 1, cmd::HELLO, &{
        let mut w = proto::Writer::new();
        w.bytes(&proto::HELLO_MAGIC).u16(proto::PROTOCOL_VERSION);
        w.finish()
    });
    let hello = Hello::decode(&hello).expect("HELLO");
    assert_eq!(hello.repl, repl_kind::TETHERED_ONLY);
    assert_eq!(hello.chip, "rp2350");
    // Every page of INFO (they fill in order; a page past the last is
    // empty).
    let mut info = Vec::new();
    for page in 0..proto::INFO_PAGES_MAX {
        let p = request(&h, 2 + page, cmd::INFO, &[page]);
        if p.is_empty() {
            break;
        }
        info.extend(proto::decode_info(&p));
    }
    let get = |k: &str| {
        info.iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.clone())
    };
    assert_eq!(get("repl"), Some(InfoValue::Text("tethered-only".into())));
    assert_eq!(get("chip"), Some(InfoValue::Text("rp2350".into())));
    assert_eq!(get("max-depth"), None, "no compiler, no nesting limit");
    let _ = request(&h, 2 + proto::INFO_PAGES_MAX, cmd::BYE, &[]);
    sim.power_off();
}

/// One framed request; the reply's payload after its status byte.
fn request(h: &HostEnd, seq: u8, kind_: u8, payload: &[u8]) -> Vec<u8> {
    // A leading delimiter, as the host link sends it: the plain console
    // starts capturing a frame there.
    let mut frame = vec![0u8];
    frame.extend_from_slice(&proto::frame_bytes(kind_, seq, payload));
    h.write(&frame);
    let mut r = FrameReader::new();
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        let mut buf = [0u8; 256];
        let n = h.read_timeout(&mut buf, Duration::from_millis(20));
        for &b in &buf[..n] {
            if let Received::Frame(f) = r.feed(b) {
                if f.kind == kind::RESP && f.seq == seq {
                    assert_eq!(f.payload.first(), Some(&proto::status::OK));
                    return f.payload[1..].to_vec();
                }
            }
        }
    }
    panic!("no reply to request {kind_:#x}");
}
