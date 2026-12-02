//! End-to-end tests of the `xtask` binary in a temporary repository root
//! (`MICRORAKU_ROOT`) with fake `microraku` and reference binaries.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Root(PathBuf);

impl Root {
    fn new(tag: &str) -> Root {
        static N: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "xtask-cli-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Root(p)
    }

    fn write(&self, rel: &str, text: &str) -> PathBuf {
        let p = self.0.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, text).unwrap();
        p
    }

    fn script(&self, rel: &str, body: &str) -> PathBuf {
        let p = self.write(rel, &format!("#!/bin/sh\n{body}\n"));
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    /// Runs `xtask args...` in `cwd` with this root.
    fn xtask(&self, cwd: &Path, args: &[&str], bin: Option<&Path>) -> (String, String, i32) {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_xtask"));
        cmd.args(args)
            .current_dir(cwd)
            .env("MICRORAKU_ROOT", &self.0)
            .env_remove("MICRORAKU_BIN")
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("MICRORAKU_TEST_TIMEOUT")
            .stdin(Stdio::null());
        if let Some(b) = bin {
            cmd.env("MICRORAKU_BIN", b);
        }
        let o = cmd.output().unwrap();
        (
            String::from_utf8_lossy(&o.stdout).into_owned(),
            String::from_utf8_lossy(&o.stderr).into_owned(),
            o.status.code().unwrap_or(-1),
        )
    }

    /// A placeholder `microraku` like the pre-M1 port-host stub.
    fn stub(&self) -> PathBuf {
        self.script(
            "bin/stub",
            "echo 'microraku: not implemented yet' >&2; exit 2",
        )
    }

    /// A fake working `microraku`: answers the `-e 'say 1'` probe, and for a
    /// file prints `<file>.out` if present, else a passing TAP stream. It
    /// fails loudly when the file path does not resolve from its cwd.
    fn working(&self) -> PathBuf {
        self.script(
            "bin/microraku",
            r#"if [ "$1" = -e ]; then echo 1; exit 0; fi
for a in "$@"; do f="$a"; done
[ -f "$f" ] || { echo "no such file: $f (cwd $(pwd))" >&2; exit 1; }
if [ -f "${f%.raku}.out" ]; then cat "${f%.raku}.out"; else echo 1..1; echo ok 1 - fine; fi"#,
        )
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn spec_resolves_relative_paths_from_another_directory() {
    let r = Root::new("spec-rel");
    r.working();
    r.write("t/spec/a.raku", "use Test;\n");
    fs::create_dir_all(r.0.join("sub")).unwrap();
    let (out, err, code) = r.xtask(
        &r.0.join("sub"),
        &["spec", "--bin", "../bin/microraku", "../t/spec/a.raku"],
        None,
    );
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(
        out,
        "# files: 1 passed, 0 failed; tests: 1 passed, 0 failed, 0 todo, 0 skipped\n"
    );
    // Directory arguments too, with the binary from the environment.
    let bin = r.0.join("bin/microraku");
    let (out, err, code) = r.xtask(&r.0.join("sub"), &["spec", "../t/spec"], Some(&bin));
    assert_eq!(code, 0, "{out}{err}");
}

#[test]
fn roast_and_difftest_skip_a_stub_binary() {
    let r = Root::new("stub");
    let stub = r.stub();
    r.write("third_party/roast/fudge", "");
    r.write("t/diff/a.raku", "say 1;\n");
    let rakudo = r.script("bin/rakudo", "echo 1");
    let (out, _, code) = r.xtask(&r.0, &["roast"], Some(&stub));
    assert_eq!(code, 0, "{out}");
    assert!(
        out.starts_with("SKIP roast: microraku not functional yet ("),
        "{out}"
    );
    assert!(out.contains("not implemented yet"), "{out}");
    let rref = format!("rakudo={}", rakudo.display());
    let (out, _, code) = r.xtask(
        &r.0,
        &["difftest", "--no-cache", "--ref", &rref],
        Some(&stub),
    );
    assert_eq!(code, 0, "{out}");
    assert!(
        out.starts_with("SKIP difftest: microraku not functional yet ("),
        "{out}"
    );
    // A working binary runs the comparison.
    r.write("t/diff/a.out", "1\n");
    let working = r.working();
    let (out, err, code) = r.xtask(
        &r.0,
        &["difftest", "--no-cache", "--ref", &rref],
        Some(&working),
    );
    assert_eq!(code, 0, "{out}{err}");
    assert!(
        out.starts_with("# difftest: 1 programs, 1 matched, 0 failed"),
        "{out}"
    );
}

#[test]
fn fudge_checks_side_file_entries() {
    let r = Root::new("side");
    r.write("third_party/roast/fudge", "");
    r.write(
        "third_party/roast/S01/a.t",
        "use Test;\nplan 2;\nok 1, 'a';\nok 2, 'b';\n",
    );
    r.write("third_party/roast/S01/b.t", "use Test;\nplan 1;\nok 1;\n");
    r.write("roast-whitelist.txt", "# M1\n./S01/a.t\n");
    // `./` prefixes are normalised; a non-whitelisted file is a warning.
    r.write(
        "roast-fudges.txt",
        "./S01/a.t 4 skip \"no b\"\nS01/b.t 3 todo \"unused\"\n",
    );
    let (out, err, code) = r.xtask(&r.0, &["fudge"], None);
    assert_eq!(code, 0, "{out}{err}");
    assert!(
        err.contains("warning: roast-fudges.txt:2: `S01/b.t` is not in roast-whitelist.txt"),
        "{err}"
    );
    let fudged = fs::read_to_string(r.0.join("target/roast-fudged/S01/a.t")).unwrap();
    assert!(fudged.contains("#?microraku skip \"no b\"\n"), "{fudged}");
    assert!(fudged.contains("skip(\"no b\", 1);"), "{fudged}");
    // A file missing from the checkout is an error.
    r.write("roast-fudges.txt", "S01/gone.t 1 skip \"x\"\n");
    let (_, err, code) = r.xtask(&r.0, &["fudge"], None);
    assert_eq!(code, 2, "{err}");
    assert!(
        err.contains("roast-fudges.txt:1: `S01/gone.t` does not exist in"),
        "{err}"
    );
}
