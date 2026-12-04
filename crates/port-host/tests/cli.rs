//! End-to-end tests of the `microraku` binary (the CLI contract the xtask
//! tooling relies on).

use std::io::Write;
use std::process::{Command, Output, Stdio};

fn bin() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_microraku"));
    c.env_remove("MICRORAKU_GC_STRESS");
    c.env_remove("MICRORAKU_PRELUDE_DIR");
    c
}

fn run(args: &[&str]) -> Output {
    bin().args(args).output().expect("run microraku")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn tmp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("microraku-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

#[test]
fn say_one_probe() {
    let o = run(&["-e", "say 1"]);
    assert_eq!(stdout(&o), "1\n");
    assert!(o.status.success());
}

#[test]
fn runs_a_file_and_formats_like_rakudo() {
    let f = tmp("prog.raku");
    std::fs::write(
        &f,
        "say 0.1 + 0.2;\nsay 1e3;\nsay 3/2;\nsay [1, (2, 3)];\nsay {b => 2, a => 1};\n",
    )
    .unwrap();
    let o = run(&[f.to_str().unwrap()]);
    assert_eq!(
        stdout(&o),
        "0.30000000000000004\n1000\n1.5\n[1 (2 3)]\n{a => 1, b => 2}\n"
    );
    assert!(o.status.success());
}

#[test]
fn uncaught_exception_exits_1_with_message() {
    let o = run(&["-e", "say 'before';\ndie 'boom'"]);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(stdout(&o), "before\n");
    let e = stderr(&o);
    assert!(e.starts_with("boom\n"), "{e}");
    assert!(e.contains("in block <unit> at -e line 2"), "{e}");
}

#[test]
fn user_exception_message_is_used() {
    let o = run(&[
        "-e",
        "class X::Mine is Exception { method message { 'custom!' } }; X::Mine.new.throw",
    ]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).starts_with("custom!"), "{}", stderr(&o));
}

#[test]
fn compile_error_is_reported() {
    let o = run(&["-e", "say $undeclared"]);
    assert_eq!(o.status.code(), Some(1));
    let e = stderr(&o);
    assert!(e.contains("===SORRY!==="), "{e}");
    assert!(e.contains("Variable '$undeclared' is not declared"), "{e}");
}

#[test]
fn exit_code_is_propagated() {
    let o = run(&["-e", "say 'x'; exit 3; say 'not reached'"]);
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(stdout(&o), "x\n");
}

#[test]
fn stats_print_json() {
    let o = run(&["--stats", "-e", "my @a = 1..1000"]);
    let e = stderr(&o);
    assert!(e.contains("\"peak_bytes\": "), "{e}");
    assert!(e.contains("\"collections\": "), "{e}");
    assert!(e.contains("\"max_pause_us\": "), "{e}");
}

#[test]
fn heap_limit_out_of_memory_is_an_exception() {
    let o = run(&[
        "--heap-limit",
        "65536",
        "-e",
        "my @a; @a.push($_ ~ 'x') for ^100000",
    ]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("Out of memory"), "{}", stderr(&o));
    // And it can be caught.
    let o = run(&[
        "--heap-limit",
        "65536",
        "-e",
        "my $r = try { my @a; @a.push($_ ~ 'x') for ^100000; 1 }; say $!.message",
    ]);
    assert_eq!(stdout(&o), "Out of memory\n");
}

#[test]
fn gc_stress_mode_runs() {
    let o = bin()
        .env("MICRORAKU_GC_STRESS", "1")
        .args(["--stats", "-e", "my %h; %h{$_} = [$_] for ^50; say %h<49>"])
        .output()
        .unwrap();
    assert_eq!(stdout(&o), "[49]\n");
    // Stress mode collects before every allocation after start-up (the
    // bootstrap of the builtin classes runs unstressed).
    let e = stderr(&o);
    let collections: u64 = field(&e, "collections");
    assert!(collections > 100, "{e}");
}

fn field(json: &str, name: &str) -> u64 {
    let key = format!("\"{name}\": ");
    let i = json.find(&key).unwrap() + key.len();
    json[i..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap()
}

#[test]
fn compile_and_run_image() {
    let src = tmp("img.raku");
    std::fs::write(&src, "sub f($x) { $x * 2 }\nsay f(21);\nsay 'done';\n").unwrap();
    let img = tmp("img.mrbc");
    let o = run(&[
        "--compile",
        src.to_str().unwrap(),
        "-o",
        img.to_str().unwrap(),
    ]);
    assert!(o.status.success(), "{}", stderr(&o));
    let o = run(&["--run-image", img.to_str().unwrap()]);
    assert_eq!(stdout(&o), "42\ndone\n");
    // With a precompiled prelude bundle instead of the built-in one.
    let pre = tmp("prelude.mrbc");
    let o = run(&["--compile-prelude", "-o", pre.to_str().unwrap()]);
    assert!(o.status.success(), "{}", stderr(&o));
    let o = run(&[
        "--no-prelude",
        "--run-image",
        pre.to_str().unwrap(),
        "--run-image",
        img.to_str().unwrap(),
    ]);
    assert_eq!(stdout(&o), "42\ndone\n", "{}", stderr(&o));
    // A corrupted image is rejected by the verifier.
    let mut bytes = std::fs::read(&img).unwrap();
    let n = bytes.len();
    bytes[n / 2] ^= 0x40;
    let bad = tmp("bad.mrbc");
    std::fs::write(&bad, &bytes).unwrap();
    let o = run(&["--run-image", bad.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("checksum"), "{}", stderr(&o));
}

#[test]
fn repl_keeps_lexicals_and_survives_errors() {
    let mut child = bin()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            b"my $x = 20;\nsub f($n) {\n  $n + $x\n}\ndie 'oops';\nsay $undeclared;\nsay f(22);\n",
        )
        .unwrap();
    let o = child.wait_with_output().unwrap();
    let out = stdout(&o);
    assert!(out.contains("42\n"), "{out}");
    let err = stderr(&o);
    assert!(err.contains("oops"), "{err}");
    assert!(err.contains("not declared"), "{err}");
    assert!(o.status.success());
}

#[test]
fn begin_and_constants_run_at_compile_time() {
    let o = run(&[
        "-e",
        "constant C = (1..4).map(* * 2).sum; say C; say BEGIN { 6 * 7 }",
    ]);
    assert_eq!(stdout(&o), "20\n42\n", "{}", stderr(&o));
}

#[test]
fn deep_recursion_fits_the_default_heap() {
    let o = run(&[
        "-e",
        "sub r($n) { $n == 0 ?? 0 !! 1 + r($n - 1) }; say r(10_000)",
    ]);
    assert_eq!(stdout(&o), "10000\n", "{}", stderr(&o));
}

#[test]
fn prelude_dir_override() {
    let dir = tmp("prelude");
    std::fs::create_dir_all(&dir).unwrap();
    for s in prelude::SOURCES {
        let mut text = String::from(s.text);
        if s.name == "core.raku" {
            text.push_str("\nsub prelude-marker() { 'from disk' }\n");
        }
        std::fs::write(dir.join(s.name), text).unwrap();
    }
    let o = bin()
        .env("MICRORAKU_PRELUDE_DIR", &dir)
        .args(["-e", "say prelude-marker()"])
        .output()
        .unwrap();
    assert_eq!(stdout(&o), "from disk\n", "{}", stderr(&o));
}

// ---- regressions from the review of the core ------------------------------

/// Runs `-e code` and asserts no Rust panic / abort happened (exit status
/// 0 or 1, never 101 or a signal).
fn no_panic(args: &[&str]) -> Output {
    let o = run(args);
    let err = stderr(&o);
    assert!(
        !err.contains("panicked") && !err.contains("memory allocation of"),
        "{args:?}: {err}"
    );
    assert!(
        matches!(o.status.code(), Some(0 | 1)),
        "{args:?}: {:?} {err}",
        o.status
    );
    o
}

#[test]
fn natives_never_panic_on_hostile_arguments() {
    for code in [
        "put 1..5000",
        "my $r = 1..5000; say \"$r\".chars",
        "say sum((1..2) xx 5000)",
        "say minmax((1..2) xx 3000)",
        "say sum(({a=>1}) xx 3000)",
        "say \"ff\".parse-base(37)",
        "say (-Inf).polymod(-1)",
        "say \"ab\" x Inf",
        "say Inf.is-prime",
        "say sprintf(\"%2000000000d\", 1).chars",
        "say sprintf(\"%*d\", Inf, 1)",
        "say (1..10).roll(1073741823).elems",
        "say (\"ab\" x 100000000).chars",
        "{ try { * + $s } }",
        "my $a = 1; $a = [$a] for ^50000; my $b = 1; $b = [$b] for ^50000; say $a cmp $b",
        "my $a = 1; $a = [$a] for ^100; my $b = 1; $b = [$b] for ^100; say $a eqv $b",
    ] {
        no_panic(&["-e", code]);
    }
}

#[test]
fn deep_structures_throw_instead_of_overflowing() {
    let o = no_panic(&[
        "-e",
        "my $a = 1; $a = [$a] for ^100; my $b = 1; $b = [$b] for ^100; try { say $a eqv $b }; say $!.message",
    ]);
    assert!(stdout(&o).contains("nested too deeply"), "{}", stdout(&o));
}

#[test]
fn tiny_heap_is_a_clean_error() {
    let o = run(&["--heap-limit", "16384", "-e", "say 1"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(stderr(&o).contains("at least"), "{}", stderr(&o));
}

#[test]
fn test_module_reports_failures_and_exit_codes() {
    let cases: &[(&str, i32, &str)] = &[
        (
            "use Test; plan 3; ok 1;",
            255,
            "# You planned 3 tests, but ran 1",
        ),
        (
            "use Test; plan 2; ok 0; ok 0;",
            2,
            "# You failed 2 tests of 2",
        ),
        (
            "use Test; ok 1; ok 0; done-testing;",
            1,
            "# You failed 1 test of 2",
        ),
        (
            "use Test; plan 1; ok 1; ok 1;",
            255,
            "# You planned 1 test, but ran 2",
        ),
        (
            "use Test; plan 2; ok 1; die 'x'",
            255,
            "# You planned 2 tests, but ran 1",
        ),
        ("use Test; ok 0; exit 3;", 3, "# Failed test"),
        ("use Test; plan 1; ok 1;", 0, ""),
    ];
    for &(code, rc, msg) in cases {
        let o = run(&["-e", code]);
        assert_eq!(o.status.code(), Some(rc), "{code}: {}", stderr(&o));
        assert!(stderr(&o).contains(msg), "{code}: {}", stderr(&o));
    }
}

#[test]
fn end_phasers_run_last_registered_first() {
    let o = run(&[
        "-e",
        "END { say 'e1' }; END { say 'e2' }; say 'main'; exit 4",
    ]);
    assert_eq!(stdout(&o), "main\ne2\ne1\n");
    assert_eq!(o.status.code(), Some(4));
    let o = run(&["-e", "say 1; END { say 'end' }; die 'boom'"]);
    assert_eq!(stdout(&o), "1\nend\n");
    assert_eq!(o.status.code(), Some(1));
}

#[test]
fn stdout_and_stderr_keep_program_order() {
    let o = bin()
        .args(["-e", "note 'a'; say 'b'; note 'c'; say 'd'"])
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    // Each stream on its own is complete; interleaving is checked through
    // a shell that merges them.
    assert_eq!(stdout(&o), "b\nd\n");
    let sh = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "{} -e \"note 'a'; say 'b'; note 'c'; say 'd'\" 2>&1",
            env!("CARGO_BIN_EXE_microraku")
        ))
        .env_remove("MICRORAKU_GC_STRESS")
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&sh.stdout), "a\nb\nc\nd\n");
}

#[test]
fn fail_at_mainline_dies() {
    let o = run(&["-e", "fail 'top'"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("top"));
}

#[test]
fn repl_redeclaration_reuses_global_slots() {
    let mut child = bin()
        .args(["--heap-limit", "200000"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = String::new();
    for _ in 0..16 {
        input.push_str("my @a = ^4000; say @a.elems;\n");
    }
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let o = child.wait_with_output().unwrap();
    assert_eq!(stdout(&o).matches("4000\n").count(), 16, "{}", stderr(&o));
    assert!(!stderr(&o).contains("Out of memory"), "{}", stderr(&o));
}

#[test]
fn repl_survives_compiler_errors_in_nested_code() {
    let mut child = bin()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"my $x = 41;\n{ try { * + $s } }\nsay $x + 1;\n")
        .unwrap();
    let o = child.wait_with_output().unwrap();
    assert!(stdout(&o).contains("42\n"), "{}", stderr(&o));
    assert!(!stderr(&o).contains("panicked"), "{}", stderr(&o));
}

#[test]
fn rust_heap_stays_small_for_big_data() {
    // Big data lives on the GC heap; the Rust heap (~43 KB free on the
    // board once a VM has booted) only holds small temporaries.
    for code in [
        "put 1..5000",
        "my @a = ^10000; say @a.elems",
        "say (\"x\" x 30000).uc.chars",
        "my $s = (\"ab,\") x 5000; say $s.split(\",\").elems",
        "my @a = (^2000).map({ (^1000).pick }); say @a.sort.elems",
        "my @a = ^3000; put @a",
        // String natives that used to copy or build through the Rust heap.
        "say (1..5000).join(\",\").chars",
        "say ('ab' x 5000).flip.chars",
        "say ('ab' x 5000).substr(1, 9000).chars",
        "say ('ab' x 5000).index('ba', 8000)",
        "say ('ab' x 5000).rindex('ab')",
        "say ('ab' x 5000).contains('bab')",
        "say ('ab' x 5000).indices('ab').elems",
    ] {
        let o = run(&["--rust-heap-limit", "8192", "--stats", "-e", code]);
        assert!(o.status.success(), "{code}: {}", stderr(&o));
        assert!(
            field(&stderr(&o), "rust_heap_peak_bytes") < 8192,
            "{code}: {}",
            stderr(&o)
        );
    }
}

#[test]
fn rust_heap_limit_aborts_like_the_board() {
    // .raku still builds its text in a Rust String.
    let o = run(&[
        "--rust-heap-limit",
        "1000",
        "-e",
        "my @a = 1..3000; say @a.raku.chars",
    ]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("memory allocation of"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn loading_a_big_program_counts_and_fails_cleanly() {
    // Verifying and linking an image allocates Rust-heap tables (bitmaps
    // over the image, global links, inline caches). The host counts them
    // like a board does, and a board too small for them refuses the image
    // with an error instead of aborting (it used to abort the firmware at
    // every boot when the program was installed).
    let mut src = String::new();
    for i in 0..3000 {
        src.push_str(&format!("say \"line {i} of a long program\";\n"));
    }
    let f = tmp("huge.raku");
    std::fs::write(&f, &src).unwrap();
    let f = f.to_str().unwrap();
    let o = run(&["--rust-heap-limit", "32768", "--stats", f]);
    assert!(o.status.success(), "{}", stderr(&o));
    let peak = field(&stderr(&o), "rust_heap_peak_bytes");
    assert!(peak > 6000, "the verifier's bitmap is counted: {peak}");
    let o = run(&["--rust-heap-limit", "1024", f]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    assert!(
        stderr(&o).contains("not enough RAM to load the image"),
        "{}",
        stderr(&o)
    );
    assert!(
        !stderr(&o).contains("memory allocation of"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn compiling_for_another_chip() {
    // Compile-time code that declares an MMIO class compiles for either
    // chip: the evaluator's image is chip-neutral (M6 review).
    let src = tmp("chip-const.raku");
    std::fs::write(
        &src,
        "use Board;\n\
         constant N = do { class S is repr('MMIO') is address(0xD000_0000) { has uint32 $.cpuid }; 42 };\n\
         constant C = Board::chip();\n\
         say N, ' ', C, ' ', Board::chip();\n",
    )
    .unwrap();
    let img = tmp("chip-const.mrbc");
    for chip in ["rp2040", "rp2350"] {
        let o = run(&[
            "--compile",
            src.to_str().unwrap(),
            "-o",
            img.to_str().unwrap(),
            "--chip",
            chip,
        ]);
        assert!(o.status.success(), "{chip}: {}", stderr(&o));
        // `Board::chip()` in a constant runs while the program is
        // compiled and answers for the target (ADR 0016 D6); at run time
        // it is the chip the image runs on (here the host's simulated
        // RP2350).
        let o = run(&["--run-image", img.to_str().unwrap()]);
        let want = format!("42 {chip} rp2350\n");
        assert_eq!(stdout(&o), want, "{}", stderr(&o));
    }
    // An unknown chip is refused, and --chip needs --compile.
    let o = run(&[
        "--compile",
        src.to_str().unwrap(),
        "-o",
        img.to_str().unwrap(),
        "--chip",
        "rp2305",
    ]);
    assert_eq!(o.status.code(), Some(2));
    assert!(stderr(&o).contains("unknown chip 'rp2305'"), "{}", stderr(&o));
    let o = run(&["--chip", "rp2040", "-e", "say 1"]);
    assert_eq!(o.status.code(), Some(2));
    // An image whose MMIO is another chip's: the host says it simulates
    // the RP2350, not that it is a board.
    let mmio = tmp("chip-mmio.raku");
    std::fs::write(
        &mmio,
        "class S is repr('MMIO') is address(0xD000_0000) { has uint32 $.cpuid }\nsay S.new.cpuid;\n",
    )
    .unwrap();
    let o = run(&[
        "--compile",
        mmio.to_str().unwrap(),
        "-o",
        img.to_str().unwrap(),
        "--chip",
        "rp2040",
    ]);
    assert!(o.status.success(), "{}", stderr(&o));
    let o = run(&["--run-image", img.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        stderr(&o).contains("registers of the rp2040 (compiled for it); this microraku simulates the rp2350's"),
        "{}",
        stderr(&o)
    );
}

/// The repository root (tests run in the crate's directory).
fn repo_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn print_allocs_matches_its_golden_file() {
    // ADR 0015 D6: the report of the fixture, pinned; a linked module's
    // sites carry its own file name. `--print-allocs` compiles without
    // running, so nothing the program prints appears.
    let root = repo_root();
    let o = bin()
        .current_dir(&root)
        .args([
            "-I",
            "t/print-allocs/lib",
            "--print-allocs=all",
            "t/print-allocs/allocs.raku",
        ])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    let want = std::fs::read_to_string(root.join("t/print-allocs/allocs.txt")).unwrap();
    assert_eq!(
        stdout(&o),
        want,
        "regenerate t/print-allocs/allocs.txt if intended"
    );
    // Without `=all`: only the `always` sites.
    let o = bin()
        .current_dir(&root)
        .args([
            "-I",
            "t/print-allocs/lib",
            "--print-allocs",
            "t/print-allocs/allocs.raku",
        ])
        .output()
        .unwrap();
    let always: String = want
        .lines()
        .filter(|l| l.ends_with(" always"))
        .map(|l| format!("{l}\n"))
        .collect();
    assert_eq!(stdout(&o), always);
}

#[test]
fn print_allocs_runs_on_every_spec_file() {
    let root = repo_root();
    let mut n = 0;
    for e in std::fs::read_dir(root.join("t/spec")).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_none_or(|x| x != "raku") {
            continue;
        }
        let o = bin()
            .current_dir(&root)
            .arg("--print-allocs=all")
            .arg(&p)
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(0), "{}: {}", p.display(), stderr(&o));
        n += 1;
    }
    assert!(n > 50);
}

/// `--disasm` of `src`: (its `; ...` note lines, the whole listing).
fn disasm_notes(name: &str, src: &str) -> (Vec<String>, String) {
    let f = tmp(name);
    std::fs::write(&f, src).unwrap();
    let o = run(&["--disasm", f.to_str().unwrap()]);
    let err = stderr(&o);
    let notes = err
        .lines()
        .filter(|l| l.starts_with("; "))
        .map(String::from)
        .collect();
    (notes, err)
}

#[test]
fn disasm_says_why_a_constant_runs_at_run_time() {
    // ADR 0016 D6: one program per reason, each constant's note.
    let cases: &[(&str, &str)] = &[
        ("my $v = 3;\nconstant @T = (^3).map({ $_ * $v });\n", "constant @T at run time: uses $v"),
        ("constant Q = sq(4);\nsub sq($x) { $x * $x }\n", "constant Q at run time: uses &sq (declared later)"),
        ("constant A = B + 1;\nconstant B = 2;\n", "constant A at run time: uses B (declared later)"),
        ("constant @a = [1];\nconstant @b = @a.map(* + 1);\n", "constant @b at run time: uses @a (an Array constant)"),
        ("constant %h = {a => 1};\nconstant @k = %h.keys;\n", "constant @k at run time: uses %h (a Hash constant)"),
        ("class P { }\nconstant R = P.new;\nconstant S = (R, 1);\n", "constant S at run time: uses R (computed at run time)"),
        ("multi m(Int $x) { $x }\nconstant M = m(1);\n", "constant M at run time: uses &m (a multi sub)"),
        ("class Point { has $.x }\nconstant $o = Point.new(x => 1);\n", "constant $o at run time: uses Point"),
        ("constant @R = 1..3;\n", "constant @R at run time: value is a Range (unstorable)"),
        ("constant L = (1..*).map(* * 2);\n", "constant L at run time: value is a lazy Seq (unstorable)"),
        ("constant x = $(1, 2);\n", "constant x at run time: value is an item, `$(...)` (unstorable)"),
        ("class Pt { }\nconstant C = do { my Pt $p; 1 };\n", "constant C at run time: cannot be compiled alone: Undeclared name: Pt"),
    ];
    for (i, (src, want)) in cases.iter().enumerate() {
        let (notes, err) = disasm_notes(&format!("why-{i}.raku"), src);
        assert!(
            notes.iter().any(|n| n.starts_with(&format!("; {want}"))),
            "{i}: {src:?}: notes {notes:?}\n{err}"
        );
    }
    // A file module's sub: not loaded while the program compiles (ADR 0013).
    let lib = tmp("why-lib");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("WhyM.rakumod"), "unit module WhyM;\nsub f is export { 1 }\n").unwrap();
    let f = tmp("why-mod.raku");
    std::fs::write(&f, "use WhyM;\nconstant X = f();\nsay X;\n").unwrap();
    let o = run(&["-I", lib.to_str().unwrap(), "--disasm", f.to_str().unwrap()]);
    assert!(
        stderr(&o).contains("; constant X at run time: uses &f (from a module)"),
        "{}",
        stderr(&o)
    );
    assert_eq!(stdout(&o), "1\n");
    // Earlier constants and subs are seen: no note, and the tables are
    // image data (no `map` call in the program).
    let (notes, err) = disasm_notes(
        "why-none.raku",
        "sub sq($x) { $x * $x }\nconstant N = 3;\nconstant @A = (^N).map({ sq($_) });\n\
         constant @B = @A.map(* + 1);\nsay @B;\n",
    );
    assert!(notes.is_empty(), "{notes:?}");
    assert!(err.contains("List(3)") && !err.contains("\"map\""), "{err}");
}

#[test]
fn compile_time_code_cannot_use_pins() {
    // ADR 0016 D6: on the host as on a board.
    let f = tmp("pins-const.raku");
    std::fs::write(&f, "use Board;\nconstant P = Pin.new(25, :out);\nsay 1;\n").unwrap();
    let o = run(&[f.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        stderr(&o).contains("compile-time code cannot use pins: BEGIN and constant run while the program is compiled"),
        "{}",
        stderr(&o)
    );
    assert_eq!(stdout(&o), "");
    // At run time, and after a constant ran, pins work.
    let o = run(&["-e", "use Board; constant N = 25; my $p = Pin.new(N, :out); $p.high; say 'ok'"]);
    assert_eq!(stdout(&o), "ok\n", "{}", stderr(&o));
}

#[test]
fn recorded_compile_time_divergences() {
    // ADR 0016 D6, known-divergences.txt (the cc0 probes o6, o2, o1, s2).
    let cases: &[(&str, &str)] = &[
        // A sub compiled into the evaluation image has its own `state`
        // (Rakudo: 4).
        (
            "sub g() { state $n = 0; ++$n }\nconstant @A = (^3).map({ g() });\n\
             constant @B = @A.map(* * 10);\nsay @A; say @B; say g();\n",
            "(1 2 3)\n(10 20 30)\n1\n",
        ),
        // A sub closing over a unit variable: the constant runs at run
        // time (Rakudo: 0, the uninitialised value, with a warning).
        ("my $k = 3;\nsub f($x) { $x * $k }\nconstant C = f(2);\nsay C;\n", "6\n"),
        // Later subs and constants: run time (Rakudo: a compile error).
        ("constant Q = sq(4);\nsub sq($x) { $x * $x }\nsay Q;\n", "16\n"),
        ("constant A = B + 1;\nconstant B = 2;\nsay A;\n", "3\n"),
    ];
    for (i, (src, want)) in cases.iter().enumerate() {
        let f = tmp(&format!("diverge-{i}.raku"));
        std::fs::write(&f, src).unwrap();
        let o = run(&[f.to_str().unwrap()]);
        assert_eq!(stdout(&o), *want, "{src}\n{}", stderr(&o));
    }
}

#[test]
fn sealed_boot_objects_hold_constant_tables() {
    // ADR 0016 with ADR 0015 D7: image constants and the heap copies of
    // Array and Hash constants stored into Test's sealed variables, then
    // collections. The TODO lines print what the sealed box holds, so a
    // store that missed the remembered set shows here (and `subtest`'s
    // saved state, a young Array in a sealed one, would be lost): checked
    // as it runs, with a collection before every allocation, in the image
    // stress mode and with both.
    let root = repo_root();
    let want = "1..9\n\
not ok 1 - a sealed box holds image constants and heap copies # TODO $($(5, 10), (1, 2, 3), :led((25, 26)), [[1, [2, 3], $(4, 5)], {:x($[1, 2])}], [1, [2, 3], $(4, 5)], {:x($[1, 2])})\n\
ok 2 - the Array constant grew\n\
ok 3 - the Hash constant grew\n\
# Subtest: inside a subtest\n    1..3\n    ok 1 - the image table\n    ok 2 - the heap copy\n    ok 3 - the Hash copy\n\
ok 4 - inside a subtest\n\
not ok 5 - the box after the subtest # TODO $($(1, 2), 2, (25, 26), [$(1, [2, 3], $(4, 5)), [1, 2]])\n\
ok 6 - the Array constant after collections\n\
ok 7 - an image Map read after collections\n\
ok 8 - an image Pair read after collections\n\
ok 9 - the boot objects are sealed\n";
    let (gc, img) = (("MICRORAKU_GC_STRESS", "1"), ("MICRORAKU_IMAGE_LISTS", "1"));
    for env in [&[][..], &[gc], &[img], &[gc, img]] {
        let o = bin()
            .current_dir(&root)
            .envs(env.iter().copied())
            .arg("t/spec/constant-gc.raku")
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(0), "{env:?}: {}", stderr(&o));
        assert_eq!(stdout(&o), want, "{env:?}");
    }
}
