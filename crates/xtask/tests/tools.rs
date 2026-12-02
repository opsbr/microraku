//! Tests for the shell tools in `tools/`: `summarize-cargo-test` against real
//! cargo output captured in `tests/fixtures/`, and `stop-hook` against fake
//! gate commands in a temporary root.
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn tool(name: &str) -> PathBuf {
    repo().join("tools").join(name)
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

struct Temp(PathBuf);

impl Temp {
    fn new(tag: &str) -> Temp {
        static N: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "xtask-tools-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Temp(p)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn text(o: &Output) -> (String, String, i32) {
    (
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
        o.status.code().unwrap_or(-1),
    )
}

fn summarize(input: &Path, flaky: &str, args: &[&str]) -> (String, i32) {
    let t = Temp::new("sum");
    let flaky_file = t.0.join("flaky-tests.txt");
    fs::write(&flaky_file, flaky).unwrap();
    let out = Command::new("bash")
        .arg(tool("summarize-cargo-test"))
        .args(args)
        .env("MICRORAKU_FLAKY_FILE", &flaky_file)
        .stdin(fs::File::open(input).unwrap())
        .output()
        .unwrap();
    let (stdout, _, code) = text(&out);
    (stdout, code)
}

#[test]
fn summarize_full_output() {
    let (out, code) = summarize(&fixture("cargo-test-full.txt"), "", &[]);
    assert_eq!(code, 1);
    assert_eq!(
        out,
        "FAIL unit:demo-crate:tests::boom  panicked at src/lib.rs:6:25:\n    kaboom\n\
         FAIL unit:demo-crate:tests::wrong_sum  panicked at src/lib.rs:5:55:\n    \
         assertion `left == right` failed: sum is off\n      left: 3\n     right: 4\n\
         # unit: 1 passed, 2 failed, 1 ignored\n"
    );
}

#[test]
fn summarize_quiet_output_with_flaky() {
    let (out, code) = summarize(
        &fixture("cargo-test-quiet.txt"),
        "unit:tests::boom  # flaky\n",
        &[],
    );
    assert_eq!(code, 1);
    assert!(
        out.starts_with("FLAKY unit:tests::boom  panicked at src/lib.rs:6:25:\n"),
        "{out}"
    );
    assert!(out.contains("FAIL unit:tests::wrong_sum"));
    let (out, code) = summarize(&fixture("cargo-test-quiet.txt"), "unit:tests::*\n", &[]);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("FAIL"));
}

#[test]
fn summarize_build_error() {
    let (out, code) = summarize(&fixture("cargo-test-build-error.txt"), "", &[]);
    assert_eq!(code, 1);
    assert!(
        out.starts_with("error[E0277]: cannot add `&str` to `i32`\n --> src/lib.rs:1:43\n"),
        "{out}"
    );
    assert!(out.ends_with("# unit: 0 passed, 0 failed, 0 ignored\n"));
}

#[test]
fn summarize_command_mode() {
    let (out, code) = summarize(
        Path::new("/dev/null"),
        "",
        &["sh", "-c", "echo running; exit 3"],
    );
    assert_eq!(code, 1);
    assert!(
        out.starts_with("FAIL unit:cargo-test  command exited 3"),
        "{out}"
    );
    // A failing command whose only failures are flaky passes.
    let cmd = format!(
        "cat '{}'; exit 101",
        fixture("cargo-test-full.txt").display()
    );
    let (out, code) = summarize(
        Path::new("/dev/null"),
        "unit:demo-crate:*\n",
        &["sh", "-c", &cmd],
    );
    assert_eq!(code, 0, "{out}");
    let (out, code) = summarize(
        Path::new("/dev/null"),
        "",
        &[
            "sh",
            "-c",
            "echo 'test result: ok. 4 passed; 0 failed; 0 ignored'",
        ],
    );
    assert_eq!(
        (out.as_str(), code),
        ("# unit: 4 passed, 0 failed, 0 ignored\n", 0)
    );
}

/// Runs the stop hook in `root` with `gate` as the gate command.
fn stop_hook(root: &Path, gate: &str, extra_env: &[(&str, &str)]) -> (String, i32) {
    let mut cmd = Command::new("bash");
    cmd.arg(tool("stop-hook"))
        .env("MICRORAKU_ROOT", root)
        .env("MICRORAKU_GATE_CMD", gate)
        .env_remove("MICRORAKU_NO_STOP_HOOK")
        .stdin(Stdio::null());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let (_, stderr, code) = text(&cmd.output().unwrap());
    (stderr, code)
}

#[test]
fn stop_hook_noops() {
    let t = Temp::new("hook-noop");
    let marker = t.0.join("ran");
    let gate = format!("touch '{}'; exit 1", marker.display());
    let (_, code) = stop_hook(&t.0, &gate, &[("MICRORAKU_NO_STOP_HOOK", "1")]);
    assert_eq!(code, 0);
    fs::write(t.0.join(".gate-disabled"), "").unwrap();
    let (_, code) = stop_hook(&t.0, &gate, &[]);
    assert_eq!(code, 0);
    assert!(!marker.exists(), "the gate must not run when disabled");
}

#[test]
fn stop_hook_blocks_three_times_then_gives_up() {
    let t = Temp::new("hook-block");
    let gate = "echo 'FAIL spec:t/spec/a.raku  #2 adds'; echo '    - 3'; echo '    + 4'; echo noise; echo '# files: 0 passed, 1 failed'; exit 1";
    for n in 1..=3 {
        let (err, code) = stop_hook(&t.0, gate, &[]);
        assert_eq!(code, 2, "{err}");
        assert!(err.contains(&format!("stop blocked ({n}/3)")), "{err}");
        assert!(
            err.contains("FAIL spec:t/spec/a.raku  #2 adds\n    - 3\n    + 4\n"),
            "{err}"
        );
        assert!(!err.contains("noise"));
        assert_eq!(
            fs::read_to_string(t.0.join(".gate-state")).unwrap().trim(),
            n.to_string()
        );
    }
    let (err, code) = stop_hook(&t.0, gate, &[]);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("agent-blocked.md"));
    let blocked = fs::read_to_string(t.0.join("agent-blocked.md")).unwrap();
    assert!(
        blocked.contains("FAIL spec:t/spec/a.raku  #2 adds"),
        "{blocked}"
    );
    assert!(!t.0.join(".gate-state").exists());
}

#[test]
fn stop_hook_success_resets_counter() {
    let t = Temp::new("hook-ok");
    let (_, code) = stop_hook(&t.0, "echo 'FAIL x:y'; exit 1", &[]);
    assert_eq!(code, 2);
    assert!(t.0.join(".gate-state").exists());
    let (_, code) = stop_hook(&t.0, "exit 0", &[]);
    assert_eq!(code, 0);
    assert!(!t.0.join(".gate-state").exists());
}

/// Keeps the hook from giving up after 3 blocks within one test.
const NO_GIVE_UP: &[(&str, &str)] = &[("MICRORAKU_STOP_HOOK_MAX_BLOCKS", "100")];

#[test]
fn stop_hook_blocks_flaky_lines_when_the_gate_failed() {
    // Flaky-only failures make each gate tool exit 0, so a failing gate with
    // only FLAKY lines means `just` stopped early (here after `unit`): the
    // later stages never ran, and the stop must be blocked.
    let t = Temp::new("hook-flaky");
    let (err, code) = stop_hook(
        &t.0,
        "echo 'FLAKY unit:gc:t'; echo '# unit: 3 passed, 1 failed, 0 ignored'; \
         echo 'error: Recipe `unit` failed on line 25 with exit code 1'; exit 1",
        NO_GIVE_UP,
    );
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("FLAKY unit:gc:t\n"), "{err}");
    assert!(err.contains("error: Recipe `unit` failed"), "{err}");
    assert!(err.contains("--- last lines of gate output:"), "{err}");
    // A later stage failing with a tool error after a FLAKY line blocks too.
    let (err, code) = stop_hook(
        &t.0,
        "echo 'FLAKY unit:gc:t'; echo 'xtask: microraku binary not found'; exit 2",
        NO_GIVE_UP,
    );
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("xtask: microraku binary not found"), "{err}");
    assert!(!err.contains("--- last lines"), "{err}");
    // A compile error alongside flaky lines blocks.
    let (_, code) = stop_hook(
        &t.0,
        "echo 'FLAKY unit:gc:t'; echo 'error[E0308]: mismatched types'; exit 1",
        NO_GIVE_UP,
    );
    assert_eq!(code, 2);
    // Output without any recognisable line falls back to the tail.
    let (err, code) = stop_hook(&t.0, "echo something odd; exit 1", NO_GIVE_UP);
    assert_eq!(code, 2);
    assert!(err.contains("something odd"));
}

#[test]
fn summarize_crashed_test_binary() {
    let expected_crash =
        "FAIL unit:demo-crate:crash  test binary crashed (signal: 6, SIGABRT: process abort signal)\n";
    for name in ["cargo-test-crash-full.txt", "cargo-test-crash-quiet.txt"] {
        // Even with every test failure listed as flaky, a crash blocks.
        let (out, code) = summarize(&fixture(name), "unit:demo-crate:*\n", &[]);
        assert_eq!(code, 1, "{name}: {out}");
        assert!(
            out.starts_with("FLAKY unit:demo-crate:tests::flaky_one  panicked at"),
            "{name}: {out}"
        );
        assert!(out.contains(expected_crash), "{name}: {out}");
        assert!(
            out.ends_with("# unit: 2 passed, 1 failed, 0 ignored\n"),
            "{name}: {out}"
        );
    }
    // Only cargo's error lines (the binary died before printing anything).
    let t = Temp::new("crash");
    let input = t.0.join("in.txt");
    fs::write(
        &input,
        "error: test failed, to rerun pass `-p gc --lib`\n\nCaused by:\n  process didn't exit \
         successfully: `/x/target/debug/deps/gc-0123abcd` (signal: 11, SIGSEGV: invalid memory \
         reference)\nerror: doctest failed, to rerun pass `-p hal --doc`\n",
    )
    .unwrap();
    let (out, code) = summarize(&input, "", &[]);
    assert_eq!(code, 1, "{out}");
    assert_eq!(
        out,
        "FAIL unit:gc:lib  test binary crashed (signal: 11, SIGSEGV: invalid memory reference)\n\
         FAIL unit:hal:doc  test binary failed without a failing test\n\
         # unit: 0 passed, 0 failed, 0 ignored\n"
    );
}
