//! A TAP (Test Anything Protocol) parser tuned to the output of Raku's `Test`
//! module.
//!
//! Supported: the plan (`1..N`, before or after the tests, `1..0 # Skipped:`),
//! `ok` / `not ok` lines with optional numbers and descriptions, `# TODO` and
//! `# SKIP` directives (Raku escapes `#` in descriptions as `\#`), diagnostics
//! (`# ...` lines after a test), indented subtests (each level is 4 spaces; only
//! the summary line at the top level counts), `Bail out!`, and arbitrary
//! non-TAP output such as uncaught exception messages.

/// A TODO or SKIP directive on a test line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Directive {
    /// `# TODO reason`: a failure is expected and does not count.
    Todo(String),
    /// `# SKIP reason`: the test did not run.
    Skip(String),
}

/// One top-level test line plus the diagnostics that followed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestLine {
    /// `true` for `ok`, `false` for `not ok`.
    pub ok: bool,
    /// Test number, if the line carried one.
    pub number: Option<u32>,
    /// Description without the leading `- ` and without the directive.
    pub description: String,
    /// TODO / SKIP directive, if any.
    pub directive: Option<Directive>,
    /// `# ...` diagnostic lines (without the `# `) emitted after this test.
    pub diag: Vec<String>,
    /// Descriptions of failing tests inside this test's subtest, outermost
    /// first, as `name > inner`.
    pub subtest_failures: Vec<String>,
}

impl TestLine {
    /// True if this test counts as a failure (a `not ok` without TODO/SKIP).
    pub fn is_failure(&self) -> bool {
        !self.ok && self.directive.is_none()
    }
}

/// A parsed plan line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// Number of planned tests.
    pub count: u32,
    /// For `1..0 # reason`: the reason the whole file was skipped.
    pub skip_all: Option<String>,
}

/// Per-category test counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// `ok` without directive.
    pub passed: u32,
    /// `not ok` without directive.
    pub failed: u32,
    /// Tests with a TODO directive (passing or not).
    pub todo: u32,
    /// TODO tests that unexpectedly passed (a subset of `todo`).
    pub todo_passed: u32,
    /// Tests with a SKIP directive.
    pub skipped: u32,
}

impl Counts {
    /// Adds `other` into `self`.
    pub fn add(&mut self, other: &Counts) {
        self.passed += other.passed;
        self.failed += other.failed;
        self.todo += other.todo;
        self.todo_passed += other.todo_passed;
        self.skipped += other.skipped;
    }
}

/// Everything parsed from one TAP stream.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tap {
    /// The plan, if one was seen.
    pub plan: Option<Plan>,
    /// Top-level tests in order.
    pub tests: Vec<TestLine>,
    /// `Bail out!` reason, if the stream bailed out.
    pub bail_out: Option<String>,
    /// Structural problems found while parsing (duplicate plans, numbers out
    /// of sequence).
    pub errors: Vec<String>,
    /// Non-TAP lines (exception messages, stray prints), at most
    /// [`MAX_OTHER_LINES`].
    pub other: Vec<String>,
    /// Top-level comments not attached to a test (for example `# You failed
    /// 2 tests of 5`).
    pub comments: Vec<String>,
}

/// Cap on stored non-TAP lines.
pub const MAX_OTHER_LINES: usize = 50;
/// Cap on stored diagnostic lines per test.
const MAX_DIAG_LINES: usize = 20;

impl Tap {
    /// Counts the top-level tests by category.
    pub fn counts(&self) -> Counts {
        let mut c = Counts::default();
        for t in &self.tests {
            match &t.directive {
                Some(Directive::Skip(_)) => c.skipped += 1,
                Some(Directive::Todo(_)) => {
                    c.todo += 1;
                    if t.ok {
                        c.todo_passed += 1;
                    }
                }
                None if t.ok => c.passed += 1,
                None => c.failed += 1,
            }
        }
        c
    }

    /// Tests that count as failures.
    pub fn failures(&self) -> impl Iterator<Item = &TestLine> {
        self.tests.iter().filter(|t| t.is_failure())
    }

    /// File-level problems: bail out, missing plan, plan/count mismatch, and
    /// parse errors. Empty for a well-formed stream.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(reason) = &self.bail_out {
            out.push(if reason.is_empty() {
                "bail out".to_string()
            } else {
                format!("bail out: {reason}")
            });
        }
        match &self.plan {
            None => out.push(format!("no plan (ran {})", self.tests.len())),
            Some(p) if p.count as usize != self.tests.len() => {
                out.push(format!("planned {}, ran {}", p.count, self.tests.len()))
            }
            Some(_) => {}
        }
        out.extend(self.errors.iter().cloned());
        out
    }

    /// True if the stream is well-formed and has no failing tests.
    pub fn is_success(&self) -> bool {
        self.problems().is_empty() && self.failures().next().is_none()
    }
}

/// Parses a TAP stream.
pub fn parse(output: &str) -> Tap {
    let mut tap = Tap::default();
    // Failures seen inside an indented subtest, waiting for the parent's
    // summary line. Each entry is (depth, description).
    let mut pending_sub: Vec<(usize, String)> = Vec::new();
    // Subtest names announced by `# Subtest: name`, by depth.
    let mut sub_names: Vec<String> = Vec::new();
    // Whether diag lines at depth 0 attach to the last test.
    let mut attach_diag = false;
    // Deepest subtest level currently open: set by `# Subtest:` (opening the
    // level below it) or by an indented plan/test line; closed by the next
    // top-level test line. Indented comments deeper than this are not
    // subtest output.
    let mut open_depth = 0;

    for raw in output.lines() {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let indent = raw.len() - raw.trim_start_matches(' ').len();
        let depth = indent / 4;
        let line = &raw[indent..];

        if depth > 0 {
            // Subtest output: only remember failures for the excerpt.
            if let Some(name) = line.strip_prefix("# Subtest:") {
                sub_names.truncate(depth);
                sub_names.push(name.trim().to_string());
                open_depth = depth + 1;
                continue;
            }
            if let Some(t) = parse_test_line(line) {
                if !t.ok && t.directive.is_none() {
                    pending_sub.push((depth, t.description));
                }
                open_depth = open_depth.max(depth);
                continue;
            }
            if parse_plan(line).is_some() {
                open_depth = open_depth.max(depth);
                continue;
            }
            if let Some(rest) = line.strip_prefix("Bail out!") {
                tap.bail_out = Some(rest.trim().to_string());
                continue;
            }
            if line.starts_with('#') && depth <= open_depth {
                continue;
            }
            // Not TAP (an indented exception message or data dump): keep it
            // for the excerpt like any other stray output.
            if tap.other.len() < MAX_OTHER_LINES {
                tap.other.push(raw.to_string());
            }
            continue;
        }

        if let Some(t) = parse_test_line(line) {
            let mut t = t;
            if let Some(n) = t.number {
                let expected = tap.tests.len() as u32 + 1;
                if n != expected {
                    tap.errors.push(format!(
                        "test number {n} out of sequence (expected {expected})"
                    ));
                }
            }
            t.subtest_failures = pending_sub
                .drain(..)
                .map(|(d, desc)| subtest_path(&sub_names, d, &desc))
                .collect();
            sub_names.clear();
            open_depth = 0;
            tap.tests.push(t);
            attach_diag = true;
        } else if let Some(plan) = parse_plan(line) {
            if tap.plan.is_some() {
                tap.errors.push("more than one plan".to_string());
            }
            tap.plan = Some(plan);
            attach_diag = false;
        } else if let Some(rest) = line.strip_prefix("Bail out!") {
            tap.bail_out = Some(rest.trim().to_string());
            attach_diag = false;
        } else if let Some(comment) = line.strip_prefix('#') {
            let comment = comment.strip_prefix(' ').unwrap_or(comment);
            if let Some(name) = comment.strip_prefix("Subtest:") {
                sub_names.clear();
                open_depth = 1;
                sub_names.push(name.trim().to_string());
                attach_diag = false;
            } else if attach_diag && !is_summary_comment(comment) {
                let last = tap.tests.last_mut().expect("attach_diag implies a test");
                if last.diag.len() < MAX_DIAG_LINES {
                    last.diag.push(comment.to_string());
                }
            } else {
                tap.comments.push(comment.to_string());
            }
        } else if !line.trim().is_empty() && tap.other.len() < MAX_OTHER_LINES {
            tap.other.push(raw.to_string());
        }
    }
    tap
}

fn subtest_path(names: &[String], depth: usize, desc: &str) -> String {
    let mut parts: Vec<&str> = names.iter().take(depth).map(String::as_str).collect();
    parts.push(desc);
    parts.join(" > ")
}

fn is_summary_comment(c: &str) -> bool {
    c.starts_with("You failed ") || c.starts_with("You planned ") || c.starts_with("Looks like ")
}

/// Parses `1..N` with an optional `# reason`.
fn parse_plan(line: &str) -> Option<Plan> {
    let rest = line.strip_prefix("1..")?;
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 {
        return None;
    }
    let count: u32 = rest[..digits].parse().ok()?;
    let tail = rest[digits..].trim();
    if !tail.is_empty() && !tail.starts_with('#') {
        return None;
    }
    let skip_all = (count == 0).then(|| {
        let reason = tail.trim_start_matches('#').trim();
        let reason = strip_prefix_ci(reason, "skipped:")
            .or_else(|| strip_prefix_ci(reason, "skip"))
            .unwrap_or(reason);
        reason.trim().to_string()
    });
    Some(Plan { count, skip_all })
}

/// Parses `ok`/`not ok` lines. Returns `None` for anything else.
fn parse_test_line(line: &str) -> Option<TestLine> {
    let (ok, rest) = if let Some(r) = line.strip_prefix("not ok") {
        (false, r)
    } else if let Some(r) = line.strip_prefix("ok") {
        (true, r)
    } else {
        return None;
    };
    // `ok` must be a whole word.
    if rest.chars().next().is_some_and(|c| !c.is_whitespace()) {
        return None;
    }
    let rest = rest.trim_start();
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let number = if digits > 0 {
        rest[..digits].parse().ok()
    } else {
        None
    };
    let rest = rest[digits..].trim_start();
    let rest = rest.strip_prefix('-').map(str::trim_start).unwrap_or(rest);

    let (desc, directive) = split_directive(rest);
    Some(TestLine {
        ok,
        number,
        description: unescape(desc.trim_end()),
        directive,
        diag: Vec::new(),
        subtest_failures: Vec::new(),
    })
}

/// Splits `desc # TODO reason` at the last unescaped `#` that starts a
/// TODO/SKIP directive.
fn split_directive(s: &str) -> (&str, Option<Directive>) {
    let bytes = s.as_bytes();
    let mut i = bytes.len();
    while i > 0 {
        i -= 1;
        if bytes[i] != b'#' || (i > 0 && bytes[i - 1] == b'\\') {
            continue;
        }
        let after = s[i + 1..].trim_start();
        if let Some(r) = strip_prefix_ci(after, "todo") {
            return (&s[..i], Some(Directive::Todo(r.trim().to_string())));
        }
        if let Some(r) = strip_prefix_ci(after, "skip") {
            return (&s[..i], Some(Directive::Skip(r.trim().to_string())));
        }
    }
    (s, None)
}

/// Case-insensitive prefix strip for ASCII `prefix`; the match must end at a
/// non-alphanumeric character.
fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let rest = &s[prefix.len()..];
    if prefix.ends_with(|c: char| c.is_alphanumeric())
        && rest.starts_with(|c: char| c.is_alphanumeric())
    {
        return None;
    }
    Some(rest)
}

fn unescape(s: &str) -> String {
    s.replace("\\#", "#")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Captured from Rakudo's Test module (`raku t1.raku`).
    const RAKUDO: &str = "1..6
ok 1 - first
not ok 2 - second  \\# hash
# Failed test 'second  \\# hash'
# at /tmp/t1.raku line 4
# expected: '3'
#      got: '2'
not ok 3 - todo one # TODO not yet
# Failed test 'todo one'
# at /tmp/t1.raku line 6
ok 4 - # SKIP no reason
# Subtest: sub
    1..2
    ok 1 - a
    not ok 2 - b
    # Failed test 'b'
    # You failed 1 test of 2
not ok 5 - sub
# Failed test 'sub'
not ok 6 - deep
# Failed test 'deep'
# expected: $[1, 3]
#      got: $[1, 2]
# You failed 3 tests of 6
";

    #[test]
    fn parses_rakudo_output() {
        let tap = parse(RAKUDO);
        assert_eq!(
            tap.plan,
            Some(Plan {
                count: 6,
                skip_all: None
            })
        );
        assert_eq!(tap.tests.len(), 6);
        assert_eq!(
            tap.counts(),
            Counts {
                passed: 1,
                failed: 3,
                todo: 1,
                todo_passed: 0,
                skipped: 1
            }
        );
        assert_eq!(tap.tests[1].description, "second  # hash");
        assert_eq!(
            tap.tests[1].diag,
            [
                "Failed test 'second  \\# hash'",
                "at /tmp/t1.raku line 4",
                "expected: '3'",
                "     got: '2'"
            ]
        );
        assert_eq!(
            tap.tests[2].directive,
            Some(Directive::Todo("not yet".into()))
        );
        assert_eq!(
            tap.tests[3].directive,
            Some(Directive::Skip("no reason".into()))
        );
        assert_eq!(tap.tests[3].description, "");
        assert_eq!(tap.tests[4].subtest_failures, ["sub > b"]);
        assert_eq!(tap.comments, ["You failed 3 tests of 6"]);
        assert!(tap.problems().is_empty());
        assert!(!tap.is_success());
        let failing: Vec<_> = tap.failures().map(|t| t.number.unwrap()).collect();
        assert_eq!(failing, [2, 5, 6]);
    }

    #[test]
    fn success_and_trailing_plan() {
        let tap = parse("ok 1 - a\nok 2\n1..2\n");
        assert!(tap.is_success());
        assert_eq!(tap.tests[1].description, "");
    }

    #[test]
    fn plan_mismatch_and_exception() {
        let tap = parse("1..3\nok 1 - \nboom\n  in block <unit> at -e line 1\n\n# You planned 3 tests, but ran 1\n");
        assert_eq!(tap.problems(), ["planned 3, ran 1"]);
        assert_eq!(tap.other, ["boom", "  in block <unit> at -e line 1"]);
        assert!(!tap.is_success());
    }

    #[test]
    fn missing_plan() {
        let tap = parse("ok 1\n");
        assert_eq!(tap.problems(), ["no plan (ran 1)"]);
    }

    #[test]
    fn bail_out() {
        let tap = parse("1..2\nok 1\nBail out! no network\n");
        assert_eq!(tap.bail_out.as_deref(), Some("no network"));
        assert_eq!(tap.problems(), ["bail out: no network", "planned 2, ran 1"]);
    }

    #[test]
    fn skip_all_plan() {
        let tap = parse("1..0 # Skipped: nope\n");
        assert_eq!(
            tap.plan,
            Some(Plan {
                count: 0,
                skip_all: Some("nope".into())
            })
        );
        assert!(tap.is_success());
        let tap = parse("1..0 # SKIP no threads\n");
        assert_eq!(tap.plan.unwrap().skip_all.as_deref(), Some("no threads"));
    }

    #[test]
    fn out_of_sequence_numbers() {
        let tap = parse("1..2\nok 1\nok 3\n");
        assert_eq!(
            tap.problems(),
            ["test number 3 out of sequence (expected 2)"]
        );
    }

    #[test]
    fn duplicate_plan() {
        let tap = parse("1..1\nok 1\n1..1\n");
        assert_eq!(tap.problems(), ["more than one plan"]);
    }

    #[test]
    fn todo_passed_counts() {
        let tap = parse("1..2\nok 1 - x # TODO later\nok 2 - y # todo\n");
        assert_eq!(tap.counts().todo, 2);
        assert_eq!(tap.counts().todo_passed, 2);
        assert!(tap.is_success());
    }

    #[test]
    fn hash_in_description_is_not_a_directive() {
        let tap = parse("1..1\nok 1 - a # comment\nnot ok 2 - todos # TODOs\n");
        assert_eq!(tap.tests[0].directive, None);
        assert_eq!(tap.tests[0].description, "a # comment");
        // `TODOs` is not the TODO directive.
        assert_eq!(tap.tests[1].directive, None);
    }

    #[test]
    fn not_a_test_line() {
        let tap = parse("okay\nnot okay\n");
        assert!(tap.tests.is_empty());
        assert_eq!(tap.other, ["okay", "not okay"]);
    }

    #[test]
    fn nested_subtests() {
        let out = "1..1
# Subtest: outer
    1..1
    # Subtest: inner
        1..1
        not ok 1 - deepest
    not ok 1 - inner
not ok 1 - outer
";
        let tap = parse(out);
        assert_eq!(tap.tests.len(), 1);
        assert_eq!(
            tap.tests[0].subtest_failures,
            ["outer > inner > deepest", "outer > inner"]
        );
    }

    #[test]
    fn indented_non_tap_output_is_kept() {
        let out = "1..2
# Subtest: s
    1..1
    not ok 1 - x
    # Failed test 'x'
not ok 1 - s
        Died with X::AdHoc
    # not a subtest comment
    {a => 1, b => 2}
ok 2
";
        let tap = parse(out);
        assert_eq!(tap.tests.len(), 2);
        assert_eq!(tap.tests[0].subtest_failures, ["s > x"]);
        assert_eq!(
            tap.other,
            [
                "        Died with X::AdHoc",
                "    # not a subtest comment",
                "    {a => 1, b => 2}"
            ]
        );
        // Old-style subtests without a `# Subtest:` header still open a level.
        let tap = parse("    1..1\n    # diag\n    not ok 1 - y\nnot ok 1 - z\n1..1\n");
        assert_eq!(tap.tests[0].subtest_failures, ["y"]);
        assert!(tap.other.is_empty(), "{:?}", tap.other);
    }

    #[test]
    fn crlf_lines() {
        let tap = parse("1..1\r\nok 1 - a\r\n");
        assert!(tap.is_success());
        assert_eq!(tap.tests[0].description, "a");
    }

    #[test]
    fn counts_add() {
        let mut a = Counts {
            passed: 1,
            failed: 2,
            todo: 3,
            todo_passed: 1,
            skipped: 4,
        };
        a.add(&Counts {
            passed: 1,
            failed: 1,
            todo: 1,
            todo_passed: 1,
            skipped: 1,
        });
        assert_eq!(
            a,
            Counts {
                passed: 2,
                failed: 3,
                todo: 4,
                todo_passed: 2,
                skipped: 5
            }
        );
    }
}
