//! Packs the suite staged by `tools/run-qemu` and selects the linker script.
//!
//! `MICRORAKU_QEMU_SUITE` names a manifest, one entry per line, fields
//! separated by a tab, paths relative to the manifest's directory:
//!
//! ```text
//! # comment
//! prelude <bundle.mrbc>
//! program <name> <key> <flags> <exit status> <image.mrbc> <expected.stdout> <events> <queue> <pins>
//! ```
//!
//! `flags` is `-` or a comma-separated list of `echo` (show the output in
//! the TAP stream), `icount` (report `# icount <key> <n>`) and
//! `late-alarm` (the runner's self-test: the board fires every alarm late,
//! which the punctuality check must catch) and `heap` (report `# icount
//! <key>-heap-added <n>`, the GC heap the program left in use). `events` is
//! the program's event script (`hal-fake`'s text format, as for
//! `microraku --events`) or `-`; it is parsed here with `hal-fake`'s own
//! parser and packed as `port_common::timeline::Stimulus` records. `queue`
//! is the event queue capacity (`--event-queue N`) or `-`. `pins` is the
//! host's pin write log (`microraku --trace-pins` lines,
//! `<us> pin.set pin=<n> level=<0|1>`) or `-`, packed as `PinWrite`
//! records. Without the variable the suite is empty (zero bytes), and the
//! firmware skips it.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use hal_fake::{Action as FakeAction, Script};
use port_common::suite::{
    Program, SuiteBuilder, FLAG_ECHO, FLAG_HEAP, FLAG_ICOUNT, FLAG_LATE_ALARM,
};
use port_common::timeline::{Action, PinWrite, Stimulus};

/// Pins of the firmware's simulated board (`ports/qemu/src/board.rs`).
const PIN_COUNT: u16 = 30;
/// Storage of its event queue (`board::QUEUE_CAPACITY`).
const QUEUE_CAPACITY: u32 = 32;

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set by cargo"));
    // The memory map of the workspace this package is in: `ports/qemu`'s,
    // or `ports/qemu-esp`'s, whose suite package builds this same script
    // (its `virt` map, ADR 0018 D12). `suite.x` is map-neutral.
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by cargo"));
    let memory = manifest.join("../memory.x");
    fs::copy(&memory, out.join("memory.x")).unwrap_or_else(|e| panic!("{}: {e}", memory.display()));
    fs::write(out.join("suite.x"), include_bytes!("suite.x")).expect("write suite.x");
    println!("cargo:rustc-link-search={}", out.display());
    // (A change to this script or to suite.x rebuilds the script, which
    // reruns it.)
    println!("cargo:rerun-if-changed=../memory.x");
    println!("cargo:rerun-if-env-changed=MICRORAKU_QEMU_SUITE");
    println!("cargo:rustc-link-arg-bins=--nmagic");
    println!("cargo:rustc-link-arg-bins=-Tsuite.x");

    let bytes = match env::var_os("MICRORAKU_QEMU_SUITE") {
        Some(m) if !m.is_empty() => pack(Path::new(&m))
            .unwrap_or_else(|e| panic!("MICRORAKU_QEMU_SUITE={}: {e}", Path::new(&m).display())),
        _ => Vec::new(),
    };
    fs::write(out.join("suite.bin"), &bytes).expect("write suite.bin");
    fs::write(
        out.join("suite_len.rs"),
        format!("pub const SUITE_LEN: usize = {};\n", bytes.len()),
    )
    .expect("write suite_len.rs");
}

/// Reads a file the manifest names and asks cargo to rebuild when it changes.
fn read(dir: &Path, rel: &str) -> Result<Vec<u8>, String> {
    let path = dir.join(rel);
    println!("cargo:rerun-if-changed={}", path.display());
    fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// An optional file field: `-` is none.
fn read_opt(dir: &Path, rel: &str) -> Result<Option<String>, String> {
    if rel == "-" {
        return Ok(None);
    }
    let bytes = read(dir, rel)?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| format!("{rel} is not UTF-8"))
}

/// An event script as stimulus records: pin edges and levels on the
/// board's pins and custom events; UART, console and MMIO stimuli have no
/// counterpart on the board yet.
fn stimuli(name: &str, text: &str) -> Result<Vec<u8>, String> {
    let script = Script::parse(text).map_err(|e| format!("{name}: {e}"))?;
    let mut out = Vec::new();
    for e in script.entries() {
        let unsupported = |what: &str| {
            format!(
                "{name}: event script line {}: {what} stimuli are not supported on QEMU \
                 (pins and custom events are); exclude the program in t/qemu/spec-list.txt",
                e.line
            )
        };
        let action = match e.action {
            FakeAction::PinEdge { pin, rising } => Action::PinEdge { pin, rising },
            FakeAction::PinLevel { pin, high } => Action::PinLevel { pin, high },
            FakeAction::Custom { index, data } => Action::Custom { index, data },
            FakeAction::UartRx { .. } => return Err(unsupported("uart")),
            FakeAction::ConsoleInput(_) => return Err(unsupported("console")),
            FakeAction::MmioSet { .. } | FakeAction::MmioMap { .. } => {
                return Err(unsupported("mmio"))
            }
        };
        if let Action::PinEdge { pin, .. } | Action::PinLevel { pin, .. } = action {
            if pin >= PIN_COUNT {
                return Err(format!(
                    "{name}: event script line {}: pin {pin} does not exist (the board has {PIN_COUNT})",
                    e.line
                ));
            }
        }
        out.extend_from_slice(
            &Stimulus {
                at_us: e.at_us,
                action,
            }
            .encode(),
        );
    }
    Ok(out)
}

/// The host's pin write log as records.
fn pin_writes(name: &str, text: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let bad = || format!("{name}: pin log line {}: '{line}'", n + 1);
        let mut f = line.split_whitespace();
        let (Some(t), Some("pin.set"), Some(pin), Some(level), None) =
            (f.next(), f.next(), f.next(), f.next(), f.next())
        else {
            return Err(bad());
        };
        let t_us = t.parse().map_err(|_| bad())?;
        let pin = pin
            .strip_prefix("pin=")
            .and_then(|p| p.parse().ok())
            .ok_or_else(bad)?;
        let high = match level {
            "level=1" => true,
            "level=0" => false,
            _ => return Err(bad()),
        };
        out.extend_from_slice(&PinWrite { t_us, pin, high }.encode());
    }
    Ok(out)
}

fn pack(manifest: &Path) -> Result<Vec<u8>, String> {
    println!("cargo:rerun-if-changed={}", manifest.display());
    let text = fs::read_to_string(manifest).map_err(|e| format!("cannot read: {e}"))?;
    let dir = manifest.parent().unwrap_or(Path::new("."));
    let mut suite = SuiteBuilder::new();
    let mut preludes = 0;
    for (n, line) in text.lines().enumerate() {
        let err = |m: &str| format!("line {}: {m}", n + 1);
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        match f.as_slice() {
            ["prelude", bundle] => {
                preludes += 1;
                suite.prelude("prelude", &read(dir, bundle).map_err(|e| err(&e))?);
            }
            ["program", name, key, flags, status, image, expect, events, queue, pins] => {
                let mut bits = 0;
                for flag in flags.split(',').filter(|f| *f != "-") {
                    bits |= match flag {
                        "echo" => FLAG_ECHO,
                        "icount" => FLAG_ICOUNT,
                        "late-alarm" => FLAG_LATE_ALARM,
                        "heap" => FLAG_HEAP,
                        other => return Err(err(&format!("unknown flag '{other}'"))),
                    };
                }
                let exit_status: i32 = status
                    .parse()
                    .map_err(|_| err(&format!("bad exit status '{status}'")))?;
                let event_queue = match *queue {
                    "-" => 0,
                    q => match q.parse::<u32>() {
                        Ok(n) if (1..=QUEUE_CAPACITY).contains(&n) => n,
                        _ => {
                            return Err(err(&format!(
                                "{name}: event queue '{q}' is not 1..={QUEUE_CAPACITY} (the board's queue)"
                            )))
                        }
                    },
                };
                let stimuli = match read_opt(dir, events).map_err(|e| err(&e))? {
                    Some(text) => stimuli(name, &text).map_err(|e| err(&e))?,
                    None => Vec::new(),
                };
                let pins = match read_opt(dir, pins).map_err(|e| err(&e))? {
                    Some(text) => pin_writes(name, &text).map_err(|e| err(&e))?,
                    None => Vec::new(),
                };
                suite.program(&Program {
                    name,
                    key,
                    flags: bits,
                    image: &read(dir, image).map_err(|e| err(&e))?,
                    expect: &read(dir, expect).map_err(|e| err(&e))?,
                    exit_status,
                    event_queue,
                    stimuli: &stimuli,
                    pins: &pins,
                });
            }
            _ => {
                return Err(err(
                    "expected 'prelude<TAB>FILE' or 'program' with 9 tab-separated fields",
                ))
            }
        }
    }
    if preludes != 1 {
        return Err(format!(
            "expected exactly one prelude line, found {preludes}"
        ));
    }
    Ok(suite.finish())
}
