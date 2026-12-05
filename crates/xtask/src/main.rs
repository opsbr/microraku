//! `cargo run -p xtask -- <command>`: developer tooling for microraku.
//! See `docs/testing.md` and the module docs in the library for details.

use std::path::{Path, PathBuf};
use std::time::Duration;

use xtask::cli::Args;
use xtask::idlist::IdList;
use xtask::{board, budgets, difftest, fudge, hwlog, roast, spec, toml, uf2, util};

const USAGE: &str = "usage: cargo run -p xtask -- <command> [options]

commands:
  spec [--json] [--timeout SECS] [-j N] [--bin PATH] [PATHS...]
      run .raku TAP files (default t/spec) on microraku; short summary
  roast [--ratchet] [--timeout SECS] [-j N] [--bin PATH]
      fudge + run roast-whitelist.txt, count passing tests vs budgets.toml
  roast-fetch [--update]
      shallow-clone Raku/roast at the commit in roast.lock into third_party/roast
  fudge [--impl NAME] [--version V] [--stdout] [FILES...]
      fudge roast files (default: the whitelist) into target/roast-fudged
  difftest [--check-refs] [--no-cache] [--ref NAME=PATH]... [--bin PATH] [FILES...]
      compare t/diff/*.raku output with rakudo/mutsu
  budgets [--skip GROUP]... [--qemu-log FILE] [--hw-log FILE] [--ratchet] [--bin PATH]
      measure ratchet metrics (groups: cycle roast heap flash qemu wasm) vs budgets.toml;
      --hw-log reads the boards' [hw.<board>], [gc.<board>] and [ram] measurements from a tools/run-hw log
  mmu [FILE...]
      minimum mutator utilisation (ADR 0015 D9) of every GC interval log in
      the files (default: standard input): tools/run-qemu's `# gc-trace`/
      `# gc-interval` lines (instructions), or a program's `# gc-interval
      START END KIND` lines from GC::trace-log (microseconds); prints MMU
      and BMU on a 1-2-5 grid of windows
  pkg-fixtures --out DIR
      write the fixture package registry (t/pkg/src as tarballs, plus
      DIR/index.json) for MICRORAKU_PKG_INDEX and MICRORAKU_PKG_MIRROR
  uf2 ELF [--out OUT.uf2] [--family NAME|ID | --board NAME] | uf2 --info FILE.uf2
      convert a firmware ELF (all loadable segments, e.g. the Pico 2 firmware
      with its prelude) to UF2 for BOOTSEL drag-and-drop (default family
      rp2350-arm-s; --board takes the board's chip's), or describe a UF2 file
  test-wasm [--gate] [--timeout SECS] [-j N]
      the browser playground (ADR 0017): build the wasm (path check, size vs
      the ceilings), then under node: t/spec (but wasm-skip.txt), the board
      transcripts, the examples, the real-time checks, the Worker checks
      (web/worker.js and web/control.js under worker_threads), the terminal and
      panel checks (web/term.js, web/panel.js on a DOM stub), the compile peaks;
      --gate: the build, t/spec and the transcripts only (just test-host)
  playground
      the browser playground as a static site in target/playground/ (ADR
      0017 D10): the wasm (as test-wasm builds it), web/ with cache-busted
      relative URLs, examples.js, VERSION; prints the sizes
  board [--port rp2|esp] [NAME [KEY]]
      the board definitions of both ports (ports/rp2/logic, ports/esp/logic):
      list the boards (or one port's), print a board's `KEY VALUE` lines, or
      one value (for the shell tools)
  board --builds gate|budgets [--port rp2|esp] [--toolchain stable|esp]
      the firmware builds of just check and tools/check-xtensa (gate) or of
      xtask budgets, as `BOARD PROFILE[+FEATURE...] [check]` lines: every
      board's default profile and the extras of each chip's reference board;
      `check` builds are only type-checked
  ram ELF
      the budgets.toml [ram] figures of a board's firmware copy
      (microraku-<board>[-tethered].elf) that come from the ELF, as
      `ram.KEY VALUE` lines (tools/run-hw's RAM check of ESP boards)
  usb-reset MAC
      reset the USB device of the ESP board whose USB-Serial-JTAG serial is
      MAC (USB 303a:1001; Linux USBDEVFS_RESET, ADR 0018 D5): a wedged USJ

exit status: 0 ok (or SKIP), 1 failures, 2 usage or setup error";

const BOARD_USAGE: &str = "usage: board [--port PORT] [NAME [KEY]] | board --builds gate|budgets [--port PORT] [--toolchain stable|esp]";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match run(&args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("xtask: {e}");
            2
        }
    };
    std::process::exit(code);
}

fn run(args: &[String]) -> Result<i32, String> {
    let Some((cmd, rest)) = args.split_first() else {
        eprintln!("{USAGE}");
        return Ok(2);
    };
    let root = util::repo_root();
    match cmd.as_str() {
        "spec" => cmd_spec(&root, rest),
        "roast" => cmd_roast(&root, rest),
        "roast-fetch" => cmd_roast_fetch(&root, rest),
        "fudge" => cmd_fudge(&root, rest),
        "difftest" => cmd_difftest(&root, rest),
        "budgets" => cmd_budgets(&root, rest),
        "uf2" => cmd_uf2(rest),
        "mmu" => cmd_mmu(rest),
        "board" => {
            let args = Args::parse(rest, &[], &["port", "builds", "toolchain"])?;
            let port = args.value("port");
            let out = match (args.value("builds"), args.value("toolchain")) {
                (Some(list), toolchain) if args.positional.is_empty() => {
                    board::list_builds(list, port, toolchain)?
                }
                (None, None) => board::run(port, &args.positional)?,
                _ => return Err(BOARD_USAGE.into()),
            };
            print!("{out}");
            Ok(0)
        }
        "ram" => {
            let args = Args::parse(rest, &[], &[])?;
            let [elf] = args.positional.as_slice() else {
                return Err(String::from("usage: xtask ram ELF"));
            };
            let p = Path::new(elf);
            let bytes = std::fs::read(p).map_err(|e| format!("cannot read {elf}: {e}"))?;
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let name = name.strip_suffix(".elf").unwrap_or(name);
            let values = budgets::ram_values(name, &bytes);
            if values.is_empty() {
                return Err(format!(
                    "{elf}: no [ram] figures (not a board's microraku-<board>.elf copy?)"
                ));
            }
            for (k, v) in values {
                println!("{k} {v}");
            }
            Ok(0)
        }
        "usb-reset" => {
            let args = Args::parse(rest, &[], &[])?;
            let [mac] = args.positional.as_slice() else {
                return Err(String::from("usage: xtask usb-reset MAC"));
            };
            println!("{}", xtask::usbreset::run(mac)?);
            Ok(0)
        }
        "pkg-fixtures" => cmd_pkg_fixtures(&root, rest),
        "test-wasm" => cmd_test_wasm(&root, rest),
        "playground" => {
            Args::parse(rest, &[], &[])?;
            Ok(xtask::playground::playground(&root))
        }
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            Ok(0)
        }
        other => Err(format!("unknown command `{other}`\n{USAGE}")),
    }
}

fn load_list(root: &Path, name: &str) -> Result<IdList, String> {
    IdList::load(&root.join(name)).map_err(|e| format!("{name}: {e}"))
}

fn timeout(args: &Args, default_secs: u64) -> Result<Duration, String> {
    let env = std::env::var("MICRORAKU_TEST_TIMEOUT")
        .ok()
        .and_then(|v| v.parse().ok());
    let secs = args
        .number::<f64>("timeout")?
        .or(env)
        .unwrap_or(default_secs as f64);
    Ok(Duration::from_secs_f64(secs.max(0.1)))
}

fn jobs(args: &Args) -> Result<usize, String> {
    Ok(args
        .number::<usize>("jobs")?
        .unwrap_or_else(util::default_jobs)
        .max(1))
}

fn cmd_spec(root: &Path, rest: &[String]) -> Result<i32, String> {
    let args = Args::parse(rest, &["json"], &["timeout", "jobs", "bin"])?;
    let paths: Vec<PathBuf> = if args.positional.is_empty() {
        vec![root.join("t/spec")]
    } else {
        args.positional.iter().map(PathBuf::from).collect()
    };
    let Some(binary) = util::find_microraku(root, args.value("bin").map(Path::new)) else {
        let files =
            util::collect_files(&paths, &["raku", "rakutest", "t"]).map_err(|e| e.to_string())?;
        if files.is_empty() {
            println!("{}", spec::totals_line(&spec::Totals::default()));
            return Ok(0);
        }
        return Err("microraku binary not found; build it with `cargo build --profile test-fast -p port-host` \
                    or set MICRORAKU_BIN"
            .into());
    };
    let opts = spec::SpecOptions {
        paths,
        json: args.flag("json"),
        run: spec::RunConfig {
            binary,
            cwd: root.to_path_buf(),
            timeout: timeout(&args, 30)?,
            jobs: jobs(&args)?,
        },
        flaky: load_list(root, "flaky-tests.txt")?,
        root: root.to_path_buf(),
    };
    let (report, code) = spec::run_spec(&opts);
    print!("{report}");
    Ok(code)
}

fn cmd_test_wasm(root: &Path, rest: &[String]) -> Result<i32, String> {
    let args = Args::parse(rest, &["gate"], &["timeout", "jobs"])?;
    let (_, doc) = read_budgets(root)?;
    let idle = doc
        .get("ram", "pico2_rust_heap_idle_bytes")
        .and_then(|v| v.as_f64())
        .map(|v| v as u64);
    Ok(xtask::wasm::test_wasm(&xtask::wasm::TestOptions {
        root: root.to_path_buf(),
        timeout: timeout(&args, 30)?,
        jobs: jobs(&args)?,
        flaky: load_list(root, "flaky-tests.txt")?,
        skip: load_list(root, "wasm-skip.txt")?,
        pico2_rust_heap_idle: idle,
        gate: args.flag("gate"),
    }))
}

fn roast_dir(root: &Path) -> PathBuf {
    root.join("third_party/roast")
}

fn read_whitelist(root: &Path) -> Result<Vec<String>, String> {
    let text = util::read_optional(&root.join("roast-whitelist.txt")).map_err(|e| e.to_string())?;
    Ok(text.map(|t| roast::parse_whitelist(&t)).unwrap_or_default())
}

fn read_side_file(root: &Path) -> Result<Vec<fudge::SideDirective>, String> {
    let text = util::read_optional(&root.join("roast-fudges.txt")).map_err(|e| e.to_string())?;
    text.map_or(Ok(Vec::new()), |t| fudge::parse_side_file(&t))
}

/// Why roast cannot run yet, if it cannot.
fn roast_unavailable(root: &Path, binary: Option<&Path>) -> Option<String> {
    if !roast_dir(root).join("fudge").is_file() {
        return Some(
            "no roast checkout in third_party/roast (run `cargo run -p xtask -- roast-fetch`)"
                .into(),
        );
    }
    microraku_unavailable(binary)
}

/// Why the interpreter cannot be used yet: missing, or a stub that fails the
/// `say 1` probe (port-host before M1). `just spec` always builds the binary,
/// so a missing binary alone would not keep these suites quiet in the gate.
fn microraku_unavailable(binary: Option<&Path>) -> Option<String> {
    let Some(binary) = binary else {
        return Some("microraku binary not found (build port-host first)".into());
    };
    util::probe_microraku(binary)
        .err()
        .map(|why| format!("microraku not functional yet ({why})"))
}

fn roast_options(root: &Path, binary: PathBuf, args: &Args) -> Result<roast::RoastOptions, String> {
    Ok(roast::RoastOptions {
        roast_dir: roast_dir(root),
        out_dir: root.join("target/roast-fudged"),
        files: read_whitelist(root)?,
        side: read_side_file(root)?,
        fudge: fudge::Options::default(),
        run: spec::RunConfig {
            binary,
            cwd: root.to_path_buf(),
            timeout: timeout(args, 60)?,
            jobs: jobs(args)?,
        },
    })
}

fn read_budgets(root: &Path) -> Result<(String, toml::Doc), String> {
    let path = root.join("budgets.toml");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let doc = toml::parse(&text).map_err(|e| format!("budgets.toml: {e}"))?;
    Ok((text, doc))
}

fn cmd_roast(root: &Path, rest: &[String]) -> Result<i32, String> {
    let args = Args::parse(rest, &["ratchet"], &["timeout", "jobs", "bin"])?;
    let binary = util::find_microraku(root, args.value("bin").map(Path::new));
    if let Some(why) = roast_unavailable(root, binary.as_deref()) {
        println!("SKIP roast: {why}");
        return Ok(0);
    }
    let (text, doc) = read_budgets(root)?;
    let passing_min = doc
        .get("roast", "passing_min")
        .and_then(toml::Value::as_f64)
        .unwrap_or(0.0) as i64;
    let result = roast::run_roast(&roast_options(root, binary.expect("checked"), &args)?)?;
    let (report, code) = roast::report(&result, passing_min);
    print!("{report}");
    let passing = i64::from(result.passing());
    if args.flag("ratchet") && code == 0 && passing > passing_min {
        let new = toml::set_value(&text, "roast", "passing_min", &toml::Value::Int(passing));
        std::fs::write(root.join("budgets.toml"), new).map_err(|e| e.to_string())?;
        println!("# roast: budgets.toml passing_min set to {passing}");
    }
    Ok(code)
}

fn cmd_roast_fetch(root: &Path, rest: &[String]) -> Result<i32, String> {
    let args = Args::parse(rest, &["update"], &[])?;
    let lock_path = root.join("roast.lock");
    let existing = util::read_optional(&lock_path).map_err(|e| e.to_string())?;
    let lock = if args.flag("update") {
        let url = match &existing {
            Some(t) => roast::parse_lock(t)?.url,
            None => "https://github.com/Raku/roast".to_string(),
        };
        let lock = roast::Lock {
            commit: roast::remote_head(&url)?,
            url,
        };
        std::fs::write(&lock_path, roast::render_lock(&lock)).map_err(|e| e.to_string())?;
        println!("roast.lock: pinned {} at {}", lock.url, lock.commit);
        lock
    } else {
        let text = existing
            .ok_or("roast.lock not found (run `roast-fetch --update` to pin the current HEAD)")?;
        roast::parse_lock(&text)?
    };
    println!("{}", roast::fetch(&lock, &roast_dir(root))?);
    Ok(0)
}

fn cmd_fudge(root: &Path, rest: &[String]) -> Result<i32, String> {
    let args = Args::parse(rest, &["stdout"], &["impl", "version"])?;
    let mut opts = fudge::Options::default();
    if let Some(i) = args.value("impl") {
        opts.implementation = i.to_string();
    }
    if let Some(v) = args.value("version") {
        opts.version = v.to_string();
    }
    let side = read_side_file(root)?;
    let rdir = roast_dir(root);
    if !side.is_empty() {
        for w in roast::check_side(&rdir, &read_whitelist(root)?, &side)? {
            eprintln!("warning: {w}");
        }
    }
    if args.flag("stdout") {
        let [file] = args.positional.as_slice() else {
            return Err("--stdout takes exactly one file".into());
        };
        let (path, rel) = resolve_roast_file(&rdir, file);
        let src = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mine: Vec<&fudge::SideDirective> = side.iter().filter(|d| d.file == rel).collect();
        let src = if mine.is_empty() {
            src
        } else {
            fudge::inject(&src, &mine, &opts.implementation)?
        };
        let out = fudge::fudge(&src, &opts);
        for w in &out.warnings {
            eprintln!("fudge: {rel}: {w}");
        }
        print!("{}", out.text);
        return Ok(0);
    }
    let files: Vec<String> = if args.positional.is_empty() {
        read_whitelist(root)?
    } else {
        args.positional
            .iter()
            .map(|f| resolve_roast_file(&rdir, f).1)
            .collect()
    };
    let out_dir = root.join("target/roast-fudged");
    let written = roast::fudge_into(&rdir, &out_dir, &files, &side, &opts)?;
    for p in &written {
        println!("{}", util::display_rel(root, p));
    }
    println!(
        "# fudge: {} files -> {}",
        written.len(),
        util::display_rel(root, &out_dir)
    );
    Ok(0)
}

/// Accepts a roast-relative path or a path to a file inside the checkout;
/// returns (full path, roast-relative path).
fn resolve_roast_file(roast_dir: &Path, file: &str) -> (PathBuf, String) {
    let p = Path::new(file);
    if p.is_file() {
        let abs = util::absolute(p);
        if let Ok(rel) = abs.strip_prefix(util::absolute(roast_dir)) {
            return (abs.clone(), rel.display().to_string());
        }
        return (abs, file.to_string());
    }
    let rel = util::normalize_rel(file);
    (roast_dir.join(&rel), rel)
}

fn cmd_difftest(root: &Path, rest: &[String]) -> Result<i32, String> {
    let args = Args::parse(
        rest,
        &["check-refs", "no-cache"],
        &["ref", "bin", "timeout", "jobs"],
    )?;
    let refs: Vec<difftest::Reference> = if args.values("ref").is_empty() {
        difftest::discover_references()
    } else {
        args.values("ref")
            .iter()
            .map(|r| {
                r.split_once('=')
                    .map(|(n, p)| difftest::Reference {
                        name: n.to_string(),
                        path: util::resolve_program(Path::new(p)),
                    })
                    .ok_or_else(|| format!("--ref wants NAME=PATH, got `{r}`"))
            })
            .collect::<Result<_, _>>()?
    };
    if refs.is_empty() {
        println!("SKIP difftest: no reference implementation (rakudo, raku or mutsu) on PATH");
        return Ok(0);
    }
    let microraku = if args.flag("check-refs") {
        None
    } else {
        let binary = util::find_microraku(root, args.value("bin").map(Path::new));
        if let Some(why) = microraku_unavailable(binary.as_deref()) {
            println!("SKIP difftest: {why}");
            return Ok(0);
        }
        binary
    };
    let paths: Vec<PathBuf> = if args.positional.is_empty() {
        vec![root.join("t/diff")]
    } else {
        args.positional.iter().map(PathBuf::from).collect()
    };
    let programs = util::collect_files(&paths, &["raku"]).map_err(|e| e.to_string())?;
    let opts = difftest::DiffOptions {
        root: root.to_path_buf(),
        programs,
        refs,
        microraku,
        known: load_list(root, "known-divergences.txt")?,
        timeout: timeout(&args, 30)?,
        jobs: jobs(&args)?,
        cache_dir: (!args.flag("no-cache")).then(|| root.join("target/difftest-cache")),
    };
    let (report, code) = difftest::run_difftest(&opts);
    print!("{report}");
    Ok(code)
}

fn cmd_mmu(rest: &[String]) -> Result<i32, String> {
    let args = Args::parse(rest, &[], &[])?;
    let mut text = String::new();
    if args.positional.is_empty() {
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)
            .map_err(|e| e.to_string())?;
    } else {
        for f in &args.positional {
            text.push_str(&std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?);
            text.push('\n');
        }
    }
    let traces = xtask::mmu::parse(&text);
    if traces.is_empty() {
        return Err("no `# gc-interval` lines".into());
    }
    for t in &traces {
        print!("{}", xtask::mmu::report(t));
    }
    Ok(0)
}

fn cmd_budgets(root: &Path, rest: &[String]) -> Result<i32, String> {
    let args = Args::parse(
        rest,
        &["ratchet"],
        &["skip", "qemu-log", "hw-log", "bin", "timeout", "jobs"],
    )?;
    let skip = args.values("skip");
    for s in &skip {
        if !["cycle", "roast", "heap", "flash", "qemu", "wasm"].contains(s) {
            return Err(format!("unknown --skip group `{s}`"));
        }
    }
    let skipped = |g: &str| skip.contains(&g);
    let (text, doc) = read_budgets(root)?;
    let mut m = Vec::new();
    if skipped("cycle") {
        m.push(budgets::Measurement::missing(
            "cycle.incremental_test_seconds_max",
            "skipped",
        ));
    } else if !root.join("crates/port-host").is_dir() {
        m.push(budgets::Measurement::missing(
            "cycle.incremental_test_seconds_max",
            "no port-host crate",
        ));
    } else {
        m.push(budgets::measure_cycle(
            root,
            &load_list(root, "flaky-tests.txt")?,
        ));
    }
    let binary = util::find_microraku(root, args.value("bin").map(Path::new));
    if skipped("roast") {
        m.push(budgets::Measurement::missing(
            "roast.passing_min",
            "skipped",
        ));
    } else if let Some(why) = roast_unavailable(root, binary.as_deref()) {
        m.push(budgets::Measurement::missing("roast.passing_min", why));
    } else {
        let result = roast::run_roast(&roast_options(
            root,
            binary.clone().expect("checked"),
            &args,
        )?)?;
        m.push(budgets::Measurement::value(
            "roast.passing_min",
            f64::from(result.passing()),
            "",
        ));
    }
    if skipped("heap") {
        m.push(budgets::Measurement::missing(
            "heap.peak_bytes_max",
            "skipped",
        ));
    } else {
        m.push(budgets::measure_heap(root, binary.as_deref()));
    }
    // The QEMU group builds the QEMU firmwares, so it runs before the
    // flash scan: otherwise the scan measures whatever ELFs an earlier
    // build left in the target directories (a fresh CARGO_TARGET_DIR saw
    // stale ports/qemu ELFs and reported them as "improved").
    let q = (!skipped("qemu"))
        .then(|| budgets::measure_qemu(root, args.value("qemu-log").map(Path::new)));
    if !skipped("flash") {
        // The rp2 and ESP firmwares (no board needed), so their flash and
        // `[ram]` figures are this checkout's, not a stale ELF's.
        let failed = budgets::build_firmwares(root);
        m.extend(budgets::measure_flash(root));
        // A failed build's ELF would be a stale one: its flash key is the
        // failure (regressed, or not measured when a tool is missing), and
        // its `[ram]` keys are left unmeasured.
        for f in failed {
            let ram = budgets::ram_keys_of_flash_key(&f.key);
            m.retain(|old| old.key != f.key && !ram.contains(&old.key));
            m.push(f);
        }
    }
    if let Some(mut q) = q {
        if skipped("flash") {
            q.retain(|x| !x.key.starts_with("flash."));
        }
        // run-qemu's flash size (the ELF it just built) wins over a scan
        // of target directories.
        budgets::supersede(&mut m, q);
    }
    // The browser playground's wasm ([wasm], ADR 0017 D8), built now
    // rather than read from the last `just playground`.
    if skipped("wasm") {
        m.extend(budgets::wasm_missing("skipped"));
    } else {
        m.extend(budgets::measure_wasm(root));
    }
    // Tier 2 ([hw.<board>], [gc.<board>], [ram]): from a saved
    // `tools/run-hw` log, if given; its RAM figures supersede the ELF
    // scan's (the firmware the run flashed). Every hardware budget left
    // unmeasured says why (no log, no such board in it).
    let hw_log = args.value("hw-log").map(Path::new);
    budgets::supersede(&mut m, hwlog::measure(hw_log));
    let missing = hwlog::unmeasured(&doc, &m, hw_log);
    m.extend(missing);
    let rows = budgets::compare(&doc, &m);
    print!("{}", budgets::render(&rows));
    if args.flag("ratchet") {
        let new = budgets::ratchet(&text, &rows);
        if new != text {
            std::fs::write(root.join("budgets.toml"), new).map_err(|e| e.to_string())?;
            println!("# budgets: budgets.toml updated with improved measurements");
        }
    }
    Ok(budgets::exit_code(&rows))
}

/// `pkg-fixtures --out DIR`: the fixture registry of `t/pkg/src`.
fn cmd_pkg_fixtures(root: &Path, rest: &[String]) -> Result<i32, String> {
    let args = Args::parse(rest, &[], &["out"])?;
    let (Some(out), true) = (args.value("out"), args.positional.is_empty()) else {
        return Err("usage: pkg-fixtures --out DIR".into());
    };
    let out = PathBuf::from(out);
    let built = pkg::fixture::build_registry(&root.join("t/pkg/src"), &out)?;
    for b in &built {
        println!("{}  {}  sha256:{}", b.identity, b.path, b.sha256);
    }
    println!("# index: {}", out.join("index.json").display());
    Ok(0)
}

/// `uf2 ELF [--out OUT] [--family F]` / `uf2 --info FILE.uf2`.
fn cmd_uf2(rest: &[String]) -> Result<i32, String> {
    let args = Args::parse(rest, &["info"], &["out", "family", "board"])?;
    let [input] = args.positional.as_slice() else {
        return Err(
            "usage: uf2 ELF [--out OUT.uf2] [--family NAME|ID] | uf2 --info FILE.uf2".into(),
        );
    };
    let bytes = std::fs::read(input).map_err(|e| format!("{input}: {e}"))?;
    if args.flag("info") {
        let blocks = uf2::parse(&bytes).map_err(|e| format!("{input}: {e}"))?;
        let families: std::collections::BTreeSet<u32> = blocks.iter().map(|b| b.family).collect();
        println!("# blocks: {}", blocks.len());
        for f in families {
            let name = uf2::FAMILIES
                .iter()
                .find(|(_, id)| *id == f)
                .map_or("?", |(n, _)| *n);
            println!("# family: {f:#010x} ({name})");
        }
        for (start, end) in uf2::ranges(&blocks) {
            println!(
                "# range: {start:#010x}..{end:#010x} ({} bytes)",
                end - start
            );
        }
        return Ok(0);
    }
    let family = match (args.value("family"), args.value("board")) {
        (Some(_), Some(_)) => return Err("uf2: --family or --board, not both".into()),
        (Some(f), None) => uf2::family(f)?,
        (None, Some(b)) => {
            rp2_logic::boards::by_name(b)
                .ok_or_else(|| format!("uf2: no board `{b}`"))?
                .chip
                .uf2_family()
        }
        (None, None) => uf2::family("rp2350-arm-s")?,
    };
    let out = args
        .value("out")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(input).with_extension("uf2"));
    let data = uf2::from_elf(&bytes, family).map_err(|e| format!("{input}: {e}"))?;
    std::fs::write(&out, &data).map_err(|e| format!("{}: {e}", out.display()))?;
    let blocks = uf2::parse(&data)?;
    println!(
        "# uf2: {} ({} blocks, family {family:#010x})",
        out.display(),
        blocks.len()
    );
    for (start, end) in uf2::ranges(&blocks) {
        println!(
            "# range: {start:#010x}..{end:#010x} ({} bytes)",
            end - start
        );
    }
    Ok(0)
}
