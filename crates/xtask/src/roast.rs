//! Roast: fetching the pinned checkout, fudging the whitelisted files, and
//! counting passing tests against the `[roast] passing_min` ratchet.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::fudge::{self, SideDirective};
use crate::idlist::IdList;
use crate::spec::{self, FileRun, RunConfig, Status, Verdict};
use crate::tap::Counts;
use crate::toml;
use crate::util;

/// The pinned roast checkout recorded in `roast.lock`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lock {
    /// Git URL.
    pub url: String,
    /// Full commit hash.
    pub commit: String,
}

/// Parses `roast.lock` (`url = "..."`, `commit = "..."`).
pub fn parse_lock(text: &str) -> Result<Lock, String> {
    let doc = toml::parse(text).map_err(|e| format!("roast.lock: {e}"))?;
    let get = |k: &str| {
        doc.get("", k)
            .and_then(toml::Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("roast.lock: missing `{k}`"))
    };
    let lock = Lock {
        url: get("url")?,
        commit: get("commit")?,
    };
    if lock.commit.len() != 40 || !lock.commit.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("roast.lock: `commit` must be a full 40-digit hash".to_string());
    }
    Ok(lock)
}

/// Renders `roast.lock`.
pub fn render_lock(lock: &Lock) -> String {
    format!(
        "# Pinned Raku/roast checkout used by `cargo run -p xtask -- roast-fetch`.\n\
         # Update with `cargo run -p xtask -- roast-fetch --update` (then re-check\n\
         # roast-fudges.txt anchors and the roast budget).\n\
         url = \"{}\"\ncommit = \"{}\"\n",
        lock.url, lock.commit
    )
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| format!("could not run git: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Resolves the remote's current `HEAD` commit.
pub fn remote_head(url: &str) -> Result<String, String> {
    let out = git(Path::new("."), &["ls-remote", url, "HEAD"])?;
    out.split_whitespace()
        .next()
        .map(str::to_string)
        .ok_or_else(|| format!("git ls-remote {url} HEAD returned nothing"))
}

/// Makes `dest` a shallow checkout of `lock.commit`. Returns a one-line
/// status message.
pub fn fetch(lock: &Lock, dest: &Path) -> Result<String, String> {
    if dest.join(".git").exists() {
        if let Ok(head) = git(dest, &["rev-parse", "HEAD"]) {
            if head == lock.commit {
                return Ok(format!(
                    "roast: {} already at {}",
                    dest.display(),
                    lock.commit
                ));
            }
        }
    } else {
        fs::create_dir_all(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        git(dest, &["init", "--quiet"])?;
    }
    let _ = git(dest, &["remote", "remove", "origin"]);
    git(dest, &["remote", "add", "origin", &lock.url])?;
    git(
        dest,
        &["fetch", "--quiet", "--depth", "1", "origin", &lock.commit],
    )?;
    git(dest, &["checkout", "--quiet", "--detach", "FETCH_HEAD"])?;
    let head = git(dest, &["rev-parse", "HEAD"])?;
    if head != lock.commit {
        return Err(format!(
            "roast: checked out {head}, expected {}",
            lock.commit
        ));
    }
    Ok(format!("roast: fetched {} at {}", lock.url, lock.commit))
}

/// Reads `roast-whitelist.txt`: one roast-relative path per line; `#`
/// starts a comment (milestone headers are comments such as `# M1`).
pub fn parse_whitelist(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .map(util::normalize_rel)
        .collect()
}

/// Checks `roast-fudges.txt` entries against the checkout and the whitelist.
///
/// An entry whose file does not exist in `roast_dir` is an error (a typo, or
/// a file that moved when `roast.lock` was bumped). An entry for a file that
/// is not whitelisted is never applied by `roast`; it is returned as a
/// warning.
pub fn check_side(
    roast_dir: &Path,
    whitelist: &[String],
    side: &[SideDirective],
) -> Result<Vec<String>, String> {
    let mut warnings = Vec::new();
    for d in side {
        if !roast_dir.join(&d.file).is_file() {
            return Err(format!(
                "roast-fudges.txt:{}: `{}` does not exist in {} (typo, or moved upstream?)",
                d.source_line,
                d.file,
                roast_dir.display()
            ));
        }
        if !whitelist.contains(&d.file) {
            warnings.push(format!(
                "roast-fudges.txt:{}: `{}` is not in roast-whitelist.txt; the entry is not used",
                d.source_line, d.file
            ));
        }
    }
    Ok(warnings)
}

/// Fudges `files` (roast-relative) from `roast_dir` into `out_dir`, applying
/// the side-file directives first. Also links `out_dir/packages` to the
/// checkout's `packages` so `$*PROGRAM.parent(2).add('packages/...')` works.
/// Returns the output paths in input order.
pub fn fudge_into(
    roast_dir: &Path,
    out_dir: &Path,
    files: &[String],
    side: &[SideDirective],
    opts: &fudge::Options,
) -> Result<Vec<PathBuf>, String> {
    fs::create_dir_all(out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    link_packages(roast_dir, out_dir);
    let mut out = Vec::with_capacity(files.len());
    for rel in files {
        let src_path = roast_dir.join(rel);
        let src =
            fs::read_to_string(&src_path).map_err(|e| format!("{}: {e}", src_path.display()))?;
        let mine: Vec<&SideDirective> = side.iter().filter(|d| d.file == *rel).collect();
        let src = if mine.is_empty() {
            src
        } else {
            fudge::inject(&src, &mine, &opts.implementation)?
        };
        let fudged = fudge::fudge(&src, opts);
        for w in &fudged.warnings {
            eprintln!("fudge: {rel}: {w}");
        }
        let dest = out_dir.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        fs::write(&dest, fudged.text).map_err(|e| format!("{}: {e}", dest.display()))?;
        out.push(dest);
    }
    Ok(out)
}

fn link_packages(roast_dir: &Path, out_dir: &Path) {
    let link = out_dir.join("packages");
    if link.exists() {
        return;
    }
    #[cfg(unix)]
    {
        let target = util::absolute(&roast_dir.join("packages"));
        let _ = std::os::unix::fs::symlink(target, &link);
    }
}

/// Inputs for [`run_roast`].
#[derive(Clone, Debug)]
pub struct RoastOptions {
    /// Roast checkout.
    pub roast_dir: PathBuf,
    /// Where fudged copies go.
    pub out_dir: PathBuf,
    /// Whitelisted files.
    pub files: Vec<String>,
    /// Side-file directives.
    pub side: Vec<SideDirective>,
    /// Fudge options.
    pub fudge: fudge::Options,
    /// How to run (binary, timeout, jobs).
    pub run: RunConfig,
}

/// Result of a roast run.
#[derive(Clone, Debug)]
pub struct RoastResult {
    /// Per-file runs and verdicts.
    pub files: Vec<(FileRun, Verdict)>,
    /// Summed test counts.
    pub counts: Counts,
}

impl RoastResult {
    /// Passing tests: plain `ok` without TODO or SKIP.
    pub fn passing(&self) -> u32 {
        self.counts.passed
    }
}

/// Fudges and runs the whitelisted files, counting results per test.
/// Side-file problems ([`check_side`]) are an error or a warning on stderr.
pub fn run_roast(opts: &RoastOptions) -> Result<RoastResult, String> {
    for w in check_side(&opts.roast_dir, &opts.files, &opts.side)? {
        eprintln!("warning: {w}");
    }
    let paths = fudge_into(
        &opts.roast_dir,
        &opts.out_dir,
        &opts.files,
        &opts.side,
        &opts.fudge,
    )?;
    let runs = spec::run_files(&opts.run, &paths, &opts.files);
    let none = IdList::default();
    let files: Vec<(FileRun, Verdict)> = runs
        .into_iter()
        .map(|r| {
            let v = spec::judge(&r, "roast", &none);
            (r, v)
        })
        .collect();
    let mut counts = Counts::default();
    for (_, v) in &files {
        counts.add(&v.counts);
    }
    Ok(RoastResult { files, counts })
}

/// Renders the roast report and decides the exit code against
/// `passing_min`.
pub fn report(result: &RoastResult, passing_min: i64) -> (String, i32) {
    let mut out = String::new();
    for (run, v) in &result.files {
        if v.status == Status::Pass {
            continue;
        }
        let c = &v.counts;
        out.push_str(&format!(
            "note roast:{}  {} passed, {} failed, {} todo, {} skipped; {}\n",
            run.id,
            c.passed,
            c.failed,
            c.todo,
            c.skipped,
            spec::failure_summary(run, v)
        ));
    }
    let c = &result.counts;
    let passing = i64::from(result.passing());
    out.push_str(&format!(
        "# roast: {} files; tests: {} passed, {} failed, {} todo, {} skipped\n",
        result.files.len(),
        c.passed,
        c.failed,
        c.todo,
        c.skipped
    ));
    let code = if passing < passing_min {
        out.push_str(&format!(
            "FAIL roast:passing-count  {passing} passing tests < budget passing_min = {passing_min} (a regression)\n"
        ));
        1
    } else {
        out.push_str(&format!(
            "# roast: {passing} passing tests (budget passing_min = {passing_min})\n"
        ));
        if passing > passing_min {
            out.push_str(&format!(
                "# roast: up by {}; raise [roast] passing_min in budgets.toml to {passing} (or rerun with --ratchet)\n",
                passing - passing_min
            ));
        }
        0
    };
    (out, code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::testutil::TempDir;
    use std::time::Duration;

    #[test]
    fn lock_roundtrip() {
        let lock = Lock {
            url: "https://github.com/Raku/roast".into(),
            commit: "8a08413a1609a4a54a1d6e3998d2ae02cde96fc1".into(),
        };
        assert_eq!(parse_lock(&render_lock(&lock)).unwrap(), lock);
        assert!(parse_lock("url = \"x\"\ncommit = \"abc\"\n").is_err());
        assert!(parse_lock("url = \"x\"\n").is_err());
    }

    #[test]
    fn whitelist_parsing() {
        let w = parse_whitelist(
            "# Roast files\n# M1\nS02-types/array.t   # arrays\n\nS03-operators/arith.t\n",
        );
        assert_eq!(w, ["S02-types/array.t", "S03-operators/arith.t"]);
    }

    #[test]
    fn report_ratchet() {
        let result = RoastResult {
            files: vec![],
            counts: Counts {
                passed: 10,
                ..Counts::default()
            },
        };
        let (out, code) = report(&result, 10);
        assert_eq!(code, 0);
        assert!(
            out.ends_with("# roast: 10 passing tests (budget passing_min = 10)\n"),
            "{out}"
        );
        let (out, code) = report(&result, 4);
        assert_eq!(code, 0);
        assert!(out.contains("raise [roast] passing_min in budgets.toml to 10"));
        let (out, code) = report(&result, 11);
        assert_eq!(code, 1);
        assert!(
            out.contains("FAIL roast:passing-count  10 passing tests < budget passing_min = 11")
        );
    }

    #[cfg(unix)]
    #[test]
    fn fudge_and_count_per_test() {
        let t = TempDir::new("roast");
        let roast = t.path().join("roast");
        t.write("roast/packages/Test-Helpers/x", "");
        t.write(
            "roast/S01/a.t",
            "use Test;\nplan 3;\nok 1, 'a';\n#?microraku skip 'nope'\nok 2, 'b';\nok 3, 'c';\n",
        );
        t.write("roast/S01/b.t", "use Test;\nplan 2;\nok 1;\nok 2;\n");
        // Fake interpreter: turns `ok N` statements into TAP, `skip(...)` into
        // a skipped test, and fails test 'c'.
        let bin = t.script(
            "bin/microraku",
            r#"f="$1"; n=0; plan=$(sed -n 's/^plan \([0-9]*\);/\1/p' "$f"); echo "1..$plan"
while IFS= read -r line; do
  case "$line" in
    skip*) n=$((n+1)); echo "ok $n - # SKIP nope";;
    todo*) n=$((n+1)); echo "ok $n # TODO later";;
    "ok 3, 'c';") n=$((n+1)); echo "not ok $n - c";;
    ok*) n=$((n+1)); echo "ok $n";;
  esac
done < "$f""#,
        );
        let side = fudge::parse_side_file("S01/b.t 4 todo \"later\"\n").unwrap();
        let opts = RoastOptions {
            roast_dir: roast.clone(),
            out_dir: t.path().join("out"),
            files: vec!["S01/a.t".into(), "S01/b.t".into()],
            side,
            fudge: fudge::Options {
                env: |_| None,
                ..fudge::Options::default()
            },
            run: RunConfig {
                binary: bin,
                cwd: t.path().to_path_buf(),
                timeout: Duration::from_secs(5),
                jobs: 2,
            },
        };
        let result = run_roast(&opts).unwrap();
        assert_eq!(
            result.counts,
            Counts {
                passed: 2,
                failed: 1,
                todo: 1,
                todo_passed: 1,
                skipped: 1
            }
        );
        assert_eq!(result.passing(), 2);
        let b = fs::read_to_string(t.path().join("out/S01/b.t")).unwrap();
        assert!(
            b.contains("#?microraku todo \"later\"\ntodo(\"later\"); ok 2;"),
            "{b}"
        );
        assert!(t.path().join("out/packages/Test-Helpers/x").exists());
        let (out, code) = report(&result, 2);
        assert_eq!(code, 0);
        assert!(
            out.starts_with("note roast:S01/a.t  1 passed, 1 failed, 0 todo, 1 skipped; #3 c\n"),
            "{out}"
        );
    }

    #[test]
    fn fudge_into_reports_missing_file() {
        let t = TempDir::new("roast-missing");
        let err = fudge_into(
            t.path(),
            &t.path().join("out"),
            &["nope.t".into()],
            &[],
            &fudge::Options::default(),
        )
        .unwrap_err();
        assert!(err.contains("nope.t"));
    }
}
