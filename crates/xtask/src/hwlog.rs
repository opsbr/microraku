//! `xtask budgets --hw-log FILE`: the tier-2 measurements in a saved
//! `tools/run-hw` log.
//!
//! The board-only programs in `t/hw` print `# metric TABLE.KEY VALUE`
//! lines (and `tools/run-hw` adds the ones it reads from the board's
//! `--info`, such as `gc.max_pause_us`); `tools/run-hw` repeats every one
//! unindented at the end of its TAP. This module turns those lines into
//! measurements for the budget keys of the same name (`[hw]`,
//! `[gc] max_pause_us`). Board timings are noisy, so `--ratchet` never
//! writes them ([`ratchets`]): their budgets keep the headroom they were
//! given by hand.

use std::fs;
use std::path::Path;

use crate::budgets::Measurement;

/// The budget tables a hardware log measures.
pub const TABLES: &[&str] = &["hw", "gc"];

/// Reads a `tools/run-hw` log. Without a log every hardware budget is
/// reported as not measured, with how to measure it.
pub fn measure(log: Option<&Path>) -> Vec<Measurement> {
    let Some(log) = log else {
        return vec![Measurement::missing(
            "hw.*",
            "tier 2: save a `tools/run-hw` log and pass --hw-log FILE",
        )];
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
/// end of a run; indented ones are per-program diagnostics). A key
/// measured twice keeps its last value; lines naming a table outside
/// [`TABLES`], or with a value that is not a number, are ignored.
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
        let Some((table, name)) = key.split_once('.') else {
            continue;
        };
        let bare = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        };
        if !TABLES.contains(&table) || !bare(name) {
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
/// the board's timings.
pub fn ratchets(key: &str) -> bool {
    !TABLES
        .iter()
        .any(|t| key.strip_prefix(t).is_some_and(|r| r.starts_with('.')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_summary_lines_only() {
        let log = "\
ok 3 - t/hw/gc.raku
#     metric gc.max_pause_us 99999
# metric hw.edge_idle_latency_max_us 1633
# metric gc.max_pause_us 22732
# metric hw.idle_pct_min 93.5
# metric qemu.hello 5
# metric hw.bad value
# metric nodot 1
# metric hw.edge_idle_latency_max_us 1700
# run-hw: 22s
";
        let m = parse(log);
        let got: Vec<(&str, Option<f64>)> = m.iter().map(|m| (m.key.as_str(), m.value)).collect();
        assert_eq!(
            got,
            [
                ("gc.max_pause_us", Some(22732.0)),
                ("hw.idle_pct_min", Some(93.5)),
                ("hw.edge_idle_latency_max_us", Some(1700.0)),
            ]
        );
    }

    #[test]
    fn no_log_or_no_lines_is_not_measured() {
        let m = measure(None);
        assert_eq!(m.len(), 1);
        assert!(m[0].value.is_none());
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
        assert!(!ratchets("hw.edge_idle_latency_max_us"));
        assert!(!ratchets("gc.max_pause_us"));
        assert!(ratchets("qemu.hello"));
        assert!(ratchets("hwx.y"));
    }
}
