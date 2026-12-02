//! Golden tests for the fudger: every `tests/fixtures/fudge/*.t` is fudged
//! for `microraku` and compared with `<name>.t.expected`.
//!
//! The fixtures are modelled on roast files and exercise its fudge
//! semantics: statement and block skips, `#?DOES` counting (helper subs and
//! in-block directives), todo statements and blocks, version gating, `emit`
//! (including the `emit #` idiom that comments out the next line), other
//! implementations' and negated directives.

use std::fs;
use std::path::Path;

use xtask::fudge::{fudge, Options};

#[test]
fn golden_fixtures() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fudge");
    let mut n = 0;
    for entry in fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("t") {
            continue;
        }
        let input = fs::read_to_string(&path).unwrap();
        let expected = fs::read_to_string(path.with_extension("t.expected")).unwrap();
        let opts = Options {
            env: |_| None,
            ..Options::default()
        };
        let got = fudge(&input, &opts);
        assert!(
            got.warnings.is_empty(),
            "{}: {:?}",
            path.display(),
            got.warnings
        );
        assert_eq!(got.text, expected, "{}", path.display());
        n += 1;
    }
    assert!(n > 0, "no fixtures found");
}

/// Roast ships golden tests for its Perl `fudge` script: `t/fudge.t` runs
/// `fudge --version=<ver> <impl> t/<case>.in` and compares the result with
/// `t/<case>.out_<impl>`. When a roast checkout exists
/// (`cargo run -p xtask -- roast-fetch`), the port must reproduce every case.
/// Without one the test only prints a note.
#[test]
fn roast_upstream_golden_tests() {
    let t = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../third_party/roast/t");
    let Ok(driver) = fs::read_to_string(t.join("fudge.t")) else {
        eprintln!("note: no roast checkout; upstream fudge golden tests not run");
        return;
    };
    let planned: usize = driver
        .lines()
        .find_map(|l| l.split("tests => ").nth(1))
        .and_then(|n| n.trim_end_matches(';').trim().parse().ok())
        .expect("plan in t/fudge.t");
    let mut ran = 0;
    for line in driver.lines() {
        let Some(rest) = line.strip_prefix("is_fudged_ok '") else {
            continue;
        };
        // is_fudged_ok '<case>', '<impl>', '<version>', '<description>';
        let fields: Vec<&str> = rest.split('\'').step_by(2).collect();
        let [case, implementation, version, ..] = fields[..] else {
            panic!("cannot parse t/fudge.t line: {line}");
        };
        let input = fs::read_to_string(t.join(format!("{case}.in"))).unwrap();
        let expected = fs::read_to_string(t.join(format!("{case}.out_{implementation}"))).unwrap();
        let opts = Options {
            implementation: implementation.to_string(),
            version: version.to_string(),
            keep_exit_code: false,
            env: |_| None,
        };
        let got = fudge(&input, &opts).text;
        let (got, expected): (Vec<&str>, Vec<&str>) =
            (got.lines().collect(), expected.lines().collect());
        assert_eq!(
            got.len(),
            expected.len(),
            "{case} ({implementation}): line count"
        );
        for (i, (g, e)) in got.iter().zip(&expected).enumerate() {
            // Upstream edited the `use lib` line of 06-todo.in without
            // regenerating its .out file; that line is not fudge output.
            if case == "06-todo" && g.starts_with("use lib") && e.starts_with("use lib") {
                continue;
            }
            assert_eq!(g, e, "{case} ({implementation}) line {}", i + 1);
        }
        ran += 1;
    }
    assert_eq!(ran, planned, "every case in t/fudge.t");
}
