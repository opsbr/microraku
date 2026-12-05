//! The browser playground's wasm (ADR 0017): its build (D8) and `xtask
//! test-wasm` (D9).
//!
//! **Build** ([`build`]): `cargo rustc --release --target
//! wasm32-unknown-unknown --lib --crate-type cdylib` in `ports/wasm`, with
//! `RUSTFLAGS` set to the path remapping (which also drops the justfile's
//! exported mold link flags, which break a wasm link), `MICRORAKU_PRELUDE`
//! the prelude blob the host build compiled ([`prelude_blob`], rewritten
//! only when it changes); then `wasm-opt` with the
//! features named (a stripped `target_features` section would otherwise
//! break it) into `target/wasm/microraku.wasm`. The build fails if the
//! wasm contains a builder's absolute path ([`absolute_paths`]). Without
//! `wasm-opt` on `PATH` the wasm is copied unoptimised and has no size.
//!
//! **Test** ([`test_wasm`]), under node (the flake's; a test runtime only):
//!
//! * spec: every `t/spec` file but those in `wasm-skip.txt`, through the
//!   spec runner with `tools/microraku-wasm` as the binary (virtual time,
//!   in parallel);
//! * transcripts: every board transcript, typed and pasted, by `microraku
//!   --board unix:SOCKET --repl-transcripts` (`tether::transcript::
//!   run_board`) against `tools/wasm-console.mjs` serving the board on a
//!   socket (real time); those that need an installed program
//!   (`# installed: NAME`) again on a board that installed
//!   `examples/NAME` from source (`FLAKY` instead of `FAIL` when listed in
//!   `flaky-tests.txt` as `repl:wasm:<file> (typed|pasted)`);
//! * examples: `examples/*.raku` print what the host prints, with the same
//!   exit status;
//! * real time: `sleep 0.2` takes 0.2–2 s, a Stop of `loop { }` prints
//!   `Interrupted` (exit 130), a 1 s toggle loop keeps the Rust heap's peak
//!   under 256 KiB (`FLAKY` instead of `FAIL` when listed in
//!   `flaky-tests.txt` as `wasm:<name>`);
//! * Worker (D9): `tools/wasm-worker-check.mjs` runs the page's
//!   `web/worker.js` under node's `worker_threads` (a shim for the
//!   Worker's globals) and `web/control.js` as the page: `mr_step` calls
//!   while a program sleeps and 100 keys arrive, a 5 s toggle loop's Rust
//!   heap peak and duty, a 1 M-line `say` flood's unacknowledged output,
//!   the Stop handshake, a Run during a running job (and one while the
//!   page renders nothing), Stop cancelling a queued Run, the power cycle
//!   after a Stop of compile-time code, a flood of long lines, a large
//!   paste and programs too large for the board, long sleeps that must not
//!   poll, Reset not counting as a paused clock, the idle Rust heap,
//!   fast-forward waiting for a button, a crash keeping its output, a
//!   blocked page not causing a power cycle, a crash ending the run (the
//!   page told, the notice kept), a crash loop halting, and an installed
//!   program surviving a panic through the flash mirror; then the
//!   scheduler's checks again with node's own MessageChannel;
//! * terminal: `tools/wasm-term-check.mjs` runs `web/term.js` against a
//!   DOM stub (`tools/wasm-dom-stub.mjs`): a `say` flood in about 80
//!   chunk elements with every kept line right, empty lines and notes
//!   across chunks, thrown-away output ending a half-drawn line, long
//!   lines wrap, at most 128 KiB rendered and acknowledged per frame, the
//!   control keys by key and by position;
//! * panel: `tools/wasm-panel-check.mjs` runs `web/panel.js` against the
//!   same stub: Hold drives the pin, presses and Hold combine, a pin
//!   without a pull is a switch, the "no pins" line hides (and
//!   `style.css`'s `[hidden]` rule wins);
//! * compile peaks (D7): the guarded Rust heap's peak while each spec file
//!   and example compiles on the board, against the Pico 2's contract.
//!
//! Every child process gets `MICRORAKU_WASM` set to the wasm just built,
//! so a stale value in the environment cannot make it test another file.
//!
//! Output follows the crate's conventions (`FAIL`, `# ` summaries); the
//! size and the times of each part are printed, the ceilings of D8
//! checked. With `--gate` only the build, the spec files and the
//! transcripts run (`just test-host`, when node is on `PATH`: D9's rule,
//! 1.9 s warm at step 4).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::diff;
use crate::idlist::IdList;
use crate::runner;
use crate::spec;
use crate::util;

/// D8's design ceilings: the wasm after `wasm-opt` (1.125 MiB), and
/// gzipped (460 KiB). Raised on 2026-12-04 from 1 MiB and 400 KiB (ADR
/// 0017's M8 status notes: M6-M7 core growth, not the playground).
pub const CEILING_BYTES: u64 = 1_179_648;
/// See [`CEILING_BYTES`].
pub const CEILING_GZIP_BYTES: u64 = 471_040;

/// The `wasm-opt` command of D8 (binaryen 133).
pub const WASM_OPT_FLAGS: &[&str] = &[
    "-Oz",
    "--enable-bulk-memory",
    "--enable-bulk-memory-opt",
    "--enable-nontrapping-float-to-int",
    "--enable-sign-ext",
    "--enable-mutable-globals",
    "--enable-multivalue",
    "--enable-reference-types",
    "--strip-debug",
    "--strip-producers",
    "--strip-target-features",
];

/// Byte strings no published wasm may contain (D8).
pub const FORBIDDEN_PATHS: &[&str] = &["/home/", "/tmp/", "/nix/store/"];

/// A built wasm.
#[derive(Clone, Debug)]
pub struct WasmBuild {
    /// `target/wasm/microraku.wasm`.
    pub path: PathBuf,
    /// `wasm-opt` ran.
    pub optimised: bool,
    /// Its size.
    pub bytes: u64,
    /// `gzip -9n` of it, when `gzip` is on `PATH`.
    pub gzip_bytes: Option<u64>,
}

/// The host `microraku` of the test-fast profile, built now (the prelude
/// blob, the transcripts' client, the examples' reference).
pub fn build_host(root: &Path) -> Result<PathBuf, String> {
    let st = Command::new("cargo")
        .args([
            "build",
            "--quiet",
            "--profile",
            "test-fast",
            "-p",
            "port-host",
        ])
        .current_dir(root)
        .status()
        .map_err(|e| format!("cargo: {e}"))?;
    if !st.success() {
        return Err("building the host microraku failed".into());
    }
    let dir = std::env::var_os("CARGO_TARGET_DIR")
        .map(|d| root.join(d))
        .unwrap_or_else(|| root.join("target"));
    Ok(dir.join("test-fast").join("microraku"))
}

/// The `RUSTFLAGS` of the wasm build: the checkout and cargo's home
/// remapped (D8).
pub fn remap_flags(root: &Path, cargo_home: &Path) -> String {
    format!(
        "--remap-path-prefix={}=microraku --remap-path-prefix={}=cargo",
        root.display(),
        cargo_home.display()
    )
}

fn cargo_home() -> PathBuf {
    std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")))
        .unwrap_or_else(|| PathBuf::from("/nonexistent-cargo-home"))
}

/// The prelude blob the wasm embeds, compiled by `host` into
/// `target/wasm/prelude.mrpl`, which is rewritten only when its bytes
/// change: `ports/wasm/build.rs` reruns on that file
/// (`MICRORAKU_PRELUDE`), not on the host binary, so a change to a crate
/// the wasm does not contain (one that only relinks the host tool) does
/// not relink the wasm.
pub fn prelude_blob(root: &Path, host: &Path) -> Result<PathBuf, String> {
    let dir = root.join("target/wasm");
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let new = dir.join("prelude.mrpl.new");
    let st = Command::new(host)
        .args(["--compile-prelude", "--blob", "-o"])
        .arg(&new)
        .status()
        .map_err(|e| format!("{}: {e}", host.display()))?;
    if !st.success() {
        return Err(format!(
            "{} --compile-prelude --blob failed",
            host.display()
        ));
    }
    let dst = dir.join("prelude.mrpl");
    let bytes = fs::read(&new).map_err(|e| format!("{}: {e}", new.display()))?;
    if fs::read(&dst).ok().as_deref() == Some(&bytes[..]) {
        let _ = fs::remove_file(&new);
    } else {
        fs::rename(&new, &dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    }
    Ok(dst)
}

/// Builds the wasm as D8 says (see the module docs).
pub fn build(root: &Path, host: &Path) -> Result<WasmBuild, String> {
    let port = root.join("ports/wasm");
    let blob = prelude_blob(root, host)?;
    let st = Command::new("cargo")
        .args([
            "rustc",
            "--quiet",
            "--release",
            "--target",
            "wasm32-unknown-unknown",
            "--lib",
            "--crate-type",
            "cdylib",
        ])
        .current_dir(&port)
        .env("RUSTFLAGS", remap_flags(root, &cargo_home()))
        .env("MICRORAKU_PRELUDE", &blob)
        .env_remove("MICRORAKU_BIN")
        .env_remove("CARGO_TARGET_DIR")
        .status()
        .map_err(|e| format!("cargo: {e}"))?;
    if !st.success() {
        return Err("building the wasm failed".into());
    }
    let raw = port.join("target/wasm32-unknown-unknown/release/microraku_wasm.wasm");
    let out_dir = root.join("target/wasm");
    fs::create_dir_all(&out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let out = out_dir.join("microraku.wasm");
    let optimised = match util::which("wasm-opt") {
        Some(opt) => {
            let st = Command::new(opt)
                .args(WASM_OPT_FLAGS)
                .arg(&raw)
                .arg("-o")
                .arg(&out)
                .status()
                .map_err(|e| format!("wasm-opt: {e}"))?;
            if !st.success() {
                return Err("wasm-opt failed".into());
            }
            true
        }
        None => {
            fs::copy(&raw, &out).map_err(|e| format!("{}: {e}", out.display()))?;
            false
        }
    };
    let bytes = fs::read(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let found = absolute_paths(&bytes);
    if !found.is_empty() {
        return Err(format!(
            "the wasm contains absolute paths of this build (D8): {}",
            found.join(", ")
        ));
    }
    Ok(WasmBuild {
        gzip_bytes: gzip_size(&out),
        bytes: bytes.len() as u64,
        path: out,
        optimised,
    })
}

/// The forbidden paths in `bytes` (each with what follows it, up to 60
/// printable bytes), at most 5.
pub fn absolute_paths(bytes: &[u8]) -> Vec<String> {
    let mut found = Vec::new();
    for pat in FORBIDDEN_PATHS {
        let p = pat.as_bytes();
        let mut i = 0;
        while i + p.len() <= bytes.len() && found.len() < 5 {
            if &bytes[i..i + p.len()] == p {
                let end = bytes[i..]
                    .iter()
                    .take(60)
                    .position(|&b| !(0x20..0x7f).contains(&b))
                    .map_or((i + 60).min(bytes.len()), |n| i + n);
                found.push(String::from_utf8_lossy(&bytes[i..end]).into_owned());
                i = end.max(i + 1);
            } else {
                i += 1;
            }
        }
    }
    found
}

/// `gzip -9n -c FILE | wc -c` (a subprocess: xtask has no deflate code).
pub fn gzip_size(path: &Path) -> Option<u64> {
    let out = Command::new("gzip")
        .args(["-9n", "-c"])
        .arg(path)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout.len() as u64)
}

/// What `xtask test-wasm` needs.
pub struct TestOptions {
    /// The repository root.
    pub root: PathBuf,
    /// Per-program timeout.
    pub timeout: Duration,
    /// Parallel jobs for the spec files.
    pub jobs: usize,
    /// `flaky-tests.txt`.
    pub flaky: IdList,
    /// `wasm-skip.txt`: spec files the playground cannot run.
    pub skip: IdList,
    /// The rust-heap idle figure of the Pico 2 (`boards/pico2/budgets.toml`
    /// `[ram] pico2_rust_heap_idle_bytes`), for D7's rule.
    pub pico2_rust_heap_idle: Option<u64>,
    /// The gate's part only (D9's rule, applied at step 4): the build with
    /// its path check, the spec files and the transcripts; no size
    /// ceilings (the `[wasm]` budgets' job), examples, real-time checks or
    /// compile peaks.
    pub gate: bool,
}

/// One failing check.
fn fail(failed: &mut u32, what: &str, why: &str) {
    *failed += 1;
    println!("FAIL {what}  {why}");
}

/// `xtask test-wasm` (see the module docs); returns the exit status.
pub fn test_wasm(o: &TestOptions) -> i32 {
    let t_all = Instant::now();
    let mut failed = 0u32;
    let host = match build_host(&o.root) {
        Ok(h) => h,
        Err(e) => {
            println!("FAIL wasm:build  {e}");
            return 2;
        }
    };
    let t_build = Instant::now();
    let w = match build(&o.root, &host) {
        Ok(w) => w,
        Err(e) => {
            println!("FAIL wasm:build  {e}");
            return 1;
        }
    };
    let build_s = t_build.elapsed().as_secs_f64();
    // Every node tool this run starts reads this wasm, not one a stale
    // MICRORAKU_WASM names.
    std::env::set_var("MICRORAKU_WASM", &w.path);
    match (w.optimised, w.gzip_bytes) {
        (true, Some(gz)) if o.gate => println!("# wasm: {} B, gzip {gz} B", w.bytes),
        (true, Some(gz)) => {
            println!(
                "# wasm: {} B, gzip {} B (ceilings {} B, {} B; D8), built in {:.1} s",
                w.bytes, gz, CEILING_BYTES, CEILING_GZIP_BYTES, build_s
            );
            if w.bytes > CEILING_BYTES {
                fail(
                    &mut failed,
                    "wasm:size",
                    &format!("{} B is over the ceiling of {} B", w.bytes, CEILING_BYTES),
                );
            }
            if gz > CEILING_GZIP_BYTES {
                fail(
                    &mut failed,
                    "wasm:size-gzip",
                    &format!("{gz} B gzipped is over the ceiling of {CEILING_GZIP_BYTES} B"),
                );
            }
        }
        _ => println!(
            "# wasm: {} B, not optimised (no wasm-opt) or no gzip: size not checked",
            w.bytes
        ),
    }
    let Some(_) = util::which("node") else {
        println!("FAIL wasm:node  node is not on PATH (the flake has it)");
        return 2;
    };
    let tool = o.root.join("tools/microraku-wasm");

    // Spec files.
    let t = Instant::now();
    let all = match util::collect_files(&[o.root.join("t/spec")], &["raku", "rakutest", "t"]) {
        Ok(f) => f,
        Err(e) => {
            println!("FAIL wasm:spec  {e}");
            return 2;
        }
    };
    let (skipped, files): (Vec<PathBuf>, Vec<PathBuf>) = all
        .into_iter()
        .partition(|f| o.skip.matches("spec", &util::display_rel(&o.root, f)));
    for f in &skipped {
        println!(
            "# SKIP spec:{}: in wasm-skip.txt",
            util::display_rel(&o.root, f)
        );
    }
    let (report, code) = spec::run_spec(&spec::SpecOptions {
        paths: files.clone(),
        json: false,
        run: spec::RunConfig {
            binary: tool.clone(),
            cwd: o.root.clone(),
            timeout: o.timeout,
            jobs: o.jobs,
        },
        flaky: o.flaky.clone(),
        root: o.root.clone(),
    });
    print!("{report}");
    if code != 0 {
        failed += 1;
    }
    let spec_s = t.elapsed().as_secs_f64();

    // Transcripts.
    let t = Instant::now();
    failed += transcripts(o, &host);
    let transcripts_s = t.elapsed().as_secs_f64();

    if o.gate {
        println!(
            "# test-wasm (gate part): build {build_s:.1} s, spec {spec_s:.1} s, transcripts \
             {transcripts_s:.1} s"
        );
        return i32::from(failed > 0);
    }

    // Examples.
    failed += examples(o, &host, &tool);

    // Real time.
    failed += real_time(o, &tool);

    // The page's Worker and its controller (D9), its terminal and panel.
    failed += worker_checks(o);
    failed += dom_checks(o, "tools/wasm-term-check.mjs", "term");
    failed += dom_checks(o, "tools/wasm-panel-check.mjs", "panel");

    // Compile peaks (D7).
    let mut peak_files = files;
    peak_files.extend(example_files(&o.root));
    failed += compile_peaks(o, &tool, &peak_files);

    println!(
        "# test-wasm: build {build_s:.1} s, spec {spec_s:.1} s, transcripts {transcripts_s:.1} s, \
         total {:.1} s",
        t_all.elapsed().as_secs_f64()
    );
    i32::from(failed > 0)
}

/// The board transcripts on `tools/wasm-console.mjs`; returns failures.
fn transcripts(o: &TestOptions, host: &Path) -> u32 {
    let mut files: Vec<PathBuf> = match fs::read_dir(o.root.join("t/repl")) {
        Ok(d) => d
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "txt"))
            .collect(),
        Err(e) => {
            println!("FAIL repl:wasm  t/repl: {e}");
            return 1;
        }
    };
    files.sort();
    // Transcripts that need an installed program, by its name.
    let mut installs: Vec<(String, Vec<PathBuf>)> = Vec::new();
    for f in &files {
        let text = fs::read_to_string(f).unwrap_or_default();
        let name = text
            .lines()
            .take_while(|l| l.starts_with('#'))
            .find_map(|l| l.strip_prefix("# installed:"))
            .map(|n| n.trim().to_string());
        if let Some(n) = name.filter(|n| n != "none") {
            match installs.iter_mut().find(|(m, _)| *m == n) {
                Some((_, v)) => v.push(f.clone()),
                None => installs.push((n, vec![f.clone()])),
            }
        }
    }
    let mut failed = transcript_pass(o, host, &files, None);
    for (name, fs_) in &installs {
        let program = o.root.join("examples").join(name);
        if !program.is_file() {
            println!("# SKIP repl: {name}: no examples/{name} to install");
            continue;
        }
        failed += transcript_pass(o, host, fs_, Some(&program));
    }
    failed
}

/// The socket a console listens on, unique per process and pass: in the
/// temporary directory, or in `/tmp` when that path would not fit a Unix
/// socket's 108-byte `sun_path` (a long `TMPDIR`).
fn socket_path(tag: &str) -> PathBuf {
    socket_in(
        &std::env::temp_dir(),
        &format!("microraku-wasm-{}-{tag}.sock", std::process::id()),
    )
}

/// `dir/name`, or `/tmp/name` when that is too long for a socket.
pub fn socket_in(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if p.as_os_str().len() < 100 {
        p
    } else {
        Path::new("/tmp").join(name)
    }
}

/// The flaky-list id of a `--repl-transcripts` TAP line's description
/// (`values.txt (typed)` or `values.txt (pasted): why`): the part up to
/// and with the `(typed)`/`(pasted)`.
pub fn transcript_id(rest: &str) -> &str {
    match rest.find("): ") {
        Some(i) => &rest[..=i],
        None => rest,
    }
}

/// Starts `tools/wasm-console.mjs` on a socket; waits for the socket.
fn start_console(root: &Path, sock: &Path, install: Option<&Path>) -> Result<Child, String> {
    let _ = fs::remove_file(sock);
    let mut cmd = Command::new("node");
    cmd.arg(root.join("tools/wasm-console.mjs"));
    if let Some(p) = install {
        cmd.arg("--install").arg(p);
    }
    cmd.arg("--socket")
        .arg(sock)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("node: {e}"))?;
    let end = Instant::now() + Duration::from_secs(20);
    while !sock.exists() {
        if let Ok(Some(st)) = child.try_wait() {
            let mut err = String::new();
            if let Some(mut e) = child.stderr.take() {
                let _ = std::io::Read::read_to_string(&mut e, &mut err);
            }
            return Err(format!("wasm-console exited ({st}): {}", err.trim()));
        }
        if Instant::now() > end {
            let _ = child.kill();
            return Err("wasm-console did not listen within 20 s".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(child)
}

/// One `--repl-transcripts` run against a fresh console; returns failures.
fn transcript_pass(o: &TestOptions, host: &Path, files: &[PathBuf], install: Option<&Path>) -> u32 {
    let tag = install.map_or("plain".to_string(), |p| {
        p.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    });
    let sock = socket_path(&tag);
    let mut child = match start_console(&o.root, &sock, install) {
        Ok(c) => c,
        Err(e) => {
            println!("FAIL repl:wasm  {e}");
            return 1;
        }
    };
    let mut cmd = Command::new(host);
    cmd.arg("--board")
        .arg(format!("unix:{}", sock.display()))
        .arg("--repl-transcripts")
        .args(files)
        .current_dir(&o.root);
    // Every transcript runs typed and most pasted: the time bound is per
    // run of the whole list.
    let out = runner::run_split(cmd, o.timeout * 10);
    let _ = child.kill();
    let _ = child.wait();
    let _ = fs::remove_file(&sock);
    let (mut ok, mut skip, mut bad, mut flaky) = (0, 0, 0, 0);
    let mut lines = out.stdout.lines().peekable();
    while let Some(l) = lines.next() {
        if l.starts_with("ok ") {
            if l.contains("# SKIP") {
                skip += 1;
            } else {
                ok += 1;
            }
        } else if let Some(rest) = l.strip_prefix("not ok ") {
            let rest = rest.split_once(" - ").map_or(rest, |x| x.1);
            // Real time: a transcript may be listed as flaky (AGENTS.md).
            if o.flaky
                .matches("repl", &format!("wasm:{}", transcript_id(rest)))
            {
                flaky += 1;
                println!("FLAKY repl:wasm:{rest}");
            } else {
                bad += 1;
                println!("FAIL repl:wasm:{rest}");
            }
            while let Some(d) = lines.peek().filter(|d| d.starts_with("#   ")) {
                println!("    {}", &d[4..]);
                lines.next();
            }
        }
    }
    let what = install.map_or(String::new(), |_| format!(" (with {tag} installed)"));
    println!("# transcripts{what}: {ok} ok, {bad} failed, {flaky} flaky, {skip} skipped");
    if !out.success() && bad == 0 && flaky == 0 {
        println!(
            "FAIL repl:wasm{what}  {}: {}",
            out.describe_exit(),
            out.stderr.trim()
        );
        return 1;
    }
    bad
}

/// The examples (sorted).
fn example_files(root: &Path) -> Vec<PathBuf> {
    util::collect_files(&[root.join("examples")], &["raku"]).unwrap_or_default()
}

/// Each example prints what the host prints; returns failures.
fn examples(o: &TestOptions, host: &Path, tool: &Path) -> u32 {
    let mut failed = 0;
    let mut n = 0;
    for f in example_files(&o.root) {
        let id = util::display_rel(&o.root, &f);
        if let Some(why) = spec::host_unmet(&f) {
            println!("# SKIP example:{id}: {why}");
            continue;
        }
        let args = spec::file_args(&f);
        let run = |bin: &Path| {
            let mut c = Command::new(bin);
            c.args(&args).arg(&f).current_dir(&o.root);
            runner::run_merged(c, o.timeout)
        };
        let want = run(host);
        let got = run(tool);
        n += 1;
        if want.status != got.status || want.stdout != got.stdout {
            failed += 1;
            println!(
                "FAIL example:{id}  host {}, wasm {}",
                want.describe_exit(),
                got.describe_exit()
            );
            for l in diff::excerpt(&want.stdout, &got.stdout, 12) {
                println!("    {l}");
            }
        }
    }
    println!("# examples: {} as on the host, {failed} failed", n - failed);
    failed
}

/// The real-time checks; returns failures (flaky ones excluded).
fn real_time(o: &TestOptions, tool: &Path) -> u32 {
    let mut failed = 0;
    let mut check = |name: &str, ok: Result<(), String>| {
        if let Err(why) = ok {
            if o.flaky.matches("wasm", name) {
                println!("FLAKY wasm:{name}  {why}");
            } else {
                fail(&mut failed, &format!("wasm:{name}"), &why);
            }
        }
    };
    let run = |args: &[&str]| {
        let mut c = Command::new(tool);
        c.args(args).current_dir(&o.root);
        runner::run_split(c, o.timeout)
    };

    // `sleep 0.2` takes 0.2–2 s of wall time (the process's whole run).
    let out = run(&["--real-time", "-e", "sleep 0.2; say 'slept'"]);
    let s = out.duration.as_secs_f64();
    check(
        "sleep-real-time",
        if out.stdout == "slept\n" && (0.2..=2.0).contains(&s) {
            Ok(())
        } else {
            Err(format!(
                "{s:.3} s, {}: {:?}",
                out.describe_exit(),
                out.stdout
            ))
        },
    );

    // Stop (Ctrl-C) of a busy loop.
    let out = run(&["--real-time", "--stop-after", "0.3", "-e", "loop { }"]);
    check(
        "stop-loop",
        if out.status == Some(130) && out.stdout.contains("Interrupted\n") {
            Ok(())
        } else {
            Err(format!("{}: {:?}", out.describe_exit(), out.stdout))
        },
    );

    // A toggle loop allocates nothing per write (the pin log is off).
    let out = run(&[
        "--real-time",
        "--stop-after",
        "1",
        "--heap-report",
        "-e",
        "use Board; my $p = Pin.new(25, :out); loop { $p.toggle }",
    ]);
    let peak = out
        .stderr
        .lines()
        .find_map(|l| l.strip_prefix("# rust-heap-peak "))
        .and_then(|v| v.trim().parse::<u64>().ok());
    check(
        "toggle-heap",
        match peak {
            Some(p) if out.status == Some(130) && p < 256 * 1024 => {
                println!("# toggle loop for 1 s: Rust heap peak {p} B");
                Ok(())
            }
            _ => Err(format!(
                "{}, peak {peak:?}: {:?}",
                out.describe_exit(),
                out.stderr
            )),
        },
    );
    println!("# real time: {} checks failed", failed);
    failed
}

/// The scheduler's checks that run a second time with node's own
/// MessageChannel (`--native-channel`): the shim's `setImmediate` channel
/// is not the primitive the page uses, so worker.js's fairness timer is
/// what these exercise.
pub const NATIVE_CHANNEL_CHECKS: &[&str] = &[
    "keys-during-sleep",
    "toggle-heap-and-duty",
    "flood-backpressure",
    "run-while-running",
];

/// The Worker checks of D9: `node tools/wasm-worker-check.mjs` runs
/// `web/worker.js` under `worker_threads` and `web/control.js` as the page
/// would, all of them through the shim's channel, then
/// [`NATIVE_CHANNEL_CHECKS`] through node's own; returns failures (`FLAKY`
/// instead of `FAIL` when listed in `flaky-tests.txt` as
/// `wasm:worker:<name>`, or `wasm:worker-native:<name>`).
fn worker_checks(o: &TestOptions) -> u32 {
    let mut failed = 0;
    for native in [false, true] {
        let mut c = Command::new("node");
        c.arg(o.root.join("tools/wasm-worker-check.mjs"));
        if native {
            c.arg("--native-channel").args(NATIVE_CHANNEL_CHECKS);
        }
        c.current_dir(&o.root);
        let out = runner::run_split(c, o.timeout * 4);
        let group = if native { "worker-native" } else { "worker" };
        let (n, report) = parse_worker_checks(&out.stdout, &o.flaky, group);
        print!("{report}");
        failed += n;
        if n == 0 && !out.success() && !out.stdout.contains("not ok ") {
            println!(
                "FAIL wasm:{group}  {}: {}",
                out.describe_exit(),
                out.stderr.trim()
            );
            failed += 1;
        }
    }
    failed
}

/// The page's DOM checks: `node TOOL` runs `web/term.js` (`term`) or
/// `web/panel.js` (`panel`) against the DOM stub; returns failures
/// (`wasm:<group>:<name>` in `flaky-tests.txt` makes one `FLAKY`).
fn dom_checks(o: &TestOptions, tool: &str, group: &str) -> u32 {
    let mut c = Command::new("node");
    c.arg(o.root.join(tool)).current_dir(&o.root);
    let out = runner::run_split(c, o.timeout);
    let (failed, report) = parse_worker_checks(&out.stdout, &o.flaky, group);
    print!("{report}");
    if failed == 0 && !out.success() && !out.stdout.contains("not ok ") {
        println!(
            "FAIL wasm:{group}  {}: {}",
            out.describe_exit(),
            out.stderr.trim()
        );
        return 1;
    }
    failed
}

/// The report of `tools/wasm-worker-check.mjs`'s output in this crate's
/// conventions (ids `wasm:<group>:<name>`), and the number of failures
/// that count.
pub fn parse_worker_checks(stdout: &str, flaky: &IdList, group: &str) -> (u32, String) {
    let mut failed = 0;
    let mut report = String::new();
    for l in stdout.lines() {
        if let Some(rest) = l.strip_prefix("not ok ") {
            let rest = rest.split_once(" - ").map_or(rest, |x| x.1);
            let (name, why) = rest.split_once(": ").unwrap_or((rest, ""));
            if flaky.matches("wasm", &format!("{group}:{name}")) {
                report.push_str(&format!("FLAKY wasm:{group}:{name}  {why}\n"));
            } else {
                failed += 1;
                report.push_str(&format!("FAIL wasm:{group}:{name}  {why}\n"));
            }
        } else if l.starts_with("# ") {
            report.push_str(l);
            report.push('\n');
        }
    }
    (failed, report)
}

/// One `# compile-peak` line of `tools/microraku-wasm --compile-peak`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompilePeak {
    /// The file.
    pub file: String,
    /// Rust heap in use before (idle).
    pub idle: u64,
    /// The peak while compiling (with the source's buffer).
    pub peak: u64,
    /// It compiled.
    pub ok: bool,
}

/// Parses `# compile-peak FILE idle=U peak=P delta=D ok|failed` lines.
pub fn parse_compile_peaks(text: &str) -> Vec<CompilePeak> {
    text.lines()
        .filter_map(|l| {
            let rest = l.strip_prefix("# compile-peak ")?;
            let mut w = rest.split_whitespace();
            let file = w.next()?.to_string();
            let mut idle = None;
            let mut peak = None;
            let mut ok = None;
            for f in w {
                if let Some(v) = f.strip_prefix("idle=") {
                    idle = v.parse().ok();
                } else if let Some(v) = f.strip_prefix("peak=") {
                    peak = v.parse().ok();
                } else if f == "ok" || f == "failed" {
                    ok = Some(f == "ok");
                }
            }
            Some(CompilePeak {
                file,
                idle: idle?,
                peak: peak?,
                ok: ok?,
            })
        })
        .collect()
}

/// The Pico 2's Rust heap and the compile guard's reserve
/// (`board_runtime::heap::COMPILE_RESERVE`): a compile fits the board when
/// idle + its growth stays at or below heap − reserve.
pub const PICO2_RUST_HEAP: u64 = 128 * 1024;
/// See [`PICO2_RUST_HEAP`].
pub const COMPILE_RESERVE: u64 = 8 * 1024;

/// D7's measurement: every file's compile on the board; reports the peaks
/// and which would not compile on a Pico 2. Returns failures (a file that
/// does not compile).
fn compile_peaks(o: &TestOptions, tool: &Path, files: &[PathBuf]) -> u32 {
    let mut c = Command::new(tool);
    c.arg("--compile-peak").args(files).current_dir(&o.root);
    let out = runner::run_split(c, o.timeout * 10);
    let peaks = parse_compile_peaks(&out.stdout);
    let mut failed = 0;
    if peaks.len() != files.len() {
        println!(
            "FAIL wasm:compile-peak  {} of {} files measured: {}",
            peaks.len(),
            files.len(),
            out.stderr.trim()
        );
        return 1;
    }
    for p in peaks.iter().filter(|p| !p.ok) {
        fail(
            &mut failed,
            &format!(
                "wasm:compile-peak:{}",
                util::display_rel(&o.root, Path::new(&p.file))
            ),
            "does not compile on the board",
        );
    }
    let Some(max) = peaks.iter().max_by_key(|p| p.peak - p.idle) else {
        return failed;
    };
    println!(
        "# compile peaks: {} files, the largest {} B above idle ({} B idle): {}",
        peaks.len(),
        max.peak - max.idle,
        max.idle,
        util::display_rel(&o.root, Path::new(&max.file))
    );
    if let Some(idle) = o.pico2_rust_heap_idle {
        let room = (PICO2_RUST_HEAP - COMPILE_RESERVE).saturating_sub(idle);
        let mut over: Vec<&CompilePeak> = peaks.iter().filter(|p| p.peak - p.idle > room).collect();
        over.sort_by_key(|p| std::cmp::Reverse(p.peak - p.idle));
        println!(
            "# compile peaks within the Pico 2's {room} B (128 KiB - {idle} B idle - 8 KiB reserve): \
             {} of {}",
            peaks.len() - over.len(),
            peaks.len()
        );
        for p in over {
            println!(
                "#   over: {} ({} B)",
                util::display_rel(&o.root, Path::new(&p.file)),
                p.peak - p.idle
            );
        }
    }
    failed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_absolute_paths() {
        let mut b = b"\0\0abc/home/alice/src/x.rs\0zz".to_vec();
        b.extend_from_slice(b"microraku/crates/a.rs\0/rustc/123/library\0");
        assert_eq!(absolute_paths(&b), vec!["/home/alice/src/x.rs".to_string()]);
        assert!(absolute_paths(b"microraku/crates/x.rs /rustc/abc").is_empty());
        let nix = b"x/nix/store/abc-rust/lib\x01";
        assert_eq!(
            absolute_paths(nix),
            vec!["/nix/store/abc-rust/lib".to_string()]
        );
    }

    #[test]
    fn remaps_the_checkout_and_cargo_home() {
        assert_eq!(
            remap_flags(Path::new("/w/m"), Path::new("/h/.cargo")),
            "--remap-path-prefix=/w/m=microraku --remap-path-prefix=/h/.cargo=cargo"
        );
    }

    #[test]
    fn transcript_ids_for_the_flaky_list() {
        assert_eq!(transcript_id("react.txt (typed)"), "react.txt (typed)");
        assert_eq!(
            transcript_id("keys.txt (pasted): line 3 differs (x): y"),
            "keys.txt (pasted)"
        );
        let flaky = IdList::parse("repl:wasm:react.txt (typed)  # real time\n");
        assert!(flaky.matches(
            "repl",
            &format!("wasm:{}", transcript_id("react.txt (typed)"))
        ));
        assert!(!flaky.matches("repl", "wasm:react.txt (pasted)"));
    }

    #[test]
    fn a_socket_path_fits_sun_path() {
        let short = socket_in(Path::new("/run/x"), "a.sock");
        assert_eq!(short, Path::new("/run/x/a.sock"));
        let long = socket_in(Path::new(&format!("/t/{}", "d".repeat(120))), "a.sock");
        assert_eq!(long, Path::new("/tmp/a.sock"));
    }

    #[test]
    fn parses_worker_checks() {
        let out = "ok 1 - a\n# a: 3 steps\nnot ok 2 - flood: 2 MiB unacknowledged\n\
                   not ok 3 - slow: late\nnoise\n";
        let flaky = IdList::parse("wasm:worker:slow\n");
        let (n, r) = parse_worker_checks(out, &flaky, "worker");
        assert_eq!(n, 1);
        assert_eq!(
            r,
            "# a: 3 steps\nFAIL wasm:worker:flood  2 MiB unacknowledged\nFLAKY wasm:worker:slow  late\n"
        );
    }

    #[test]
    fn parses_compile_peaks() {
        let t = "noise\n# compile-peak t/spec/a.raku idle=100 peak=250 delta=150 ok\n\
                 # compile-peak b.raku idle=1 peak=2 delta=1 failed\n# compile-peak bad\n";
        assert_eq!(
            parse_compile_peaks(t),
            vec![
                CompilePeak {
                    file: "t/spec/a.raku".into(),
                    idle: 100,
                    peak: 250,
                    ok: true
                },
                CompilePeak {
                    file: "b.raku".into(),
                    idle: 1,
                    peak: 2,
                    ok: false
                },
            ]
        );
    }
}
