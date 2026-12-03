//! Differential testing: run each program in `t/diff/` on every installed
//! reference implementation and on microraku, normalise, and compare.
//!
//! Rules (`docs/design.md`, "Differential testing"):
//!
//! - With one reference installed, it is the oracle.
//! - When references agree, that output is the oracle. When they disagree,
//!   Rakudo decides if present; otherwise the case is *parked*: it fails
//!   until a human lists it in `known-divergences.txt`.
//! - A mismatch listed in `known-divergences.txt` is reported (`KNOWN`) but
//!   is not a failure.
//!
//! Programs opt into normalisations with header lines:
//! `# difftest: sort-lines` (sort output lines, for hash dumps) and
//! `# difftest: num-digits=N` (round every decimal/exponent number to N
//! significant digits).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::idlist::IdList;
use crate::runner;
use crate::util;

/// Normalisation options from a program's `# difftest:` header lines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Header {
    /// Sort output lines before comparing.
    pub sort_lines: bool,
    /// Round numbers to this many significant digits.
    pub num_digits: Option<usize>,
}

/// Parses every `# difftest: opt opt=value ...` line. Unknown options are an
/// error so typos do not silently disable a normalisation.
pub fn parse_header(src: &str) -> Result<Header, String> {
    let mut h = Header::default();
    for line in src.lines() {
        let Some(rest) = line.trim_start().strip_prefix("# difftest:") else {
            continue;
        };
        for opt in rest.split_whitespace() {
            match opt.split_once('=') {
                None if opt == "sort-lines" => h.sort_lines = true,
                Some(("num-digits", n)) => match n.parse::<usize>() {
                    Ok(d) if (1..=17).contains(&d) => h.num_digits = Some(d),
                    _ => return Err(format!("num-digits must be 1..17, got `{n}`")),
                },
                _ => return Err(format!("unknown difftest option `{opt}`")),
            }
        }
    }
    Ok(h)
}

/// Normalises program output: CRLF to LF, trailing whitespace and trailing
/// blank lines removed, then the header's number rounding and line sorting.
pub fn normalise(output: &str, h: &Header) -> String {
    let text = match h.num_digits {
        Some(d) => round_numbers(output, d),
        None => output.to_string(),
    };
    let mut lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    if h.sort_lines {
        lines.sort_unstable();
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Rewrites every number that has a fraction or exponent (`0.1`, `-1.5e-07`,
/// `1e+20`) to `digits` significant digits in a canonical form. Integers,
/// and dotted sequences such as versions (`1.2.3`), are left alone.
pub fn round_numbers(s: &str, digits: usize) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let mut copied = 0;
    while i < b.len() {
        let starts_number =
            b[i].is_ascii_digit() || (b[i] == b'-' && b.get(i + 1).is_some_and(u8::is_ascii_digit));
        let prev_ok =
            i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_' || b[i - 1] == b'.');
        if !(starts_number && prev_ok) {
            i += 1;
            continue;
        }
        let start = i;
        let mut j = i + usize::from(b[i] == b'-');
        let digits_from = |mut k: usize| {
            while k < b.len() && b[k].is_ascii_digit() {
                k += 1;
            }
            k
        };
        j = digits_from(j);
        let mut is_float = false;
        if j + 1 < b.len() && b[j] == b'.' && b[j + 1].is_ascii_digit() {
            j = digits_from(j + 1);
            is_float = true;
        }
        if j < b.len() && (b[j] == b'e' || b[j] == b'E') {
            let mut k = j + 1;
            if k < b.len() && (b[k] == b'+' || b[k] == b'-') {
                k += 1;
            }
            if k < b.len() && b[k].is_ascii_digit() {
                j = digits_from(k);
                is_float = true;
            }
        }
        // Skip versions (`1.2.3`) and identifiers (`1.5abc`).
        let next_bad = j < b.len()
            && (b[j].is_ascii_alphanumeric()
                || b[j] == b'_'
                || (b[j] == b'.' && b.get(j + 1).is_some_and(u8::is_ascii_digit)));
        if is_float && !next_bad {
            if let Ok(v) = s[start..j].parse::<f64>() {
                out.push_str(&s[copied..start]);
                out.push_str(&canonical(v, digits));
                copied = j;
            }
        }
        // Skip the rest of a rejected token so its tail is not re-parsed.
        i = j.max(i + 1);
        while next_bad
            && i < b.len()
            && (b[i].is_ascii_alphanumeric() || b[i] == b'.' || b[i] == b'_')
        {
            i += 1;
        }
    }
    out.push_str(&s[copied..]);
    out
}

fn canonical(v: f64, digits: usize) -> String {
    let s = format!("{:.*e}", digits - 1, v);
    let (mant, exp) = s.split_once('e').unwrap_or((&s, "0"));
    let mant = if mant.contains('.') {
        mant.trim_end_matches('0').trim_end_matches('.')
    } else {
        mant
    };
    if exp == "0" {
        mant.to_string()
    } else {
        format!("{mant}e{exp}")
    }
}

/// A reference implementation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    /// `rakudo` or `mutsu` (or a name given with `--ref`).
    pub name: String,
    /// Executable.
    pub path: PathBuf,
}

/// Finds installed references on `PATH`: `rakudo` (or `raku`) and `mutsu`.
pub fn discover_references() -> Vec<Reference> {
    let mut refs = Vec::new();
    if let Some(p) = util::which("rakudo").or_else(|| util::which("raku")) {
        refs.push(Reference {
            name: "rakudo".into(),
            path: p,
        });
    }
    if let Some(p) = util::which("mutsu") {
        refs.push(Reference {
            name: "mutsu".into(),
            path: p,
        });
    }
    refs
}

/// What one implementation did with a program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observed {
    /// Normalised stdout.
    pub stdout: String,
    /// Exited with status 0.
    pub ok: bool,
    /// How it ended plus the first stderr line, for failure messages.
    pub note: String,
}

/// The expected behaviour for a program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Oracle {
    /// All references agree (or there is only one).
    Agreed(Observed),
    /// References disagree; Rakudo decides. Holds the names that disagree
    /// with Rakudo.
    Rakudo(Observed, Vec<String>),
    /// References disagree and Rakudo is absent: needs a human.
    Parked(Vec<String>),
}

/// Picks the oracle from the references' observations.
pub fn choose_oracle(results: &[(String, Observed)]) -> Option<Oracle> {
    let (_, first) = results.first()?;
    let same = |a: &Observed, b: &Observed| a.stdout == b.stdout && a.ok == b.ok;
    if results.iter().all(|(_, o)| same(o, first)) {
        return Some(Oracle::Agreed(first.clone()));
    }
    if let Some((_, rakudo)) = results.iter().find(|(n, _)| n == "rakudo") {
        let dissent = results
            .iter()
            .filter(|(_, o)| !same(o, rakudo))
            .map(|(n, _)| n.clone())
            .collect();
        return Some(Oracle::Rakudo(rakudo.clone(), dissent));
    }
    Some(Oracle::Parked(
        results.iter().map(|(n, _)| n.clone()).collect(),
    ))
}

/// Compares microraku's observation with the expected one. Returns `None`
/// when they match, otherwise a short diff excerpt.
pub fn compare(expected: &Observed, got: &Observed) -> Option<Vec<String>> {
    let mut lines = Vec::new();
    if expected.ok != got.ok {
        lines.push(format!(
            "status: expected {}, got {}",
            if expected.ok { "success" } else { "failure" },
            got.note
        ));
    }
    if expected.stdout != got.stdout {
        lines.extend(crate::diff::excerpt(&expected.stdout, &got.stdout, 10));
    }
    (!lines.is_empty()).then_some(lines)
}

/// Options for [`run_difftest`].
#[derive(Clone, Debug)]
pub struct DiffOptions {
    /// Repository root (cwd for runs, base for ids).
    pub root: PathBuf,
    /// Programs to run.
    pub programs: Vec<PathBuf>,
    /// References to use.
    pub refs: Vec<Reference>,
    /// The microraku binary (`None` for `--check-refs`).
    pub microraku: Option<PathBuf>,
    /// `known-divergences.txt`.
    pub known: IdList,
    /// Per-run timeout.
    pub timeout: Duration,
    /// Parallel jobs.
    pub jobs: usize,
    /// Cache directory for reference outputs (`None` disables the cache).
    pub cache_dir: Option<PathBuf>,
}

/// Runs one program on one implementation (reference outputs are cached by
/// program content and reference binary identity).
fn observe(exe: &Path, program: &Path, h: &Header, opts: &DiffOptions, cache: bool) -> Observed {
    let cache_file = if cache {
        cache_path(opts, exe, program)
    } else {
        None
    };
    if let Some(cf) = &cache_file {
        if let Ok(text) = fs::read_to_string(cf) {
            if let Some((head, stdout)) = text.split_once('\n') {
                if let Some(status) = head.strip_prefix("status ") {
                    let ok = status == "0";
                    return Observed {
                        stdout: normalise(stdout, h),
                        ok,
                        note: format!("exit {status} (cached)"),
                    };
                }
            }
        }
    }
    let mut cmd = Command::new(exe);
    cmd.arg(program).current_dir(&opts.root);
    // Rakudo prints a module's mainline output once per precompiling
    // process when its cache is cold, and writes `.precomp/` next to the
    // modules: run references without precompilation (ADR 0013).
    cmd.env("RAKUDO_NO_PRECOMPILATION", "1");
    let out = runner::run_split(cmd, opts.timeout);
    let mut note = out.describe_exit();
    if let Some(first) = out.stderr.lines().find(|l| !l.trim().is_empty()) {
        note.push_str(": ");
        note.push_str(&util::truncate(first.trim(), 120));
    }
    if let (Some(cf), Some(code)) = (&cache_file, out.status) {
        if !out.timed_out {
            if let Some(parent) = cf.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(cf, format!("status {code}\n{}", out.stdout));
        }
    }
    Observed {
        stdout: normalise(&out.stdout, h),
        ok: out.success(),
        note,
    }
}

fn cache_path(opts: &DiffOptions, exe: &Path, program: &Path) -> Option<PathBuf> {
    let dir = opts.cache_dir.as_ref()?;
    let src = fs::read(program).ok()?;
    let exe = util::absolute(exe);
    let meta = fs::metadata(&exe).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    let ident = format!("{}|{}|{}", exe.display(), meta.len(), mtime);
    // The path matters too: a program may read $*PROGRAM or sibling files.
    let rel = util::display_rel(&opts.root, program);
    // Modules a program uses (`t/diff/lib`) are part of its input.
    let lib = tree_digest(&program.parent().unwrap_or(Path::new(".")).join("lib"));
    let key = util::fnv1a64(&[&src, ident.as_bytes(), rel.as_bytes(), &lib.to_le_bytes()]);
    Some(dir.join(format!("{key:016x}.out")))
}

/// A digest of every file under `dir` (paths and contents, in sorted
/// order); 0 when there is no such directory.
fn tree_digest(dir: &Path) -> u64 {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(p),
                Ok(t) if t.is_file() => files.push(p),
                _ => {}
            }
        }
    }
    files.sort();
    let mut parts: Vec<Vec<u8>> = Vec::new();
    for f in files {
        parts.push(f.display().to_string().into_bytes());
        parts.push(fs::read(&f).unwrap_or_default());
    }
    let refs: Vec<&[u8]> = parts.iter().map(|p| p.as_slice()).collect();
    util::fnv1a64(&refs)
}

/// Result of one program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Output matched the oracle.
    Match,
    /// Mismatch (or parked) and not listed: a failure, with message lines.
    Fail(String, Vec<String>),
    /// Mismatch listed in `known-divergences.txt`.
    Known(String),
    /// A note that does not fail (a reference disagreeing with Rakudo).
    Note(String),
}

/// Runs the differential tests. Returns (report, exit code).
pub fn run_difftest(opts: &DiffOptions) -> (String, i32) {
    let results = runner::parallel_map(&opts.programs, opts.jobs, |p| check_program(p, opts));
    let mut out = String::new();
    let (mut matched, mut failed, mut known) = (0, 0, 0);
    for (id, outcomes) in &results {
        let mut is_fail = false;
        let mut is_known = false;
        for o in outcomes {
            match o {
                Outcome::Match => {}
                Outcome::Fail(head, lines) => {
                    is_fail = true;
                    out.push_str(&format!("FAIL difftest:{id}  {head}\n"));
                    for l in lines {
                        out.push_str(&format!("    {l}\n"));
                    }
                }
                Outcome::Known(head) => {
                    is_known = true;
                    out.push_str(&format!("KNOWN difftest:{id}  {head}\n"));
                }
                Outcome::Note(msg) => out.push_str(&format!("note difftest:{id}  {msg}\n")),
            }
        }
        if is_fail {
            failed += 1;
        } else if is_known {
            known += 1;
        } else {
            matched += 1;
        }
    }
    let names: Vec<&str> = opts.refs.iter().map(|r| r.name.as_str()).collect();
    let what = if opts.microraku.is_some() {
        "matched"
    } else {
        "references ok"
    };
    out.push_str(&format!(
        "# difftest: {} programs, {matched} {what}, {failed} failed, {known} known divergences (references: {})\n",
        results.len(),
        names.join(", ")
    ));
    (out, i32::from(failed > 0))
}

fn check_program(program: &PathBuf, opts: &DiffOptions) -> (String, Vec<Outcome>) {
    let id = util::display_rel(&opts.root, program);
    let src = match fs::read_to_string(program) {
        Ok(s) => s,
        Err(e) => return (id, vec![Outcome::Fail(format!("cannot read: {e}"), vec![])]),
    };
    let header = match parse_header(&src) {
        Ok(h) => h,
        Err(e) => return (id, vec![Outcome::Fail(e, vec![])]),
    };
    let refs: Vec<(String, Observed)> = opts
        .refs
        .iter()
        .map(|r| {
            (
                r.name.clone(),
                observe(&r.path, program, &header, opts, true),
            )
        })
        .collect();
    let mut outcomes = Vec::new();
    let listed = opts.known.matches("difftest", &id);
    let oracle = match choose_oracle(&refs) {
        Some(Oracle::Agreed(o)) => o,
        Some(Oracle::Rakudo(o, dissent)) => {
            outcomes.push(Outcome::Note(format!(
                "{} disagree(s) with rakudo; rakudo decides",
                dissent.join(", ")
            )));
            o
        }
        Some(Oracle::Parked(names)) => {
            let head = format!(
                "references disagree ({}); decide and list it in known-divergences.txt",
                names.join(", ")
            );
            outcomes.push(if listed {
                Outcome::Known(head)
            } else {
                Outcome::Fail(head, vec![])
            });
            return (id, outcomes);
        }
        None => return (id, outcomes),
    };
    let Some(micro) = &opts.microraku else {
        // --check-refs: every reference must run the program successfully.
        for (name, o) in &refs {
            if !o.ok {
                outcomes.push(Outcome::Fail(format!("{name}: {}", o.note), vec![]));
            }
        }
        if outcomes.iter().all(|o| matches!(o, Outcome::Note(_))) {
            outcomes.push(Outcome::Match);
        }
        return (id, outcomes);
    };
    let got = observe(micro, program, &header, opts, false);
    match compare(&oracle, &got) {
        None => outcomes.push(Outcome::Match),
        Some(lines) => {
            let head = "microraku differs from the reference output".to_string();
            outcomes.push(if listed {
                Outcome::Known(head)
            } else {
                Outcome::Fail(head, lines)
            });
        }
    }
    (id, outcomes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(s: &str, ok: bool) -> Observed {
        Observed {
            stdout: s.into(),
            ok,
            note: if ok {
                "exit 0".into()
            } else {
                "exit 1: boom".into()
            },
        }
    }

    #[test]
    fn header_options() {
        assert_eq!(parse_header("say 1;\n").unwrap(), Header::default());
        let h = parse_header("# difftest: sort-lines\n# difftest: num-digits=6\nsay 1;\n").unwrap();
        assert_eq!(
            h,
            Header {
                sort_lines: true,
                num_digits: Some(6)
            }
        );
        assert!(parse_header("# difftest: sort-line\n").is_err());
        assert!(parse_header("# difftest: num-digits=0\n").is_err());
    }

    #[test]
    fn normalise_whitespace_and_sort() {
        let h = Header::default();
        assert_eq!(normalise("a  \r\nb\n\n\n", &h), "a\nb\n");
        assert_eq!(normalise("", &h), "");
        let h = Header {
            sort_lines: true,
            num_digits: None,
        };
        assert_eq!(normalise("b => 2\na => 1\n", &h), "a => 1\nb => 2\n");
    }

    #[test]
    fn number_rounding() {
        assert_eq!(round_numbers("0.30000000000000004", 15), "3e-1");
        assert_eq!(round_numbers("x 0.3 y", 15), "x 3e-1 y");
        assert_eq!(
            round_numbers("3.14159 and -2.5e-07 and 1e+20", 3),
            "3.14 and -2.5e-7 and 1e20"
        );
        assert_eq!(round_numbers("1.5", 6), "1.5");
        assert_eq!(round_numbers("12.0", 6), "1.2e1");
        // Integers, versions, identifiers and ranges stay.
        assert_eq!(
            round_numbers("42 v1.2.3 x1.5 a.5 1..10 3e", 3),
            "42 v1.2.3 x1.5 a.5 1..10 3e"
        );
        assert_eq!(round_numbers("1.2.3", 3), "1.2.3");
        assert_eq!(round_numbers("10-0.25", 3), "10-2.5e-1");
    }

    #[test]
    fn both_sides_normalise_equal() {
        let h = Header {
            sort_lines: false,
            num_digits: Some(12),
        };
        assert_eq!(
            normalise("0.1\n", &h),
            normalise("0.1000000000000000055511\n", &h)
        );
    }

    #[test]
    fn oracle_rules() {
        assert_eq!(choose_oracle(&[]), None);
        let one = [("mutsu".to_string(), obs("1\n", true))];
        assert_eq!(choose_oracle(&one), Some(Oracle::Agreed(obs("1\n", true))));
        let agree = [
            ("rakudo".to_string(), obs("1\n", true)),
            ("mutsu".to_string(), obs("1\n", true)),
        ];
        assert_eq!(
            choose_oracle(&agree),
            Some(Oracle::Agreed(obs("1\n", true)))
        );
        let disagree = [
            ("mutsu".to_string(), obs("2\n", true)),
            ("rakudo".to_string(), obs("1\n", true)),
        ];
        assert_eq!(
            choose_oracle(&disagree),
            Some(Oracle::Rakudo(obs("1\n", true), vec!["mutsu".into()]))
        );
        let parked = [
            ("mutsu".to_string(), obs("2\n", true)),
            ("other".to_string(), obs("1\n", true)),
        ];
        assert_eq!(
            choose_oracle(&parked),
            Some(Oracle::Parked(vec!["mutsu".into(), "other".into()]))
        );
        // Exit status alone is a disagreement.
        let status = [
            ("mutsu".to_string(), obs("", false)),
            ("other".to_string(), obs("", true)),
        ];
        assert!(matches!(choose_oracle(&status), Some(Oracle::Parked(_))));
    }

    #[test]
    fn compare_reports_status_and_diff() {
        assert_eq!(compare(&obs("a\n", true), &obs("a\n", true)), None);
        assert_eq!(
            compare(&obs("a\nb\n", true), &obs("a\nc\n", false)).unwrap(),
            [
                "status: expected success, got exit 1: boom",
                " a",
                "-b",
                "+c"
            ]
        );
    }

    #[cfg(unix)]
    mod end_to_end {
        use super::super::*;
        use crate::util::testutil::TempDir;

        /// A fake implementation that prints `<program>.<name>.out` and
        /// exits with 0, or 1 if `<program>.<name>.fail` exists.
        fn fake(t: &TempDir, name: &str) -> PathBuf {
            t.script(
                &format!("bin/{name}"),
                &format!(
                    r#"p="$1"; cat "$p.{name}.out" 2>/dev/null || cat "$p.out"
[ -f "$p.{name}.fail" ] && {{ echo "died" >&2; exit 1; }}
exit 0"#
                ),
            )
        }

        fn setup(t: &TempDir, refs: &[&str], known: &str) -> DiffOptions {
            DiffOptions {
                root: t.path().to_path_buf(),
                programs: crate::util::collect_files(&[t.path().join("t/diff")], &["raku"])
                    .unwrap(),
                refs: refs
                    .iter()
                    .map(|n| Reference {
                        name: n.to_string(),
                        path: fake(t, n),
                    })
                    .collect(),
                microraku: Some(fake(t, "microraku")),
                known: IdList::parse(known),
                timeout: Duration::from_secs(10),
                jobs: 2,
                cache_dir: Some(t.path().join("cache")),
            }
        }

        #[test]
        fn matches_and_failures() {
            let t = TempDir::new("difftest");
            t.write("t/diff/same.raku", "# difftest: sort-lines\n");
            t.write("t/diff/same.raku.out", "b\na\n");
            t.write("t/diff/same.raku.microraku.out", "a\nb\n");
            t.write("t/diff/bad.raku", "");
            t.write("t/diff/bad.raku.out", "1\n");
            t.write("t/diff/bad.raku.microraku.out", "2\n");
            t.write("t/diff/known.raku", "");
            t.write("t/diff/known.raku.out", "x\n");
            t.write("t/diff/known.raku.microraku.out", "y\n");
            t.write("t/diff/dies.raku", "");
            t.write("t/diff/dies.raku.out", "");
            t.write("t/diff/dies.raku.microraku.fail", "");
            let opts = setup(&t, &["rakudo"], "t/diff/known.raku  # no NFG\n");
            let (report, code) = run_difftest(&opts);
            assert_eq!(code, 1);
            assert_eq!(
                report,
                "FAIL difftest:t/diff/bad.raku  microraku differs from the reference output\n    -1\n    +2\n\
                 FAIL difftest:t/diff/dies.raku  microraku differs from the reference output\n    status: expected success, got exit 1: died\n\
                 KNOWN difftest:t/diff/known.raku  microraku differs from the reference output\n\
                 # difftest: 4 programs, 1 matched, 2 failed, 1 known divergences (references: rakudo)\n"
            );
            // The reference output was cached; a second run reuses it.
            assert_eq!(
                std::fs::read_dir(t.path().join("cache")).unwrap().count(),
                4
            );
            let (report2, _) = run_difftest(&opts);
            assert_eq!(report, report2);
        }

        #[test]
        fn rakudo_decides_and_parking() {
            let t = TempDir::new("difftest-refs");
            t.write("t/diff/p.raku", "");
            t.write("t/diff/p.raku.out", "same\n");
            t.write("t/diff/p.raku.mutsu.out", "other\n");
            let (report, code) = run_difftest(&setup(&t, &["rakudo", "mutsu"], ""));
            assert_eq!(code, 0, "{report}");
            assert!(report.starts_with(
                "note difftest:t/diff/p.raku  mutsu disagree(s) with rakudo; rakudo decides\n"
            ));
            let (report, code) = run_difftest(&setup(&t, &["mutsu", "other"], ""));
            assert_eq!(code, 1);
            assert!(
                report
                    .starts_with("FAIL difftest:t/diff/p.raku  references disagree (mutsu, other)"),
                "{report}"
            );
            let (report, code) =
                run_difftest(&setup(&t, &["mutsu", "other"], "difftest:t/diff/p.raku\n"));
            assert_eq!(code, 0);
            assert!(
                report.starts_with("KNOWN difftest:t/diff/p.raku  references disagree"),
                "{report}"
            );
        }

        #[test]
        fn check_refs_mode() {
            let t = TempDir::new("difftest-check");
            t.write("t/diff/ok.raku", "");
            t.write("t/diff/ok.raku.out", "1\n");
            t.write("t/diff/no.raku", "");
            t.write("t/diff/no.raku.out", "");
            t.write("t/diff/no.raku.rakudo.fail", "");
            let mut opts = setup(&t, &["rakudo"], "");
            opts.microraku = None;
            let (report, code) = run_difftest(&opts);
            assert_eq!(code, 1);
            assert_eq!(
                report,
                "FAIL difftest:t/diff/no.raku  rakudo: exit 1: died\n# difftest: 2 programs, 1 references ok, 1 failed, 0 known divergences (references: rakudo)\n"
            );
        }
    }
}
