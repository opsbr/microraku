//! Running `.raku` TAP test files on the `microraku` binary: the spec-test
//! runner behind `tools/run-host` / `xtask spec`, also used by `xtask roast`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::idlist::IdList;
use crate::json::Json;
use crate::runner::{self, Output};
use crate::tap::{self, Counts, Tap, TestLine};
use crate::util;

/// How to run a set of test files.
#[derive(Clone, Debug)]
pub struct RunConfig {
    /// The `microraku` binary.
    pub binary: PathBuf,
    /// Working directory for every run (the repository root).
    pub cwd: PathBuf,
    /// Per-file timeout.
    pub timeout: Duration,
    /// Parallel jobs.
    pub jobs: usize,
}

/// One test file's run.
#[derive(Clone, Debug)]
pub struct FileRun {
    /// Id of the file within its suite (path relative to the suite root).
    pub id: String,
    /// The process result (merged stdout/stderr).
    pub output: Output,
    /// Parsed TAP.
    pub tap: Tap,
}

/// Extra command-line arguments for a test file: every
/// `# microraku-args: ...` line in its first 20 lines, plus
/// `--events <file>.events` when that sibling file exists.
pub fn file_args(path: &Path) -> Vec<String> {
    let mut args = Vec::new();
    if let Ok(src) = std::fs::read_to_string(path) {
        for line in src.lines().take(20) {
            if let Some(rest) = line.trim_start().strip_prefix("# microraku-args:") {
                args.extend(rest.split_whitespace().map(str::to_string));
            }
        }
    }
    let events = path.with_extension("events");
    if events.is_file() {
        args.push("--events".to_string());
        args.push(events.display().to_string());
    }
    args
}

/// Why the host cannot run a test file, from its `# requires:` tags (ADR
/// 0014 D8; among its leading comment lines): the host is an RP2350's
/// register map (hal-fake) with simulated pads and an `LED` pin, and
/// compiles 48 levels deep; its GC heap fits every program. `None` when
/// it can.
pub fn host_unmet(path: &Path) -> Option<String> {
    unmet(path, "rp2350", 48)
}

/// Why a board with `chip`'s register map that compiles `max_depth`
/// levels deep cannot run a file, from its `# requires:` tags (as
/// [`host_unmet`]; the browser playground's board is `rp2350`, 32).
pub fn unmet(path: &Path, chip: &str, max_depth: u32) -> Option<String> {
    let src = std::fs::read_to_string(path).ok()?;
    let depth = max_depth.to_string();
    for line in src.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(c) = line.strip_prefix('#') else {
            break;
        };
        let Some(tags) = c.trim_start().strip_prefix("requires:") else {
            continue;
        };
        for tag in tags.split(',') {
            let mut w = tag.split_whitespace();
            match (w.next(), w.next()) {
                (Some("chip"), Some(c)) if !c.split('|').any(|alt| alt == chip) => {
                    return Some(format!("needs chip {c}, the host is {chip}"))
                }
                (Some("max-depth"), Some(d)) if d != depth => {
                    return Some(format!("needs max-depth {d}, the host has {depth}"))
                }
                (Some("chip" | "max-depth" | "gc-free"), Some(_)) => {}
                // The host's and the playground's pads are simulated
                // (hal-fake): a pin reads what it drives or its pull sets;
                // and their board has an `LED` pin (GPIO 25).
                (Some("pads" | "led"), None) => {}
                _ => return Some(format!("bad requirement '{}'", tag.trim())),
            }
        }
    }
    None
}

/// Runs every file (in parallel) and parses its TAP. `ids` gives each
/// file's id, in the same order as `files`.
pub fn run_files(cfg: &RunConfig, files: &[PathBuf], ids: &[String]) -> Vec<FileRun> {
    let items: Vec<(&PathBuf, &String)> = files.iter().zip(ids).collect();
    runner::parallel_map(&items, cfg.jobs, |(path, id)| {
        // Absolute, because the child runs in `cfg.cwd`, not in our cwd.
        let path = util::absolute(path);
        let mut cmd = Command::new(&cfg.binary);
        cmd.args(file_args(&path))
            .arg(path.as_os_str())
            .current_dir(&cfg.cwd);
        let output = runner::run_merged(cmd, cfg.timeout);
        let tap = tap::parse(&output.stdout);
        FileRun {
            id: (*id).clone(),
            output,
            tap,
        }
    })
}

/// Outcome of one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Everything passed.
    Pass,
    /// Failed, but every failure is listed as flaky.
    Flaky,
    /// Failed.
    Fail,
}

/// A judged file.
#[derive(Clone, Debug)]
pub struct Verdict {
    /// Pass / flaky / fail.
    pub status: Status,
    /// Test counts.
    pub counts: Counts,
    /// File-level problems (plan mismatch, exit code, timeout, bail out).
    pub problems: Vec<String>,
}

/// Judges a run: failures are failing tests plus file-level problems; the
/// file is flaky if every failure id (`<id>#<description>` or `<id>#<n>`, or
/// `<id>` for file-level problems) matches `flaky` under `suite`.
pub fn judge(run: &FileRun, suite: &str, flaky: &IdList) -> Verdict {
    let tap = &run.tap;
    let mut problems = Vec::new();
    let out = &run.output;
    // A crash, timeout or signal is always a problem; a plain non-zero exit only
    // when no test failed (Raku's Test exits with the number of failures).
    let abnormal = out.spawn_error.is_some() || out.timed_out || out.status.is_none();
    if abnormal || (!out.success() && tap.failures().next().is_none()) {
        problems.push(out.describe_exit());
    }
    problems.extend(tap.problems());
    let failures: Vec<&TestLine> = tap.failures().collect();
    let status = if failures.is_empty() && problems.is_empty() {
        Status::Pass
    } else {
        // A test is listed by description (`<file>#<description>`, stable
        // when tests are added above it) or by number (`<file>#<n>`).
        let tests_flaky = failures.iter().all(|t| {
            (!t.description.is_empty()
                && flaky.matches(suite, &format!("{}#{}", run.id, t.description)))
                || flaky.matches(suite, &format!("{}#{}", run.id, test_number(tap, t)))
        });
        let file_flaky = problems.is_empty() || flaky.matches(suite, &run.id);
        if tests_flaky && file_flaky {
            Status::Flaky
        } else {
            Status::Fail
        }
    };
    Verdict {
        status,
        counts: tap.counts(),
        problems,
    }
}

/// The test's number (its explicit number, or its position).
pub fn test_number(tap: &Tap, t: &TestLine) -> u32 {
    t.number.unwrap_or_else(|| {
        tap.tests
            .iter()
            .position(|x| std::ptr::eq(x, t))
            .map_or(0, |i| i as u32 + 1)
    })
}

/// Maximum excerpt lines printed under a failing file.
const MAX_EXCERPT: usize = 12;

/// The one-line failure summary: failing tests and file-level problems.
pub fn failure_summary(run: &FileRun, verdict: &Verdict) -> String {
    let tap = &run.tap;
    let mut parts: Vec<String> = tap
        .failures()
        .map(|t| {
            let mut s = format!("#{}", test_number(tap, t));
            if !t.description.is_empty() {
                s.push(' ');
                s.push_str(&util::truncate(&t.description, 60));
            }
            if !t.subtest_failures.is_empty() {
                s.push_str(&format!(
                    " ({})",
                    util::truncate(&t.subtest_failures.join(", "), 80)
                ));
            }
            s
        })
        .collect();
    parts.extend(verdict.problems.iter().cloned());
    parts.join("; ")
}

/// A diff-like excerpt for a failing file: per failing test, its line
/// number and `-expected` / `+got` lines, then the first lines of non-TAP
/// output (usually an exception) prefixed with `!`.
pub fn excerpt(run: &FileRun) -> Vec<String> {
    let tap = &run.tap;
    let mut out = Vec::new();
    for t in tap.failures() {
        let mut head = format!("#{}", test_number(tap, t));
        if !t.description.is_empty() {
            head.push(' ');
            head.push_str(&util::truncate(&t.description, 60));
        }
        let mut body = Vec::new();
        for d in &t.diag {
            let d = d.trim();
            if d.starts_with("Failed test") {
                continue;
            }
            if let Some(line) = d.strip_prefix("at ").and_then(|r| r.rsplit_once(" line ")) {
                head.push_str(&format!(" (line {})", line.1));
            } else if let Some(v) = d.strip_prefix("expected:") {
                body.push(format!("- {}", util::truncate(v.trim(), 150)));
            } else if let Some(v) = d.strip_prefix("got:") {
                body.push(format!("+ {}", util::truncate(v.trim(), 150)));
            } else if body.len() < 4 {
                body.push(format!("  {}", util::truncate(d, 150)));
            }
        }
        out.push(head);
        out.extend(body);
        if out.len() >= MAX_EXCERPT {
            break;
        }
    }
    for line in run.tap.other.iter().take(3) {
        out.push(format!("! {}", util::truncate(line.trim_end(), 150)));
    }
    out.truncate(MAX_EXCERPT);
    out
}

/// Totals over a run of many files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    /// Files that passed (including flaky ones).
    pub files_passed: u32,
    /// Files that failed.
    pub files_failed: u32,
    /// Files that failed only in flaky tests.
    pub files_flaky: u32,
    /// Test counts summed over all files.
    pub tests: Counts,
}

/// Sums verdicts.
pub fn totals<'a>(verdicts: impl IntoIterator<Item = &'a Verdict>) -> Totals {
    let mut t = Totals::default();
    for v in verdicts {
        match v.status {
            Status::Pass => t.files_passed += 1,
            Status::Flaky => {
                t.files_passed += 1;
                t.files_flaky += 1;
            }
            Status::Fail => t.files_failed += 1,
        }
        t.tests.add(&v.counts);
    }
    t
}

/// The final summary line.
pub fn totals_line(t: &Totals) -> String {
    format!(
        "# files: {} passed, {} failed; tests: {} passed, {} failed, {} todo, {} skipped",
        t.files_passed,
        t.files_failed,
        t.tests.passed,
        t.tests.failed,
        t.tests.todo,
        t.tests.skipped
    )
}

/// Renders the short text report: `FAIL`/`FLAKY` lines with excerpts for
/// non-passing files, then the totals.
pub fn render_text(suite: &str, results: &[(FileRun, Verdict)]) -> String {
    let mut out = String::new();
    for (run, v) in results {
        match v.status {
            Status::Pass => {}
            Status::Flaky => {
                out.push_str(&format!(
                    "FLAKY {suite}:{}  {}\n",
                    run.id,
                    failure_summary(run, v)
                ));
            }
            Status::Fail => {
                out.push_str(&format!(
                    "FAIL {suite}:{}  {}\n",
                    run.id,
                    failure_summary(run, v)
                ));
                for line in excerpt(run) {
                    out.push_str("    ");
                    out.push_str(&line);
                    out.push('\n');
                }
            }
        }
    }
    let t = totals(results.iter().map(|(_, v)| v));
    if t.files_flaky > 0 {
        out.push_str(&format!(
            "# flaky: {} files failed only in tests listed in flaky-tests.txt\n",
            t.files_flaky
        ));
    }
    if t.tests.todo_passed > 0 {
        out.push_str(&format!(
            "# note: {} TODO tests passed unexpectedly\n",
            t.tests.todo_passed
        ));
    }
    out.push_str(&totals_line(&t));
    out.push('\n');
    out
}

/// Renders the JSON report (one object).
pub fn render_json(suite: &str, results: &[(FileRun, Verdict)]) -> String {
    let files = results
        .iter()
        .map(|(run, v)| {
            let status = match v.status {
                Status::Pass => "pass",
                Status::Flaky => "flaky",
                Status::Fail => "fail",
            };
            let failures = run
                .tap
                .failures()
                .map(|t| {
                    Json::obj([
                        ("number", Json::Int(i64::from(test_number(&run.tap, t)))),
                        ("description", Json::str(&t.description)),
                        ("diag", Json::strs(&t.diag)),
                        ("subtests", Json::strs(&t.subtest_failures)),
                    ])
                })
                .collect();
            Json::obj([
                ("id", Json::str(&run.id)),
                ("status", Json::str(status)),
                (
                    "exit",
                    run.output
                        .status
                        .map_or(Json::Null, |c| Json::Int(i64::from(c))),
                ),
                ("timed_out", Json::Bool(run.output.timed_out)),
                (
                    "duration_ms",
                    Json::Int(run.output.duration.as_millis() as i64),
                ),
                (
                    "plan",
                    run.tap
                        .plan
                        .as_ref()
                        .map_or(Json::Null, |p| Json::Int(i64::from(p.count))),
                ),
                ("counts", counts_json(&v.counts)),
                ("problems", Json::strs(&v.problems)),
                ("failures", Json::Arr(failures)),
                (
                    "output",
                    if v.status == Status::Pass {
                        Json::Arr(vec![])
                    } else {
                        Json::strs(&run.tap.other)
                    },
                ),
            ])
        })
        .collect();
    let t = totals(results.iter().map(|(_, v)| v));
    Json::obj([
        ("suite", Json::str(suite)),
        ("files", Json::Arr(files)),
        (
            "totals",
            Json::obj([
                ("files_passed", Json::Int(i64::from(t.files_passed))),
                ("files_failed", Json::Int(i64::from(t.files_failed))),
                ("files_flaky", Json::Int(i64::from(t.files_flaky))),
                ("tests", counts_json(&t.tests)),
            ]),
        ),
    ])
    .to_string_compact()
        + "\n"
}

fn counts_json(c: &Counts) -> Json {
    Json::obj([
        ("passed", Json::Int(i64::from(c.passed))),
        ("failed", Json::Int(i64::from(c.failed))),
        ("todo", Json::Int(i64::from(c.todo))),
        ("todo_passed", Json::Int(i64::from(c.todo_passed))),
        ("skipped", Json::Int(i64::from(c.skipped))),
    ])
}

/// Options for [`run_spec`].
#[derive(Clone, Debug)]
pub struct SpecOptions {
    /// Files or directories (default `t/spec`).
    pub paths: Vec<PathBuf>,
    /// Print JSON instead of text.
    pub json: bool,
    /// How to run.
    pub run: RunConfig,
    /// `flaky-tests.txt`.
    pub flaky: IdList,
    /// Root used to display file ids.
    pub root: PathBuf,
}

/// `xtask spec`: runs the files and returns (report, exit code).
pub fn run_spec(opts: &SpecOptions) -> (String, i32) {
    let files = match util::collect_files(&opts.paths, &["raku", "rakutest", "t"]) {
        Ok(f) => f,
        Err(e) => return (format!("error: {e}\n"), 2),
    };
    // Files the host does not meet the requirements of are skipped.
    let mut skips = String::new();
    let files: Vec<PathBuf> = files
        .into_iter()
        .filter(|f| match host_unmet(f) {
            Some(why) => {
                skips.push_str(&format!(
                    "# SKIP spec:{}: {why}\n",
                    util::display_rel(&opts.root, f)
                ));
                false
            }
            None => true,
        })
        .collect();
    let ids: Vec<String> = files
        .iter()
        .map(|f| util::display_rel(&opts.root, f))
        .collect();
    let runs = run_files(&opts.run, &files, &ids);
    let results: Vec<(FileRun, Verdict)> = runs
        .into_iter()
        .map(|r| {
            let v = judge(&r, "spec", &opts.flaky);
            (r, v)
        })
        .collect();
    let failed = results.iter().any(|(_, v)| v.status == Status::Fail);
    let report = if opts.json {
        render_json("spec", &results)
    } else {
        skips + &render_text("spec", &results)
    };
    // A malformed tag is a failure, not a skip.
    let bad = !opts.json && report.contains(": bad requirement '");
    (report, i32::from(failed || bad))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::util::testutil::TempDir;

    /// A fake `microraku` that prints canned TAP per test file: it `cat`s
    /// `<file>.tap` and exits with the number in `<file>.exit` (default 0).
    fn fake(t: &TempDir) -> PathBuf {
        t.script(
            "bin/microraku",
            r#"for a in "$@"; do f="$a"; done
case "$f" in *hang*) exec sleep 30;; esac
cat "${f%.raku}.tap"
code=0; [ -f "${f%.raku}.exit" ] && code=$(cat "${f%.raku}.exit")
exit $code"#,
        )
    }

    fn opts(t: &TempDir, flaky: &str) -> SpecOptions {
        SpecOptions {
            paths: vec![t.path().join("t/spec")],
            json: false,
            run: RunConfig {
                binary: fake(t),
                cwd: t.path().to_path_buf(),
                timeout: Duration::from_secs(1),
                jobs: 4,
            },
            flaky: IdList::parse(flaky),
            root: t.path().to_path_buf(),
        }
    }

    fn add(t: &TempDir, name: &str, tap: &str, exit: i32) {
        t.write(&format!("t/spec/{name}.raku"), "use Test;\n");
        t.write(&format!("t/spec/{name}.tap"), tap);
        if exit != 0 {
            t.write(&format!("t/spec/{name}.exit"), &exit.to_string());
        }
    }

    #[test]
    fn all_pass() {
        let t = TempDir::new("spec-pass");
        add(&t, "a", "1..2\nok 1 - x\nok 2 - y # SKIP later\n", 0);
        add(&t, "sub/b", "1..1\nnot ok 1 - z # TODO soon\n", 0);
        let (report, code) = run_spec(&opts(&t, ""));
        assert_eq!(code, 0, "{report}");
        assert_eq!(
            report,
            "# files: 2 passed, 0 failed; tests: 1 passed, 0 failed, 1 todo, 1 skipped\n"
        );
    }

    #[test]
    fn failures_are_reported_with_excerpt() {
        let t = TempDir::new("spec-fail");
        add(&t, "a", "1..1\nok 1 - x\n", 0);
        add(
            &t,
            "b",
            "1..3\nok 1 - one\nnot ok 2 - two\n# Failed test 'two'\n# at t/spec/b.raku line 4\n# expected: '3'\n#      got: '2'\nboom\n  in block <unit> at t/spec/b.raku line 5\n",
            1,
        );
        let (report, code) = run_spec(&opts(&t, ""));
        assert_eq!(code, 1);
        assert_eq!(
            report,
            "FAIL spec:t/spec/b.raku  #2 two; planned 3, ran 2\n    #2 two (line 4)\n    - '3'\n    + '2'\n    ! boom\n    !   in block <unit> at t/spec/b.raku line 5\n# files: 1 passed, 1 failed; tests: 2 passed, 1 failed, 0 todo, 0 skipped\n"
        );
    }

    #[test]
    fn flaky_failures_do_not_fail() {
        let t = TempDir::new("spec-flaky");
        add(&t, "a", "1..2\nok 1\nnot ok 2 - racy\n", 1);
        let (report, code) = run_spec(&opts(&t, "spec:t/spec/a.raku#2  # races\n"));
        assert_eq!(code, 0, "{report}");
        assert!(
            report.starts_with("FLAKY spec:t/spec/a.raku  #2 racy\n"),
            "{report}"
        );
        assert!(report.contains("# flaky: 1 files"));
        assert!(report.ends_with(
            "# files: 1 passed, 0 failed; tests: 1 passed, 1 failed, 0 todo, 0 skipped\n"
        ));
        // Listing a different test does not help.
        let (_, code) = run_spec(&opts(&t, "spec:t/spec/a.raku#1\n"));
        assert_eq!(code, 1);
        // By description: survives renumbering.
        let (report, code) = run_spec(&opts(&t, "spec:t/spec/a.raku#racy  # races\n"));
        assert_eq!(code, 0, "{report}");
        let (_, code) = run_spec(&opts(&t, "spec:t/spec/a.raku#rac\n"));
        assert_eq!(code, 1);
        let (_, code) = run_spec(&opts(&t, "t/spec/a.raku#rac*\n"));
        assert_eq!(code, 0);
    }

    #[test]
    fn crash_without_tap_and_timeout() {
        let t = TempDir::new("spec-crash");
        add(&t, "dies", "", 1);
        add(&t, "hang", "", 0);
        let (report, code) = run_spec(&opts(&t, ""));
        assert_eq!(code, 1);
        assert!(
            report.contains("FAIL spec:t/spec/dies.raku  exit 1; no plan (ran 0)\n"),
            "{report}"
        );
        assert!(
            report.contains("FAIL spec:t/spec/hang.raku  timed out after 1s; no plan (ran 0)\n"),
            "{report}"
        );
        assert!(report.ends_with(
            "# files: 0 passed, 2 failed; tests: 0 passed, 0 failed, 0 todo, 0 skipped\n"
        ));
    }

    #[test]
    fn nonzero_exit_after_all_passed_is_a_failure() {
        let t = TempDir::new("spec-exit");
        add(&t, "a", "1..1\nok 1\n", 3);
        let (report, code) = run_spec(&opts(&t, ""));
        assert_eq!(code, 1);
        assert!(
            report.starts_with("FAIL spec:t/spec/a.raku  exit 3\n"),
            "{report}"
        );
    }

    #[test]
    fn json_report() {
        let t = TempDir::new("spec-json");
        add(&t, "a", "1..2\nok 1\nnot ok 2 - bad\n# expected: 1\n", 1);
        let mut o = opts(&t, "");
        o.json = true;
        let (report, code) = run_spec(&o);
        assert_eq!(code, 1);
        assert!(
            report.starts_with(
                r#"{"suite":"spec","files":[{"id":"t/spec/a.raku","status":"fail","exit":1,"#
            ),
            "{report}"
        );
        assert!(report.contains(r#""failures":[{"number":2,"description":"bad","diag":["expected: 1"],"subtests":[]}]"#), "{report}");
        assert!(report.contains(r#""totals":{"files_passed":0,"files_failed":1,"files_flaky":0,"tests":{"passed":1,"failed":1,"todo":0,"todo_passed":0,"skipped":0}}"#), "{report}");
    }

    #[test]
    fn file_args_from_header_and_events() {
        let t = TempDir::new("spec-args");
        let f = t.write(
            "t/spec/r.raku",
            "# microraku-args: --heap-limit 4096\nuse Test;\n",
        );
        t.write("t/spec/r.events", "pin 15 falls at 500ms\n");
        let args = file_args(&f);
        assert_eq!(args[..3], ["--heap-limit", "4096", "--events"]);
        assert!(args[3].ends_with("t/spec/r.events"));
    }

    #[test]
    fn requirement_tags_skip_files_the_host_cannot_run() {
        let t = TempDir::new("spec-requires");
        let f = |name: &str, text: &str| {
            let p = t.path().join(name);
            std::fs::write(&p, text).unwrap();
            host_unmet(&p)
        };
        assert_eq!(f("a.raku", "# requires: chip rp2350\nsay 1\n"), None);
        assert_eq!(f("b.raku", "# x\n\n# requires: gc-free 120000\nsay 1\n"), None);
        assert_eq!(
            f("c.raku", "# requires: chip rp2040\nsay 1\n").as_deref(),
            Some("needs chip rp2040, the host is rp2350")
        );
        assert_eq!(
            f("d.raku", "# requires: max-depth 20\n").as_deref(),
            Some("needs max-depth 20, the host has 48")
        );
        assert_eq!(
            f("h.raku", "# requires: chip rp2350|rp2040, pads\nsay 1\n"),
            None
        );
        assert!(f("i.raku", "# requires: pads yes\n")
            .unwrap()
            .starts_with("bad requirement"));
        assert_eq!(f("j.raku", "# requires: pads, led\nsay 1\n"), None);
        assert!(f("k.raku", "# requires: led 25\n")
            .unwrap()
            .starts_with("bad requirement"));
        // Tags after the leading comments are not read.
        assert_eq!(f("e.raku", "say 1;\n# requires: chip rp2040\n"), None);
        assert!(f("g.raku", "# requires: colour red\n").unwrap().starts_with("bad requirement"));
    }

    #[test]
    fn no_files() {
        let t = TempDir::new("spec-empty");
        std::fs::create_dir_all(t.path().join("t/spec")).unwrap();
        let (report, code) = run_spec(&opts(&t, ""));
        assert_eq!(code, 0);
        assert_eq!(
            report,
            "# files: 0 passed, 0 failed; tests: 0 passed, 0 failed, 0 todo, 0 skipped\n"
        );
    }
}
