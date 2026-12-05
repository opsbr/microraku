//! `xtask budgets --hw-log FILE`: the tier-2 measurements in a saved
//! `tools/run-hw` log.
//!
//! The board-only programs in `t/hw` print `# metric TABLE.KEY VALUE`
//! lines (and `tools/run-hw` adds the ones it reads from the board's
//! `--info`, such as `gc.max_pause_us`); `tools/run-hw` repeats every one
//! unindented at the end of its TAP, in the board's own table (ADR 0014
//! D8): `hw.pico2.KEY`, `gc.pico2.KEY`, and `ram.pico2_KEY` for the RAM
//! figures. This module turns those lines into measurements for the
//! budget keys of the same name (`[hw.pico2]`, `[gc.pico2] max_pause_us`,
//! `[ram]`). Board timings are noisy, so `--ratchet` never writes them
//! ([`ratchets`]): their budgets keep the headroom they were given by hand.
//! The `[ram]` figures are deterministic and ratchet like any other.

use std::fs;
use std::path::Path;

use crate::budgets::Measurement;
use crate::toml;

/// The budget tables a hardware log measures: `hw` and `gc` have one
/// sub-table per board definition, `ram` is one table.
pub const TABLES: &[&str] = &["hw", "gc", "ram"];

/// The tables of noisy board timings, never ratcheted.
const NOISY: &[&str] = &["hw", "gc"];

/// Reads a `tools/run-hw` log. Without a log nothing is measured;
/// [`unmeasured`] then says why for each hardware budget.
pub fn measure(log: Option<&Path>) -> Vec<Measurement> {
    let Some(log) = log else {
        return Vec::new();
    };
    match fs::read_to_string(log) {
        Ok(text) => {
            let m = parse(&text);
            if m.is_empty() {
                vec![Measurement::missing(
                    "hw.*",
                    format!("no `# metric` lines in {}", log.display()),
                )]
            } else {
                m
            }
        }
        Err(e) => vec![Measurement::missing(
            "hw.*",
            format!("{}: {e}", log.display()),
        )],
    }
}

/// Parses unindented `# metric TABLE.KEY VALUE` lines (the summary at the
/// end of a run; indented ones are per-program diagnostics): `hw.BOARD.KEY`,
/// `gc.BOARD.KEY` and `ram.KEY`. A key measured twice keeps its last value;
/// lines naming another table (or `hw`/`gc` without a board), or with a
/// value that is not a number, are ignored.
pub fn parse(text: &str) -> Vec<Measurement> {
    let mut out: Vec<Measurement> = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("# metric ") else {
            continue;
        };
        let mut it = rest.split_whitespace();
        let (Some(key), Some(value), None) = (it.next(), it.next(), it.next()) else {
            continue;
        };
        let bare = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        };
        let parts: Vec<&str> = key.split('.').collect();
        let ok = match parts.as_slice() {
            ["ram", name] => bare(name),
            [table, board, name] => NOISY.contains(table) && bare(board) && bare(name),
            _ => false,
        };
        if !ok {
            continue;
        }
        let Ok(v) = value.parse::<f64>() else {
            continue;
        };
        out.retain(|m| m.key != key);
        out.push(Measurement::value(key, v, "tools/run-hw"));
    }
    out
}

/// Whether `--ratchet` may write a measured value to this key: not for
/// the board's timings (`hw`, `gc`); the `[ram]` figures are exact.
pub fn ratchets(key: &str) -> bool {
    !NOISY
        .iter()
        .any(|t| key.strip_prefix(t).is_some_and(|r| r.starts_with('.')))
}

/// The board a hardware budget key belongs to: `hw.BOARD.KEY`,
/// `gc.BOARD.KEY`, or `ram.BOARD_KEY` for a board definition of
/// `rp2_logic::boards` (the longest name that fits: `pico2_…` is `pico2`;
/// a `-` in the name is `_` in the key: `ram.nano_rp2040_…` is
/// `nano-rp2040`).
pub fn board_of(key: &str) -> Option<&str> {
    let parts: Vec<&str> = key.split('.').collect();
    match parts.as_slice() {
        [t, board, _] if NOISY.contains(t) => Some(board),
        ["ram", name] => rp2_logic::boards::BOARDS
            .iter()
            .map(|b| b.name)
            .filter(|b| {
                name.strip_prefix(b.replace('-', "_").as_str())
                    .is_some_and(|r| r.starts_with('_'))
            })
            .max_by_key(|b| b.len()),
        _ => None,
    }
}

/// A "not measured" row, with the reason, for every hardware budget of
/// `doc` (`[hw.BOARD]`, `[gc.BOARD]`, `[ram]`) that `measured` lacks: no
/// log given, or no such board in it (a board that was not on the runner:
/// its budgets are recorded when one is), or the key missing from that
/// board's lines.
pub fn unmeasured(
    doc: &toml::Doc,
    measured: &[Measurement],
    log: Option<&Path>,
) -> Vec<Measurement> {
    let mut out = Vec::new();
    for e in &doc.entries {
        let key = format!("{}.{}", e.table, e.key);
        if e.value.as_f64().is_none() || measured.iter().any(|m| m.key == key) {
            continue;
        }
        let Some(board) = board_of(&key) else {
            continue;
        };
        let elf = key.ends_with("_static_bytes") || key.ends_with("_thread_stack_min");
        let why = if elf {
            format!("no microraku-{board}.elf (tools/build-rp2 {board}, or tools/run-hw)")
        } else if let Some(log) = log {
            let seen = measured
                .iter()
                .any(|m| m.note == "tools/run-hw" && board_of(&m.key) == Some(board));
            if seen {
                format!("not in {}", log.display())
            } else {
                format!("no {board} board in {}", log.display())
            }
        } else {
            "tier 2: save a `tools/run-hw` log and pass --hw-log FILE".to_string()
        };
        out.push(Measurement::missing(&key, why));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_summary_lines_only() {
        let log = "\
ok 3 - t/hw/gc.raku
#     metric gc.pico2.max_pause_us 99999
# metric hw.pico2.edge_idle_latency_max_us 1633
# metric gc.pico2.max_pause_us 22732
# metric hw.pico2.idle_pct_min 93.5
# metric ram.pico2_static_bytes 22680
# metric hw.idle_pct_min 93.5
# metric ram.x.y 1
# metric qemu.hello 5
# metric hw.pico2.bad value
# metric nodot 1
# metric hw.pico2.edge_idle_latency_max_us 1700
# run-hw: 22s
";
        let m = parse(log);
        let got: Vec<(&str, Option<f64>)> = m.iter().map(|m| (m.key.as_str(), m.value)).collect();
        assert_eq!(
            got,
            [
                ("gc.pico2.max_pause_us", Some(22732.0)),
                ("hw.pico2.idle_pct_min", Some(93.5)),
                ("ram.pico2_static_bytes", Some(22680.0)),
                ("hw.pico2.edge_idle_latency_max_us", Some(1700.0)),
            ]
        );
    }

    #[test]
    fn boards_of_keys() {
        assert_eq!(board_of("hw.pico2.idle_pct_min"), Some("pico2"));
        assert_eq!(board_of("gc.pico.max_pause_us"), Some("pico"));
        assert_eq!(board_of("ram.pico2_static_bytes"), Some("pico2"));
        assert_eq!(board_of("ram.pico_static_bytes"), Some("pico"));
        assert_eq!(
            board_of("ram.nano_rp2040_static_bytes"),
            Some("nano-rp2040")
        );
        assert_eq!(board_of("hw.nano-rp2040.idle_pct_min"), Some("nano-rp2040"));
        assert_eq!(board_of("ram.nope_static_bytes"), None);
        assert_eq!(board_of("hw.idle_pct_min"), None);
        assert_eq!(board_of("qemu.hello"), None);
    }

    #[test]
    fn unmeasured_boards_say_why() {
        let doc = toml::parse(
            "[hw.pico2]\nidle_pct_min = 75\n[hw.pico]\nidle_pct_min = 0\n\
             [ram]\npico_static_bytes = 0\npico_gc_free_after_boot_min = 0\npico2_rust_heap_idle_bytes = 1\n\
             [qemu]\nhello = 5\n",
        )
        .unwrap();
        let log = Path::new("hw.log");
        let measured = vec![Measurement::value(
            "hw.pico2.idle_pct_min",
            90.0,
            "tools/run-hw",
        )];
        let m = unmeasured(&doc, &measured, Some(log));
        let got: Vec<(&str, &str)> = m
            .iter()
            .map(|m| (m.key.as_str(), m.note.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("hw.pico.idle_pct_min", "no pico board in hw.log"),
                (
                    "ram.pico_static_bytes",
                    "no microraku-pico.elf (tools/build-rp2 pico, or tools/run-hw)"
                ),
                ("ram.pico_gc_free_after_boot_min", "no pico board in hw.log"),
                ("ram.pico2_rust_heap_idle_bytes", "not in hw.log"),
            ]
        );
        assert!(m.iter().all(|m| m.value.is_none()));
        let m = unmeasured(&doc, &[], None);
        assert_eq!(m.len(), 5);
        assert!(m[0].note.contains("--hw-log"));
    }

    #[test]
    fn no_log_or_no_lines_is_not_measured() {
        assert!(measure(None).is_empty());
        let dir = std::env::temp_dir().join(format!("xtask-hwlog-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("empty.log");
        std::fs::write(&f, "1..1\nok 1 - board info\n").unwrap();
        let m = measure(Some(&f));
        assert!(m[0].value.is_none() && m[0].note.contains("no `# metric` lines"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn hardware_budgets_are_never_ratcheted() {
        assert!(!ratchets("hw.pico2.edge_idle_latency_max_us"));
        assert!(!ratchets("gc.pico.max_pause_us"));
        assert!(ratchets("ram.pico2_static_bytes"));
        assert!(ratchets("qemu.hello"));
        assert!(ratchets("hwx.y"));
    }
}
