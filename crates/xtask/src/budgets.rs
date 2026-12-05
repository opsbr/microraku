//! `xtask budgets`: measure the ratchet metrics and diff them against
//! `budgets.toml` and each board's `boards/<board>/budgets.toml` (ADR
//! 0024 D2: a key lives in the file of its owner, [`owner_of`]).
//!
//! Direction is taken from the key: `*_min` must not fall below its budget,
//! everything else (`*_max`, `[qemu]` per-benchmark instruction counts) must
//! not rise above it. A `*_max` budget of 0 means "not set yet", except
//! for the `[qemu]` `*-heap-added` keys, whose budget is the GC heap a
//! program may leave in use, 0 for a constant table in the image (ADR 0016
//! D10).
//!
//! | Key | Measured by |
//! | --- | --- |
//! | `roast.passing_min` | the roast run (`xtask roast`) |
//! | `flash.vm_bytes_max` | the `# flash-bytes` line of `tools/run-qemu` (the firmware it built and ran) when the qemu group runs; else the newest ELF `microraku-qemu` (tier 1, VM core only), `vm` or `*-vm` under `ports/*/target/<triple>/{size,release}/` or `$CARGO_TARGET_DIR/<triple>/{size,release}/` |
//! | `flash.vm_compiler_bytes_max` | the `# tether-flash-bytes` line of `tools/test-qemu-tether` (its `repl` group runs with the qemu group); else the newest `microraku-qemu-tether` (the tether firmware: VM, board runtime, parser and compiler, ADR 0012), `vm-compiler` or `*-vm-compiler` ELF, as above |
//! | `flash.microraku_qemu_suite_bytes` | the `# suite-flash-bytes` line of `tools/run-qemu` (the program partition it packed; the first lane's) when the qemu group runs; else the newest `microraku-qemu-suite` ELF, as above |
//! | `heap.peak_bytes_max` | max `"peak_bytes"` of `microraku --stats` over `t/bench/*.raku` |
//! | `hw.<board>.*`, `gc.<board>.*` | tier 2: the `# metric` lines of a `tools/run-hw` log passed as `--hw-log` (`crate::hwlog`); one table per board definition (`[hw.pico2]`, `[hw.pico]`) |
//! | `flash.microraku_<board>[_tethered]_bytes` | the rp2 firmware ELF `microraku-<board>[-tethered].elf`, which the flash group first builds with `tools/build-rp2` (the Pico 2, the Pico in both size profiles; no board needed) |
//! | `ram.<board>[_tethered]_static_bytes`, `ram.<board>[_tethered]_thread_stack_min` | the board's firmware ELF `microraku-<board>[-tethered].elf` (`.data` + `.bss`; the thread stack's linker symbols), built as above, or the same lines of a `tools/run-hw` log |
//! | `ram.<board>_gc_free_after_boot_min`, `ram.<board>_rust_heap_idle_bytes` | a `tools/run-hw` log (`--info`'s `heap-free-boot` and `rust-heap-idle` after the flash) |
//! | `qemu.<bench>` | `# icount <bench> <n>` lines printed by `tools/run-qemu`, and by the `repl` group of `tools/test-qemu-tether` (`repl-compile`, `repl-stack-peak`) |
//! | `qemu.<bench>-mmu-1m_min` | MMU at 1M instructions, in permille, from the `# gc-trace` and `# gc-interval` lines of `tools/run-qemu` (`crate::mmu`, ADR 0015 D9) |
//! | `flash.vm_bytes_v6m_max`, `flash.vm_compiler_bytes_v6m_max`, `qemu.<bench>-v6m` | the same on the thumbv6m lane (ADR 0014 D8): `MICRORAKU_QEMU_TARGET=thumbv6m-none-eabi` runs of both tools (the tether's `board` group adds `stack-peak-v6m`); ELFs under a `thumbv6m-none-eabi` target directory |
//! | `flash.vm_bytes_rv32[imc]_max`, `flash.vm_compiler_bytes_rv32[imc]_max`, `qemu.<bench>-rv32[imc]` | the same on the RISC-V lanes (ADR 0018 D12, D13; `ports/qemu-esp`, firmwares `microraku-qemu-esp[-tether]`): `MICRORAKU_QEMU_TARGET=riscv32imac-unknown-none-elf` (`-rv32`, the C6's ISA) and `riscv32imc-unknown-none-elf` (`-rv32imc`, the C3's) |

//! | `wasm.playground_wasm_bytes`, `wasm.playground_wasm_gzip_bytes` | the browser playground's wasm (ADR 0017 D8), built by the `wasm` group itself (`crate::wasm::build`: remapped paths, `wasm-opt`), and `gzip -9n` of it |
//! | `cycle.incremental_test_seconds_max` | rebuild of `port-host` after dropping the compiled `vm-core` (dedicated target dir) + the spec suite |

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::toml::{self, Value};
use crate::{board, json, runner, util};

/// Whether larger or smaller is better.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Must stay at or above the budget (`*_min`).
    Min,
    /// Must stay at or below the budget.
    Max,
}

/// The direction for a budget key.
pub fn direction(key: &str) -> Direction {
    if key.ends_with("_min") {
        Direction::Min
    } else {
        Direction::Max
    }
}

/// One measured metric.
#[derive(Clone, Debug, PartialEq)]
pub struct Measurement {
    /// `table.key` as in `budgets.toml`.
    pub key: String,
    /// The value, or `None` if it could not be measured.
    pub value: Option<f64>,
    /// Why it was not measured, or extra context.
    pub note: String,
    /// The build that produces it failed for a reason other than a missing
    /// tool: a regression, not "not measured" (an app image that no longer
    /// fits its partition fails `tools/build-esp`).
    pub failed: bool,
}

impl Measurement {
    /// A measured value.
    pub fn value(key: &str, v: f64, note: impl Into<String>) -> Measurement {
        Measurement {
            key: key.to_string(),
            value: Some(v),
            note: note.into(),
            failed: false,
        }
    }

    /// A metric that could not be measured.
    pub fn missing(key: &str, why: impl Into<String>) -> Measurement {
        Measurement {
            key: key.to_string(),
            value: None,
            note: why.into(),
            failed: false,
        }
    }

    /// A metric whose build failed: counted as regressed.
    pub fn failed(key: &str, why: impl Into<String>) -> Measurement {
        Measurement {
            key: key.to_string(),
            value: None,
            note: why.into(),
            failed: true,
        }
    }
}

/// Comparison status of one row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Within budget and not better.
    Ok,
    /// Better than the budget: the budget can be tightened.
    Improved,
    /// Worse than the budget.
    Regressed,
    /// No budget set (missing key or a `*_max` of 0).
    NoBudget,
    /// Could not be measured.
    NotMeasured,
}

/// One row of the diff table.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// `table.key`.
    pub key: String,
    /// The budget, if set.
    pub budget: Option<f64>,
    /// The measured value.
    pub measured: Option<f64>,
    /// The verdict.
    pub status: Status,
    /// Note from the measurement.
    pub note: String,
}

/// Compares measurements against the budgets. Every numeric budget gets a
/// row (unmeasured ones say so); measurements without a budget get a row too.
pub fn compare(doc: &toml::Doc, measurements: &[Measurement]) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut seen = Vec::new();
    for e in &doc.entries {
        let Some(budget) = e.value.as_f64() else {
            continue;
        };
        let key = format!("{}.{}", e.table, e.key);
        let m = measurements.iter().find(|m| m.key == key);
        rows.push(row(&key, Some(budget), m));
        seen.push(key);
    }
    for m in measurements {
        if !seen.contains(&m.key) {
            rows.push(row(&m.key, None, Some(m)));
            seen.push(m.key.clone());
        }
    }
    rows
}

/// A maximum of 0 means "not measured yet" (`heap.peak_bytes_max`, a
/// board's keys before it was on the runner), except for the counts whose
/// target is zero, which a 0 budget must hold at 0: mark-stack overflows
/// (`*-gc-overflows`, ADR 0015 D10's "zero mark-stack overflows"), the
/// GC heap a constant table adds (`qemu.*-heap-added`, ADR 0016 D10) and
/// idle collections that outlasted their slack (`gc.idle_overruns*`, ADR
/// 0015 D5).
fn zero_is_unset(key: &str) -> bool {
    !key.contains("-gc-overflows")
        && !(key.starts_with("qemu.") && key.contains("-heap-added"))
        && !key.contains("idle_overruns")
}

/// How far a `Max` key may exceed its budget and still be `ok`: the
/// `[wasm]` sizes depend a few hundred bytes on the checkout's path (the
/// same commit measured 1,086,226-1,086,566 B raw and 437,786-437,841 B
/// gzipped in three checkouts, and the review fixes' commit 1,087,366 and
/// 1,087,936 B in two, 2026-12-04, ADR 0017's status notes), so
/// one worktree's `just budgets` must not fail against another's figure.
pub fn tolerance(key: &str) -> f64 {
    match key {
        "wasm.playground_wasm_bytes" => 1024.0,
        "wasm.playground_wasm_gzip_bytes" => 256.0,
        _ => 0.0,
    }
}

fn row(key: &str, budget: Option<f64>, m: Option<&Measurement>) -> Row {
    let dir = direction(key);
    let budget = budget.filter(|b| !(dir == Direction::Max && *b == 0.0 && zero_is_unset(key)));
    let measured = m.and_then(|m| m.value);
    let mut note = m.map_or_else(|| "no measurement".to_string(), |m| m.note.clone());
    let status = match (budget, measured) {
        _ if m.is_some_and(|m| m.failed) => Status::Regressed,
        (_, None) => Status::NotMeasured,
        (None, Some(_)) => Status::NoBudget,
        (Some(b), Some(v)) => {
            let tol = tolerance(key);
            let worse = match dir {
                Direction::Max => v > b + tol,
                Direction::Min => v < b,
            };
            if worse {
                Status::Regressed
            } else if dir == Direction::Max && v > b {
                let within = format!("within the {} B checkout-path tolerance", fmt_num(tol));
                note = if note.is_empty() {
                    within
                } else {
                    format!("{note}; {within}")
                };
                Status::Ok
            } else if v == b {
                Status::Ok
            } else {
                Status::Improved
            }
        }
    };
    Row {
        key: key.to_string(),
        budget,
        measured,
        status,
        note,
    }
}

fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v:.2}")
    }
}

/// Renders the numeric diff table plus a summary line.
pub fn render(rows: &[Row]) -> String {
    let mut out = format!(
        "{:<38} {:>12} {:>12} {:>10}  {}\n",
        "metric", "budget", "measured", "delta", "status"
    );
    for r in rows {
        let budget = r.budget.map_or("-".to_string(), fmt_num);
        let measured = r.measured.map_or("-".to_string(), fmt_num);
        let delta = match (r.budget, r.measured) {
            (Some(b), Some(v)) => {
                let d = v - b;
                if d > 0.0 {
                    format!("+{}", fmt_num(d))
                } else {
                    fmt_num(d)
                }
            }
            _ => "-".to_string(),
        };
        let status = match r.status {
            Status::Ok => "ok".to_string(),
            Status::Improved => "improved (tighten the budget)".to_string(),
            Status::Regressed => "REGRESSED".to_string(),
            Status::NoBudget => "no budget".to_string(),
            Status::NotMeasured => format!("not measured: {}", r.note),
        };
        let status = if matches!(r.status, Status::Ok | Status::Improved | Status::NoBudget)
            && !r.note.is_empty()
        {
            format!("{status} ({})", r.note)
        } else {
            status
        };
        out.push_str(&format!(
            "{:<38} {budget:>12} {measured:>12} {delta:>10}  {status}\n",
            r.key
        ));
    }
    for r in rows.iter().filter(|r| r.status == Status::Regressed) {
        out.push_str(&format!(
            "FAIL budgets:{}  measured {} vs budget {}\n",
            r.key,
            r.measured.map_or("-".into(), fmt_num),
            r.budget.map_or("-".into(), fmt_num)
        ));
    }
    let count = |s: Status| rows.iter().filter(|r| r.status == s).count();
    out.push_str(&format!(
        "# budgets: {} ok, {} improved, {} regressed, {} without budget, {} not measured\n",
        count(Status::Ok),
        count(Status::Improved),
        count(Status::Regressed),
        count(Status::NoBudget),
        count(Status::NotMeasured)
    ));
    out
}

/// Exit code: 1 if anything regressed.
pub fn exit_code(rows: &[Row]) -> i32 {
    i32::from(rows.iter().any(|r| r.status == Status::Regressed))
}

/// What `--ratchet` writes ([`set_values`]): measured values for improved
/// metrics and for metrics without a budget. `cycle.*` timings and the
/// board's (`crate::hwlog::ratchets`) are noisy and never written
/// automatically.
pub fn ratchet(rows: &[Row]) -> Vec<(String, Value)> {
    rows.iter()
        .filter(|r| {
            !r.key.starts_with("cycle.")
                && crate::hwlog::ratchets(&r.key)
                && matches!(r.status, Status::Improved | Status::NoBudget)
        })
        .filter_map(|r| {
            let v = r.measured?;
            let value = if v.fract() == 0.0 {
                Value::Int(v as i64)
            } else {
                Value::Float(v)
            };
            Some((r.key.clone(), value))
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    Root,
    Board(&'static str),
}

impl Owner {
    pub fn path(self) -> String {
        match self {
            Owner::Root => String::from("budgets.toml"),
            Owner::Board(b) => format!("boards/{b}/budgets.toml"),
        }
    }
}

pub fn owner_of(key: &str) -> Owner {
    let by_prefix = |name: &str| {
        board::all()
            .into_iter()
            .map(board::Board::name)
            .filter(|b| {
                name.strip_prefix(b.replace('-', "_").as_str())
                    .is_some_and(|rest| rest.starts_with('_'))
            })
            .max_by_key(|b| b.len())
    };
    let by_table = |table: &str| {
        std::iter::once(table)
            .chain(
                ["-tethered", "-psram"]
                    .iter()
                    .filter_map(|s| table.strip_suffix(s)),
            )
            .find_map(board::by_name)
            .map(board::Board::name)
    };
    let board = match key.split_once('.') {
        Some(("flash", name)) => name.strip_prefix("microraku_").and_then(by_prefix),
        Some(("ram", name)) => by_prefix(name),
        Some(("hw" | "gc", name)) => name.split_once('.').and_then(|(t, _)| by_table(t)),
        _ => None,
    };
    board.map_or(Owner::Root, Owner::Board)
}

pub fn read_budgets(root: &Path) -> Result<toml::Doc, String> {
    if let Ok(dirs) = fs::read_dir(root.join("boards")) {
        for dir in dirs.filter_map(Result::ok).filter(|d| d.path().is_dir()) {
            let name = dir.file_name().to_string_lossy().into_owned();
            if board::by_name(&name).is_none() {
                return Err(format!(
                    "boards/{name}: no board of that name (xtask board)"
                ));
            }
        }
    }
    let owners = std::iter::once(Owner::Root)
        .chain(board::all().into_iter().map(|b| Owner::Board(b.name())));
    let mut doc = toml::Doc::default();
    for owner in owners {
        let path = owner.path();
        let text = match fs::read_to_string(root.join(&path)) {
            Ok(text) => text,
            Err(e) if owner != Owner::Root && e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{path}: {e}")),
        };
        let file = toml::parse(&text).map_err(|e| format!("{path}: {e}"))?;
        for e in file.entries {
            let key = format!("{}.{}", e.table, e.key);
            let home = owner_of(&key);
            if home != owner {
                return Err(format!("{path}: {key} belongs in {}", home.path()));
            }
            doc.entries.push(e);
        }
        for t in file.tables {
            if !doc.tables.contains(&t) {
                doc.tables.push(t);
            }
        }
    }
    Ok(doc)
}

pub fn set_values(root: &Path, values: &[(String, Value)]) -> Result<Vec<String>, String> {
    let mut owners: Vec<Owner> = Vec::new();
    for (key, _) in values {
        let owner = owner_of(key);
        if !owners.contains(&owner) {
            owners.push(owner);
        }
    }
    let mut changed = Vec::new();
    for owner in owners {
        let rel = owner.path();
        let path = root.join(&rel);
        let old = util::read_optional(&path)
            .map_err(|e| format!("{rel}: {e}"))?
            .unwrap_or_default();
        let mut text = old.clone();
        for (key, value) in values.iter().filter(|(k, _)| owner_of(k) == owner) {
            if let Some((table, name)) = key.rsplit_once('.') {
                text = toml::set_value(&text, table, name, value);
            }
        }
        if text != old {
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            fs::write(&path, text).map_err(|e| format!("{rel}: {e}"))?;
            changed.push(rel);
        }
    }
    Ok(changed)
}

// ---------------------------------------------------------------------------
// Measurements

/// Parses `# icount <bench> <n>` lines into `qemu.<bench>` measurements.
/// Benchmark names are sanitised into bare TOML keys.
pub fn parse_icounts(output: &str) -> Vec<Measurement> {
    let mut out: Vec<Measurement> = Vec::new();
    for line in output.lines() {
        let Some(rest) = line.trim_start().strip_prefix('#') else {
            continue;
        };
        let mut it = rest.split_whitespace();
        if it.next() != Some("icount") {
            continue;
        }
        let (Some(bench), Some(n)) = (it.next(), it.next()) else {
            continue;
        };
        let Ok(n) = n.parse::<u64>() else { continue };
        let key: String = bench
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let key = format!("qemu.{key}");
        out.retain(|m| m.key != key);
        out.push(Measurement::value(&key, n as f64, ""));
    }
    out
}

/// Maps a firmware ELF name to its budget key: the tier-1 image
/// `microraku-qemu` (VM core only) and `vm` / `*-vm` count as the VM alone;
/// `vm-compiler` / `*-vm-compiler` as VM plus compiler; anything else is
/// reported as `flash.<name>_bytes` without a budget.
pub fn flash_key(name: &str) -> String {
    if name == "vm-compiler" || name.ends_with("-vm-compiler") {
        "flash.vm_compiler_bytes_max".to_string()
    } else if name == "vm" || name.ends_with("-vm") || name == "microraku-qemu" {
        "flash.vm_bytes_max".to_string()
    } else {
        format!(
            "flash.{}_bytes",
            name.replace(|c: char| !c.is_ascii_alphanumeric(), "_")
        )
    }
}

/// The budget key of a QEMU firmware ELF built for a lane other than the
/// M33's (`lane`: `-v6m`, `-rv32`, `-rv32imc`), or `None` for other ELFs
/// there: the suite and prelude ELFs hold the same chip-neutral images on
/// every lane, and a board's ELF (`microraku-pico.elf`) keeps its own key.
pub fn flash_key_lane(name: &str, lane: &str) -> Option<String> {
    match name {
        "microraku-qemu" | "microraku-qemu-esp" => Some(lane_flash_key("vm_bytes", lane)),
        "microraku-qemu-tether" | "microraku-qemu-esp-tether" => {
            Some(lane_flash_key("vm_compiler_bytes", lane))
        }
        _ => None,
    }
}

/// The tier-1 lanes besides the M33's: target triple and metric-key
/// suffix (`tools/lib/runner.bash`'s `qemu_lane`; ADR 0014 D8, ADR 0018
/// D13). The RISC-V lanes' firmwares are `ports/qemu-esp`'s
/// `microraku-qemu-esp[-tether]`.
pub const QEMU_LANES: [(&str, &str); 3] = [
    ("thumbv6m-none-eabi", "-v6m"),
    ("riscv32imac-unknown-none-elf", "-rv32"),
    ("riscv32imc-unknown-none-elf", "-rv32imc"),
];

/// The lane suffix of a firmware path (by its target directory), or ""
/// for the M33's.
fn lane_of_path(path: &str) -> &'static str {
    QEMU_LANES
        .iter()
        .find(|(t, _)| path.contains(t))
        .map_or("", |(_, l)| l)
}

/// A metric key's base and lane suffix: `hello-rv32imc` is (`hello`,
/// `-rv32imc`), `hello` (`hello`, "").
pub fn split_lane(key: &str) -> (&str, &'static str) {
    for (_, l) in QEMU_LANES {
        if let Some(b) = key.strip_suffix(l) {
            return (b, l);
        }
    }
    (key, "")
}

/// `flash.vm_bytes<lane>_max` or `flash.vm_compiler_bytes<lane>_max` for a
/// lane suffix (`-v6m` to `_v6m`).
fn lane_flash_key(base: &str, lane: &str) -> String {
    format!("flash.{base}{}_max", lane.replace('-', "_"))
}

/// A firmware build that failed: "not measured" when a tool it needs is
/// missing (`tools/lib/runner.bash`'s `require`: "not found on PATH"),
/// otherwise a regression ([`Measurement::failed`]): a build that breaks,
/// or an ESP app image that outgrew its partition, must fail `just
/// budgets` rather than pass as "not measured".
pub fn build_failure(key: &str, what: &str, r: &runner::Output) -> Measurement {
    let why = format!("{what}: {}", r.describe_exit());
    if r.stdout.contains("not found on PATH") {
        Measurement::missing(key, format!("{why} (a tool is missing)"))
    } else {
        let last = r
            .stdout
            .lines()
            .rev()
            .find(|l| l.starts_with("Bail out!"))
            .unwrap_or("");
        Measurement::failed(key, format!("{why} {last}").trim_end().to_string())
    }
}

/// The `[ram]` keys a firmware copy's ELF gives ([`ram_values`]) for its
/// `[flash]` key (`flash.microraku_<board>[_tethered]_bytes`): dropped
/// when that build failed, since the ELF left behind is an older build's.
pub fn ram_keys_of_flash_key(flash_key: &str) -> Vec<String> {
    let Some(b) = flash_key
        .strip_prefix("flash.microraku_")
        .and_then(|k| k.strip_suffix("_bytes"))
    else {
        return Vec::new();
    };
    ["static_bytes", "thread_stack_min", "gc_heap_min", "ram_code_bytes"]
        .iter()
        .map(|s| format!("ram.{b}_{s}"))
        .collect()
}

/// Whether the S3 budget keys count (ADR 0018 D13): only under
/// `MICRORAKU_REQUIRE_ESP=1`, where a missing or wrong esp toolchain fails
/// instead of skipping; otherwise they are reported as not measured, so a
/// stale S3 ELF from an earlier esp-shell build is never read as current.
pub fn esp_required() -> bool {
    std::env::var("MICRORAKU_REQUIRE_ESP").is_ok_and(|v| v == "1")
}

fn firmware_key(b: &board::Build) -> String {
    let elf = board::elf_name(b.board.name(), b.profile);
    flash_key(elf.trim_end_matches(".elf"))
}

pub fn build_firmwares(root: &Path) -> Vec<Measurement> {
    let jobs = std::env::var("MICRORAKU_FW_JOBS")
        .ok()
        .and_then(|j| j.parse().ok())
        .unwrap_or(2);
    let builds = board::builds(board::Purpose::Budgets);
    runner::parallel_map(&builds, jobs, |b| build_firmware(root, b))
        .into_iter()
        .flatten()
        .collect()
}

fn build_firmware(root: &Path, b: &board::Build) -> Option<Measurement> {
    let key = firmware_key(b);
    if b.board.toolchain() == "esp" && !esp_required() {
        return Some(Measurement::missing(
            &key,
            "skipped: the S3 firmware counts only under MICRORAKU_REQUIRE_ESP=1 (nix develop .#esp)",
        ));
    }
    let tool = format!("tools/build-{}", b.board.port());
    if !util::is_executable(&root.join(&tool)) {
        return None;
    }
    let mut cmd = Command::new(root.join(&tool));
    cmd.current_dir(root).args([b.board.name(), b.profile]);
    let r = runner::run_merged(cmd, Duration::from_secs(900));
    (!r.success()).then(|| {
        build_failure(
            &key,
            &format!("{tool} {} {}", b.board.name(), b.profile),
            &r,
        )
    })
}

/// Measures flash usage from firmware ELFs: the newest per budget key among
/// `ports/*/target/<triple>/{size,release}/` and, when `CARGO_TARGET_DIR`
/// is set (as AGENTS.md asks agents to do), `$CARGO_TARGET_DIR/<triple>/
/// {size,release}/`, and the same under each one's `xtensa`, `board/*` and
/// `chip/*` (the firmware builds' target directories). Newest, not largest: a stale ELF left in one target
/// directory must not shadow the build that was just made in another.
/// `measure_qemu`'s `# flash-bytes` line, when present, supersedes this
/// (see [`supersede`]).
pub fn measure_flash(root: &Path) -> Vec<Measurement> {
    let target_dir = std::env::var_os("CARGO_TARGET_DIR").map(|d| {
        let d = PathBuf::from(d);
        if d.is_absolute() {
            d
        } else {
            root.join(d)
        }
    });
    measure_flash_in(root, target_dir.as_deref())
}

/// [`measure_flash`] with an explicit extra target directory.
pub fn measure_flash_in(root: &Path, target_dir: Option<&Path>) -> Vec<Measurement> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(ports) = fs::read_dir(root.join("ports")) {
        let mut ports: Vec<PathBuf> = ports.filter_map(|e| e.ok().map(|e| e.path())).collect();
        ports.sort();
        dirs.extend(ports.into_iter().map(|p| p.join("target")));
    }
    dirs.extend(target_dir.map(Path::to_path_buf));
    // Inside each: the esp toolchain's target directory of the port split
    // (`<target>/xtensa`), and the firmware builds' per-board and per-chip
    // ones (`<target>/board/<board>`, `<target>/chip/<chip>`: tools/build-rp2
    // and tools/build-esp, ADR 0024 D4).
    let mut inner: Vec<PathBuf> = Vec::new();
    for d in &dirs {
        inner.push(d.join("xtensa"));
        for split in ["board", "chip"] {
            if let Ok(children) = fs::read_dir(d.join(split)) {
                let mut children: Vec<PathBuf> =
                    children.filter_map(|e| e.ok().map(|e| e.path())).collect();
                children.sort();
                inner.extend(children);
            }
        }
    }
    dirs.extend(inner);

    // (key, bytes, source, modified)
    let mut best: Vec<(String, u64, String, std::time::SystemTime)> = Vec::new();
    for target in dirs {
        let Ok(triples) = fs::read_dir(&target) else {
            continue;
        };
        let mut triples: Vec<PathBuf> = triples.filter_map(|e| e.ok().map(|e| e.path())).collect();
        triples.sort();
        for triple in triples {
            let lane = lane_of_path(&triple.to_string_lossy());
            // Prefer the `size` profile over `release`.
            for profile in ["size", "release"] {
                let dir = triple.join(profile);
                let Ok(entries) = fs::read_dir(&dir) else {
                    continue;
                };
                let mut found = false;
                for f in entries.filter_map(|e| e.ok().map(|e| e.path())) {
                    // Cargo's ELFs have no extension; the rp2 tools copy
                    // each build to `microraku-<board>[-tethered].elf`
                    // (ADR 0014), the ELF measured for that board, since
                    // cargo names every board's build `microraku-rp2`.
                    let elf_copy = f.extension().is_some_and(|e| e == "elf");
                    if (f.extension().is_some() && !elf_copy) || !f.is_file() {
                        continue;
                    }
                    // Cargo's name for every board's build of a port; the
                    // ESP boards' per-board keys and copies come with their
                    // firmware (ADR 0018 D13, M9 step 5).
                    if f.file_name()
                        .is_some_and(|n| n == "microraku-rp2" || n == "microraku-esp")
                    {
                        continue;
                    }
                    let Ok(bytes) = fs::read(&f) else { continue };
                    let Ok(size) = crate::elf::flash_bytes(&bytes) else {
                        continue;
                    };
                    let modified = fs::metadata(&f)
                        .and_then(|m| m.modified())
                        .unwrap_or(std::time::UNIX_EPOCH);
                    let name = f
                        .file_stem()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_string();
                    let key = if !lane.is_empty() && name.starts_with("microraku-qemu") {
                        match flash_key_lane(&name, lane) {
                            Some(k) => k,
                            None => continue,
                        }
                    } else {
                        flash_key(&name)
                    };
                    let src = util::display_rel(root, &f);
                    let mut values = vec![(key, size)];
                    if elf_copy {
                        values.extend(ram_values(&name, &bytes));
                    }
                    for (key, size) in values {
                        match best.iter_mut().find(|(k, ..)| *k == key) {
                            Some(b) if b.3 >= modified => {}
                            Some(b) => *b = (key, size, src.clone(), modified),
                            None => best.push((key, size, src.clone(), modified)),
                        }
                    }
                    found = true;
                }
                if found {
                    break;
                }
            }
        }
    }
    // The tether firmware is the VM with the compiler (ADR 0012).
    let tether = best
        .iter()
        .find(|(k, ..)| k == "flash.microraku_qemu_tether_bytes")
        .cloned();
    if let Some((_, bytes, src, modified)) = tether {
        if !best.iter().any(|(k, ..)| k == "flash.vm_compiler_bytes_max") {
            best.push((
                String::from("flash.vm_compiler_bytes_max"),
                bytes,
                src,
                modified,
            ));
        }
    }
    let mut out: Vec<Measurement> = Vec::new();
    for key in ["flash.vm_bytes_max", "flash.vm_compiler_bytes_max"] {

        if !best.iter().any(|(k, ..)| k == key) {
            out.push(Measurement::missing(
                key,
                "no matching ELF under ports/*/target or $CARGO_TARGET_DIR",
            ));
        }
    }
    for (key, bytes, src, _) in best {
        out.push(Measurement::value(&key, bytes as f64, src));
    }
    out
}

/// The `[ram]` figures of a board's firmware copy `microraku-<board>.elf`
/// (ADR 0014 D8): `ram.<board>_static_bytes`,
/// `ram.<board>_thread_stack_min` and `ram.<board>_ram_code_bytes` (the
/// RAM-placed interpreter loop, ADR 0016 D10), from the ELF
/// (`crate::elf::ram_figures`);
/// `ram.<board>_tethered_*` for `microraku-<board>-tethered.elf`; nothing
/// for other ELFs. The figures `INFO` gives after boot come from a
/// `tools/run-hw` log (`crate::hwlog`).
pub fn ram_values(name: &str, bytes: &[u8]) -> Vec<(String, u64)> {
    // `microraku-<board>-tethered.elf`: the tethered size profile's own
    // split (ADR 0014 D3), as `ram.<board>_tethered_*`.
    let stem = name.strip_prefix("microraku-").unwrap_or("");
    // `microraku-<board>-psram.elf`: an S3 board's `gc-psram` build (ADR
    // 0018 D7), as `ram.<board>_psram_*`; its carve is the Rust heap, so it
    // has no `_gc_heap_min`.
    let (def, suffix) = match (stem.strip_suffix("-tethered"), stem.strip_suffix("-psram")) {
        (Some(b), _) => (b, "_tethered"),
        (None, Some(b)) => (b, "_psram"),
        (None, None) => (stem, ""),
    };
    let esp = esp_logic::boards::by_name(def);
    if rp2_logic::boards::by_name(def).is_none() && esp.is_none() {
        return Vec::new();
    }
    let board = format!("{def}{suffix}").replace('-', "_");
    let Ok(r) = crate::elf::ram_figures(bytes) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    match (esp, r.stack_end_cpu0) {
        // An ESP board (ADR 0018 D7, D13): the statics are main RAM up to
        // `_stack_end_cpu0` (`.data`, `.bss`, `.noinit`, and on the C3
        // `.rwdata_dummy`, the shadow of the RAM code), and the thread
        // stack and the GC heap are the boot-time carve's.
        (Some(b), Some(end)) => {
            let ram = b.chip.main_ram();
            out.push((
                format!("ram.{board}_static_bytes"),
                u64::from(end.saturating_sub(ram.base)),
            ));
            if let Some(c) = esp_logic::boards::carve(b.chip, b.link.ram, end) {
                out.push((format!("ram.{board}_thread_stack_min"), u64::from(c.stack.size)));
                if suffix != "_psram" {
                    out.push((format!("ram.{board}_gc_heap_min"), u64::from(c.heap.size)));
                }
            }
        }
        (Some(_), None) => return Vec::new(),
        _ => {
            out.push((format!("ram.{board}_static_bytes"), r.static_bytes));
            if let Some(stack) = r.thread_stack_bytes {
                out.push((format!("ram.{board}_thread_stack_min"), stack));
            }
        }
    }
    if r.ram_code_bytes > 0 {
        out.push((format!("ram.{board}_ram_code_bytes"), r.ram_code_bytes));
    }
    out
}

/// Parses the `# flash-bytes: N` lines `tools/run-qemu` prints for the
/// firmware it built and ran (the tier-1 VM alone) into
/// `flash.vm_bytes_max`, or `flash.vm_bytes<lane>_max` when the ELF (its
/// `# firmware: PATH` line before) is another lane's (`_v6m`, `_rv32`,
/// `_rv32imc`); one per lane, the last of each.
pub fn parse_run_qemu_flash(output: &str) -> Vec<Measurement> {
    let mut firmware = "";
    let mut out: Vec<Measurement> = Vec::new();
    for line in output.lines() {
        if let Some(p) = line.strip_prefix("# firmware: ") {
            firmware = p.trim();
        } else if let Some(n) = line.strip_prefix("# flash-bytes: ") {
            let Ok(b) = n.trim().parse::<u64>() else {
                continue;
            };
            let key = lane_flash_key("vm_bytes", lane_of_path(firmware));
            let key = key.as_str();
            let note = if firmware.is_empty() {
                "tools/run-qemu".to_string()
            } else {
                format!("tools/run-qemu: {firmware}")
            };
            out.retain(|m| m.key != key);
            out.push(Measurement::value(key, b as f64, note));
        } else if let Some(n) = line.strip_prefix("# suite-flash-bytes: ") {
            // The suite ELF the run packed (the M7 review: the ELF scan
            // read whichever suite a later run left behind). Both lanes
            // pack the same images; the first lane's counts.
            let key = "flash.microraku_qemu_suite_bytes";
            let Ok(b) = n.trim().parse::<u64>() else {
                continue;
            };
            if !out.iter().any(|m| m.key == key) {
                out.push(Measurement::value(key, b as f64, "tools/run-qemu: # suite-flash-bytes"));
            }
        }
    }
    out
}

/// Adds `newer` to `measurements`, replacing earlier measurements of the
/// same key when the newer one has a value (an unmeasured newer entry never
/// hides a measured one).
pub fn supersede(measurements: &mut Vec<Measurement>, newer: Vec<Measurement>) {
    for m in newer {
        if m.value.is_some() {
            measurements.retain(|old| old.key != m.key);
            measurements.push(m);
        } else if !measurements.iter().any(|old| old.key == m.key) {
            measurements.push(m);
        }
    }
}

/// The `[wasm]` keys (ADR 0017 D8).
pub const WASM_KEYS: [&str; 2] = [
    "wasm.playground_wasm_bytes",
    "wasm.playground_wasm_gzip_bytes",
];

/// Both `[wasm]` keys, not measured for `why`.
pub fn wasm_missing(why: &str) -> Vec<Measurement> {
    WASM_KEYS
        .iter()
        .map(|k| Measurement::missing(k, why))
        .collect()
}

/// The browser playground's wasm (ADR 0017 D8): built now as `just
/// playground` and `xtask test-wasm` build it (remapped paths, `wasm-opt`,
/// the path check), its size and `gzip -9n` size. Without `wasm-opt` or
/// `gzip` on `PATH` the sizes would not be comparable: not measured.
pub fn measure_wasm(root: &Path) -> Vec<Measurement> {
    let built = crate::wasm::build_host(root).and_then(|h| crate::wasm::build(root, &h));
    let w = match built {
        Ok(w) => w,
        Err(e) => return wasm_missing(&format!("the wasm build failed: {e}")),
    };
    if !w.optimised {
        return wasm_missing("wasm-opt (binaryen) is not on PATH");
    }
    let note = format!(
        "ceilings {} / {} B (D8)",
        crate::wasm::CEILING_BYTES,
        crate::wasm::CEILING_GZIP_BYTES
    );
    let mut m = vec![Measurement::value(
        WASM_KEYS[0],
        w.bytes as f64,
        note.clone(),
    )];
    m.push(match w.gzip_bytes {
        Some(gz) => Measurement::value(WASM_KEYS[1], gz as f64, note),
        None => Measurement::missing(WASM_KEYS[1], "gzip is not on PATH"),
    });
    m
}

/// Measures peak heap over `t/bench/*.raku` with `microraku --stats`.
pub fn measure_heap(root: &Path, binary: Option<&Path>) -> Measurement {
    const KEY: &str = "heap.peak_bytes_max";
    let Some(bin) = binary else {
        return Measurement::missing(KEY, "microraku binary not found");
    };
    let benches = util::collect_files(&[root.join("t/bench")], &["raku"]).unwrap_or_default();
    if benches.is_empty() {
        return Measurement::missing(KEY, "no t/bench/*.raku");
    }
    let mut worst: Option<(f64, String)> = None;
    for b in &benches {
        let mut cmd = Command::new(bin);
        cmd.arg("--stats").arg(b).current_dir(root);
        let out = runner::run_split(cmd, Duration::from_secs(120));
        let name = util::display_rel(root, b);
        let Some(peak) = json::number_field(&out.stderr, "peak_bytes") else {
            return Measurement::missing(
                KEY,
                format!(
                    "{name}: no \"peak_bytes\" in --stats output ({})",
                    out.describe_exit()
                ),
            );
        };
        if worst.as_ref().is_none_or(|(w, _)| peak > *w) {
            worst = Some((peak, name));
        }
    }
    let (v, name) = worst.expect("at least one bench");
    Measurement::value(KEY, v, format!("worst: {name}"))
}

/// Runs `tools/run-qemu` (if present) and collects instruction counts, plus
/// the firmware's `flash.vm_bytes_max` from the same run
/// ([`parse_run_qemu_flash`]).
pub fn measure_qemu(root: &Path, log: Option<&Path>) -> Vec<Measurement> {
    let text = if let Some(log) = log {
        match fs::read_to_string(log) {
            Ok(t) => t,
            Err(e) => {
                return vec![Measurement::missing(
                    "qemu.*",
                    format!("{}: {e}", log.display()),
                )]
            }
        }
    } else {
        let runner_path = root.join("tools/run-qemu");
        if !util::is_executable(&runner_path) {
            return vec![Measurement::missing("qemu.*", "tools/run-qemu not found")];
        }
        let mut cmd = Command::new(&runner_path);
        cmd.current_dir(root);
        let out = runner::run_merged(cmd, Duration::from_secs(900));
        if !out.success() {
            return vec![Measurement::missing(
                "qemu.*",
                format!("tools/run-qemu: {}", out.describe_exit()),
            )];
        }
        let mut text = out.stdout;
        // The other lanes (ADR 0014 D8, ADR 0018 D12): the same suite as
        // ARMv6-M code, and as rv32imac and rv32imc code on `virt`.
        for (target, lane) in QEMU_LANES {
            let mut cmd = Command::new(&runner_path);
            cmd.current_dir(root).env("MICRORAKU_QEMU_TARGET", target);
            let out = runner::run_merged(cmd, Duration::from_secs(900));
            if out.success() {
                text.push_str(&out.stdout);
            } else {
                text.push_str(&format!(
                    "# tools/run-qemu ({lane}) failed: {}\n",
                    out.describe_exit()
                ));
            }
        }
        // The standalone REPL's counts and the firmware with the compiler:
        // the `repl` group of tools/test-qemu-tether (ADR 0012), on every
        // lane; the board lanes' `board` group adds the run path's stack
        // and the boot figures.
        let tether = root.join("tools/test-qemu-tether");
        if util::is_executable(&tether) {
            let lanes = QEMU_LANES.iter().map(|&(t, _)| (Some(t), "repl board"));
            for (target, groups) in std::iter::once((None, "repl")).chain(lanes) {
                let mut cmd = Command::new(&tether);
                cmd.current_dir(root).env("MICRORAKU_QEMU_TETHER_GROUPS", groups);
                if let Some(t) = target {
                    cmd.env("MICRORAKU_QEMU_TARGET", t);
                }
                let out = runner::run_merged(cmd, Duration::from_secs(600));
                if out.success() {
                    text.push_str(&out.stdout);
                } else {
                    text.push_str("# tools/test-qemu-tether failed: no repl counts\n");
                }
            }
        }
        text
    };
    measure_qemu_text(&text)
}

/// `flash.vm_compiler_bytes_max` from tools/test-qemu-tether's
/// `# tether-flash-bytes: N` (the tether firmware it built: VM, builtins,
/// board runtime, parser and compiler; ADR 0012).
pub fn parse_tether_flash(output: &str) -> Vec<Measurement> {
    let mut firmware = "";
    let mut out: Vec<Measurement> = Vec::new();
    for line in output.lines() {
        if let Some(p) = line.strip_prefix("# tether-firmware: ") {
            firmware = p.trim();
        } else if let Some(n) = line.strip_prefix("# tether-flash-bytes: ") {
            let Ok(b) = n.trim().parse::<u64>() else {
                continue;
            };
            let key = lane_flash_key("vm_compiler_bytes", lane_of_path(firmware));
            out.retain(|m| m.key != key);
            out.push(Measurement::value(
                &key,
                b as f64,
                format!("tools/test-qemu-tether: {firmware}"),
            ));
        }
    }
    out
}

/// The measurements in `tools/run-qemu` output: `qemu.*` instruction counts
/// and the firmware's `flash.vm_bytes_max`.
pub fn measure_qemu_text(text: &str) -> Vec<Measurement> {
    let mut m = parse_icounts(text);
    if m.is_empty() {
        m.push(Measurement::missing("qemu.*", "no `# icount` lines"));
    }
    // The firmware that produced these counts: its size is the flash
    // measurement of record (same build, whatever `CARGO_TARGET_DIR` is).
    m.extend(parse_run_qemu_flash(text));
    m.extend(parse_tether_flash(text));
    // MMU at 1M instructions from the GC interval logs (ADR 0015 D9).
    m.extend(crate::mmu::budget_measurements(text));
    m
}

/// Measures the incremental test cycle: build `port-host` (warm-up), drop
/// the compiled `vm-core` artifacts (as if `vm-core` had been edited), then
/// time the rebuild plus the spec suite.
///
/// Everything happens in a dedicated target directory,
/// `<$CARGO_TARGET_DIR or target>/budgets-cycle`, and no source file is
/// touched, so the measurement does not invalidate anyone else's build in a
/// shared checkout. The first run pays for a full build there (untimed).
pub fn measure_cycle(root: &Path, flaky: &crate::idlist::IdList) -> Measurement {
    const KEY: &str = "cycle.incremental_test_seconds_max";
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| root.join("target"), |d| util::absolute(Path::new(&d)))
        .join("budgets-cycle");
    let cargo_run = |args: &[&str]| {
        let mut cmd = Command::new(&cargo);
        cmd.args(args)
            .arg("--target-dir")
            .arg(&target_dir)
            .current_dir(root);
        runner::run_merged(cmd, Duration::from_secs(1800))
    };
    let build = || {
        cargo_run(&[
            "build",
            "--quiet",
            "--profile",
            "test-fast",
            "-p",
            "port-host",
        ])
    };
    let warm = build();
    if !warm.success() {
        return Measurement::missing(
            KEY,
            format!("port-host build failed ({})", warm.describe_exit()),
        );
    }
    let clean = cargo_run(&[
        "clean",
        "--quiet",
        "--profile",
        "test-fast",
        "-p",
        "vm-core",
    ]);
    if !clean.success() {
        return Measurement::missing(
            KEY,
            format!("cargo clean -p vm-core failed ({})", clean.describe_exit()),
        );
    }
    let start = Instant::now();
    let rebuilt = build();
    if !rebuilt.success() {
        return Measurement::missing(KEY, format!("rebuild failed ({})", rebuilt.describe_exit()));
    }
    let binary = target_dir.join("test-fast").join(format!(
        "{}{}",
        util::MICRORAKU_BIN,
        std::env::consts::EXE_SUFFIX
    ));
    if !util::is_executable(&binary) {
        return Measurement::missing(KEY, "microraku binary not found after build");
    }
    let opts = crate::spec::SpecOptions {
        paths: vec![root.join("t/spec")],
        json: false,
        run: crate::spec::RunConfig {
            binary,
            cwd: root.to_path_buf(),
            timeout: Duration::from_secs(60),
            jobs: util::default_jobs(),
        },
        flaky: flaky.clone(),
        root: root.to_path_buf(),
    };
    let (_, code) = crate::spec::run_spec(&opts);
    let secs = start.elapsed().as_secs_f64();
    let note = if code == 0 {
        "vm-core rebuild + spec"
    } else {
        "vm-core rebuild + spec (spec failed)"
    };
    Measurement::value(KEY, (secs * 100.0).round() / 100.0, note)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUDGETS: &str = "[roast]\npassing_min = 10\n\n[flash]\nvm_bytes_max = 1000\nvm_compiler_bytes_max = 3000\n\n[heap]\npeak_bytes_max = 0\n\n[qemu]\nfib = 500\n\n[cycle]\nincremental_test_seconds_max = 10\n";

    /// A firmware build that fails (an ESP app image too big for its
    /// partition, say) regresses its key and fails `just budgets`; one
    /// that lacks a tool is "not measured".
    #[test]
    fn a_failed_firmware_build_regresses() {
        let doc =
            toml::parse("[flash]\nmicroraku_esp32c6_devkitc_bytes = 940000\n").unwrap();
        let too_big = runner::Output {
            status: Some(2),
            stdout: String::from(
                "# app-image-bytes: 990000\nBail out! build-esp: the app image is 990000 bytes; the app partition holds 983040 (ADR 0018 D6)\n",
            ),
            ..runner::Output::default()
        };
        let f = build_failure(
            "flash.microraku_esp32c6_devkitc_bytes",
            "tools/build-esp esp32c6-devkitc",
            &too_big,
        );
        let rows = compare(&doc, &[f]);
        assert_eq!(rows[0].status, Status::Regressed);
        assert!(rows[0].note.contains("the app partition holds"), "{}", rows[0].note);
        assert_eq!(exit_code(&rows), 1);
        let no_tool = runner::Output {
            status: Some(2),
            stdout: String::from("Bail out! build-esp: espflash not found on PATH\n"),
            ..runner::Output::default()
        };
        let f = build_failure("flash.microraku_esp32c6_devkitc_bytes", "x", &no_tool);
        let rows = compare(&doc, &[f]);
        assert_eq!(rows[0].status, Status::NotMeasured);
        assert_eq!(exit_code(&rows), 0);
        assert_eq!(
            ram_keys_of_flash_key("flash.microraku_esp32c3_rust_tethered_bytes"),
            [
                "ram.esp32c3_rust_tethered_static_bytes",
                "ram.esp32c3_rust_tethered_thread_stack_min",
                "ram.esp32c3_rust_tethered_gc_heap_min",
                "ram.esp32c3_rust_tethered_ram_code_bytes"
            ]
        );
        assert!(ram_keys_of_flash_key("flash.vm_bytes_max").is_empty());
    }

    #[test]
    fn directions() {
        assert_eq!(direction("passing_min"), Direction::Min);
        assert_eq!(direction("vm_bytes_max"), Direction::Max);
        assert_eq!(direction("fib"), Direction::Max);
    }

    #[test]
    fn compare_and_render() {
        let doc = toml::parse(BUDGETS).unwrap();
        let m = vec![
            Measurement::value("roast.passing_min", 12.0, ""),
            Measurement::value("flash.vm_bytes_max", 1200.0, "ports/qemu/target/x/size/vm"),
            Measurement::missing("flash.vm_compiler_bytes_max", "no ELF"),
            Measurement::value("heap.peak_bytes_max", 4096.0, ""),
            Measurement::value("qemu.fib", 500.0, ""),
            Measurement::value("qemu.sieve", 900.0, ""),
            Measurement::value("cycle.incremental_test_seconds_max", 3.5, ""),
        ];
        let rows = compare(&doc, &m);
        let st: Vec<(&str, Status)> = rows.iter().map(|r| (r.key.as_str(), r.status)).collect();
        assert_eq!(
            st,
            [
                ("roast.passing_min", Status::Improved),
                ("flash.vm_bytes_max", Status::Regressed),
                ("flash.vm_compiler_bytes_max", Status::NotMeasured),
                ("heap.peak_bytes_max", Status::NoBudget),
                ("qemu.fib", Status::Ok),
                ("cycle.incremental_test_seconds_max", Status::Improved),
                ("qemu.sieve", Status::NoBudget),
            ]
        );
        assert_eq!(exit_code(&rows), 1);
        let out = render(&rows);
        assert!(out.contains("flash.vm_bytes_max                             1000         1200       +200  REGRESSED\n"), "{out}");
        assert!(out.contains("not measured: no ELF\n"));
        assert!(out.contains("3.50"));
        assert!(out.contains("FAIL budgets:flash.vm_bytes_max  measured 1200 vs budget 1000\n"));
        assert!(out.ends_with(
            "# budgets: 1 ok, 2 improved, 1 regressed, 2 without budget, 1 not measured\n"
        ));
    }

    #[test]
    fn wasm_sizes_have_a_checkout_path_tolerance() {
        let doc = toml::parse(
            "[wasm]\nplayground_wasm_bytes = 1000000\nplayground_wasm_gzip_bytes = 400000\n",
        )
        .unwrap();
        let st = |raw: f64, gz: f64| {
            let rows = compare(
                &doc,
                &[
                    Measurement::value("wasm.playground_wasm_bytes", raw, ""),
                    Measurement::value("wasm.playground_wasm_gzip_bytes", gz, ""),
                ],
            );
            (rows[0].status, rows[1].status, rows[0].note.clone())
        };
        let (a, b, note) = st(1_000_900.0, 400_200.0);
        assert_eq!((a, b), (Status::Ok, Status::Ok));
        assert!(note.contains("tolerance"), "{note}");
        let (a, b, _) = st(1_001_025.0, 400_257.0);
        assert_eq!((a, b), (Status::Regressed, Status::Regressed));
        let (a, _, _) = st(999_000.0, 400_000.0);
        assert_eq!(a, Status::Improved);
    }

    #[test]
    fn zero_overflows_is_a_budget() {
        let doc = toml::parse("[qemu]\nreact-blink-gc-overflows = 0\npeak = 0\n").unwrap();
        let rows = compare(
            &doc,
            &[
                Measurement::value("qemu.react-blink-gc-overflows", 1.0, ""),
                Measurement::value("qemu.peak", 5.0, ""),
            ],
        );
        assert_eq!(rows[0].status, Status::Regressed);
        assert_eq!(rows[1].status, Status::NoBudget);
        let rows = compare(&doc, &[Measurement::value("qemu.react-blink-gc-overflows", 0.0, "")]);
        assert_eq!(rows[0].status, Status::Ok);
    }

    #[test]
    fn heap_added_zero_is_a_budget() {
        let doc = toml::parse("[qemu]\nt-heap-added = 0\nfib = 0\n").unwrap();
        let rows = compare(
            &doc,
            &[
                Measurement::value("qemu.t-heap-added", 16.0, ""),
                Measurement::value("qemu.fib", 16.0, ""),
            ],
        );
        let st = |k: &str| rows.iter().find(|r| r.key == k).map(|r| r.status);
        assert_eq!(st("qemu.t-heap-added"), Some(Status::Regressed));
        assert_eq!(st("qemu.fib"), Some(Status::NoBudget));
    }

    #[test]
    fn regressing_min() {
        let doc = toml::parse(BUDGETS).unwrap();
        let rows = compare(&doc, &[Measurement::value("roast.passing_min", 9.0, "")]);
        assert_eq!(rows[0].status, Status::Regressed);
        let rows = compare(&doc, &[]);
        assert_eq!(exit_code(&rows), 0);
        assert!(rows
            .iter()
            .all(|r| r.status == Status::NotMeasured || r.key == "heap.peak_bytes_max"));
    }

    #[test]
    fn ratchet_writes_each_key_into_its_owners_file() {
        use crate::util::testutil::TempDir;
        let t = TempDir::new("ratchet");
        t.write("budgets.toml", BUDGETS);
        t.write(
            "boards/pico2/budgets.toml",
            "[ram]\n# exact\npico2_static_bytes = 100  # .data + .bss\n",
        );
        let doc = read_budgets(t.path()).unwrap();
        let m = vec![
            Measurement::value("roast.passing_min", 12.0, ""),
            Measurement::value("flash.vm_bytes_max", 1200.0, ""),
            Measurement::value("heap.peak_bytes_max", 4096.0, ""),
            Measurement::value("qemu.sieve", 900.0, ""),
            Measurement::value("cycle.incremental_test_seconds_max", 3.5, ""),
            Measurement::value("ram.pico2_static_bytes", 96.0, ""),
            Measurement::value("ram.esp32c6_nesso_static_bytes", 35632.0, ""),
            Measurement::value("hw.esp32c6-nesso.idle_pct_min", 90.0, ""),
        ];
        let mut changed = set_values(t.path(), &ratchet(&compare(&doc, &m))).unwrap();
        changed.sort();
        assert_eq!(
            changed,
            [
                "boards/esp32c6-nesso/budgets.toml",
                "boards/pico2/budgets.toml",
                "budgets.toml"
            ]
        );
        let read = |rel: &str| fs::read_to_string(t.path().join(rel)).unwrap();
        assert_eq!(
            read("boards/pico2/budgets.toml"),
            "[ram]\n# exact\npico2_static_bytes = 96  # .data + .bss\n"
        );
        assert_eq!(
            read("boards/esp32c6-nesso/budgets.toml"),
            "[ram]\nesp32c6_nesso_static_bytes = 35632\n"
        );
        let d = toml::parse(&read("budgets.toml")).unwrap();
        assert_eq!(d.get("roast", "passing_min"), Some(&Value::Int(12)));
        assert_eq!(
            d.get("flash", "vm_bytes_max"),
            Some(&Value::Int(1000)),
            "regressions are not written"
        );
        assert_eq!(d.get("heap", "peak_bytes_max"), Some(&Value::Int(4096)));
        assert_eq!(d.get("qemu", "sieve"), Some(&Value::Int(900)));
        assert_eq!(
            d.get("cycle", "incremental_test_seconds_max"),
            Some(&Value::Int(10))
        );
        assert_eq!(d.get("ram", "esp32c6_nesso_static_bytes"), None);
        let merged = read_budgets(t.path()).unwrap();
        let get = |key: &str| merged.get("ram", key).cloned();
        assert_eq!(get("pico2_static_bytes"), Some(Value::Int(96)));
        assert_eq!(get("esp32c6_nesso_static_bytes"), Some(Value::Int(35632)));
        assert_eq!(merged.get("hw.esp32c6-nesso", "idle_pct_min"), None);
        let again = set_values(t.path(), &ratchet(&compare(&merged, &m))).unwrap();
        assert!(again.is_empty(), "{again:?}");
    }

    #[test]
    fn misplaced_keys_and_unknown_boards_fail_to_load() {
        use crate::util::testutil::TempDir;
        const ROOT: &str = "[roast]\npassing_min = 1\n\n[ram]\n# key meanings\n";
        const PICO2: &str = "[ram]\npico2_static_bytes = 1\n";
        let tree = |files: &[(&str, &str)]| {
            let t = TempDir::new("budgets-load");
            t.write("budgets.toml", ROOT);
            t.write("boards/pico2/budgets.toml", PICO2);
            for (rel, text) in files {
                t.write(rel, text);
            }
            let r = read_budgets(t.path());
            (t, r)
        };
        let (_t, ok) = tree(&[]);
        let pico2 = ok.unwrap().get("ram", "pico2_static_bytes").cloned();
        assert_eq!(pico2, Some(Value::Int(1)));

        let (_t, twice) = tree(&[("budgets.toml", &format!("[roast]\n{PICO2}"))]);
        let e = twice.unwrap_err();
        assert!(e.contains("ram.pico2_static_bytes"), "{e}");

        for (board, text) in [
            ("pico", "[ram]\npico2_thread_stack_min = 1\n"),
            ("pico", "[flash]\nmicroraku_pico2_bytes = 1\n"),
            ("pico2", "[ram]\npico_static_bytes = 1\n"),
            ("esp32s3-devkitc", "[hw.esp32s3-devkitc-v10]\nx = 1\n"),
            ("esp32s3-devkitc-v10", "[ram]\nesp32s3_devkitc_x = 1\n"),
            ("pico2", "[qemu]\nhello = 1\n"),
        ] {
            let rel = format!("boards/{board}/budgets.toml");
            let (_t, misplaced) = tree(&[(&rel, text)]);
            let e = misplaced.unwrap_err();
            let named = e.starts_with(&rel) && e.contains(" belongs in ");
            assert!(named, "{rel}: {e}");
        }

        let (_t, unknown) = tree(&[("boards/pico3/budgets.toml", "[ram]\n")]);
        assert!(unknown.unwrap_err().contains("boards/pico3"));
        let (_t, empty_dir) = tree(&[("boards/nope/README.md", "")]);
        assert!(empty_dir.unwrap_err().contains("boards/nope"));
    }

    #[test]
    fn a_board_key_belongs_to_the_longest_board_name_it_starts_with() {
        use Owner::{Board, Root};
        for (key, owner) in [
            ("ram.pico_static_bytes", Board("pico")),
            ("ram.pico_tethered_thread_stack_min", Board("pico")),
            ("ram.pico2_static_bytes", Board("pico2")),
            ("ram.pico2_tethered_ram_code_bytes", Board("pico2")),
            ("flash.microraku_pico_bytes", Board("pico")),
            ("flash.microraku_pico2_tethered_bytes", Board("pico2")),
            ("ram.nano_rp2040_gc_free_after_boot_min", Board("nano-rp2040")),
            ("ram.esp32s3_devkitc_static_bytes", Board("esp32s3-devkitc")),
            ("ram.esp32s3_devkitc_psram_static_bytes", Board("esp32s3-devkitc")),
            ("ram.esp32s3_devkitc_v10_static_bytes", Board("esp32s3-devkitc-v10")),
            ("flash.microraku_esp32s3_devkitc_tethered_bytes", Board("esp32s3-devkitc")),
            ("flash.microraku_esp32s3_devkitc_v10_bytes", Board("esp32s3-devkitc-v10")),
            ("flash.microraku_esp32s3_qemu_psram_bytes", Board("esp32s3-qemu")),
            ("ram.esp32s3_nano_rust_heap_idle_bytes", Board("esp32s3-nano")),
            ("hw.pico.idle_pct_min", Board("pico")),
            ("gc.pico2.max_pause_us", Board("pico2")),
            ("hw.esp32s3-devkitc-v10.idle_pct_min", Board("esp32s3-devkitc-v10")),
            ("hw.esp32s3-papers3-psram.idle_pct_min", Board("esp32s3-papers3")),
            ("gc.esp32s3-devkitc-tethered.max_pause_us", Board("esp32s3-devkitc")),
            ("flash.vm_bytes_max", Root),
            ("flash.microraku_qemu_suite_bytes", Root),
            ("ram.picoo_static_bytes", Root),
            ("hw.idle_pct_min", Root),
            ("hw.pico3.idle_pct_min", Root),
            ("qemu.heap-free-boot-v6m_min", Root),
            ("roast.passing_min", Root),
        ] {
            assert_eq!(owner_of(key), owner, "{key}");
        }
    }

    #[test]
    fn the_checked_in_budgets_load_with_each_key_in_its_owners_file() {
        let doc = read_budgets(&util::repo_root()).unwrap();
        assert!(doc.get("roast", "passing_min").is_some());
        assert!(doc.get("ram", "pico2_static_bytes").is_some());
        assert!(doc.get("hw.esp32c6-nesso", "idle_pct_min").is_some());
    }

    #[test]
    fn tether_flash_is_the_vm_with_the_compiler() {
        let out = "# tether-firmware: target/x/microraku-qemu-tether\n# tether-flash-bytes: 574544\n# icount repl-compile 120000000\n";
        let m = measure_qemu_text(out);
        let f = m
            .iter()
            .find(|m| m.key == "flash.vm_compiler_bytes_max")
            .unwrap();
        assert_eq!(f.value, Some(574544.0));
        assert!(f.note.contains("microraku-qemu-tether"));
        assert!(m.iter().any(|m| m.key == "qemu.repl-compile" && m.value == Some(120000000.0)));
    }

    #[test]
    fn flash_keys() {

        assert_eq!(flash_key("microraku-qemu"), "flash.vm_bytes_max");
        assert_eq!(flash_key("vm"), "flash.vm_bytes_max");
        assert_eq!(flash_key("x-vm-compiler"), "flash.vm_compiler_bytes_max");
        assert_eq!(
            flash_key("microraku-pico2"),
            "flash.microraku_pico2_bytes"
        );
        assert_eq!(
            flash_key("microraku-pico-tethered"),
            "flash.microraku_pico_tethered_bytes"
        );
    }

    #[test]
    fn firmware_builds_measure_the_budget_keys() {
        let keys: Vec<String> = board::builds(board::Purpose::Budgets)
            .iter()
            .map(firmware_key)
            .collect();
        for key in [
            "flash.microraku_pico2_bytes",
            "flash.microraku_pico_bytes",
            "flash.microraku_pico_tethered_bytes",
            "flash.microraku_nano_rp2040_bytes",
            "flash.microraku_esp32c6_devkitc_bytes",
            "flash.microraku_esp32c6_nesso_bytes",
            "flash.microraku_esp32c3_rust_bytes",
            "flash.microraku_esp32c3_rust_tethered_bytes",
            "flash.microraku_esp32c3_qemu_bytes",
            "flash.microraku_esp32s3_devkitc_bytes",
            "flash.microraku_esp32s3_devkitc_tethered_bytes",
            "flash.microraku_esp32s3_devkitc_psram_bytes",
            "flash.microraku_esp32s3_devkitc_v10_bytes",
            "flash.microraku_esp32s3_xiao_bytes",
            "flash.microraku_esp32s3_papers3_bytes",
            "flash.microraku_esp32s3_nano_bytes",
            "flash.microraku_esp32s3_qemu_bytes",
            "flash.microraku_esp32s3_qemu_psram_bytes",
        ] {
            assert!(keys.iter().any(|k| k == key), "{key} not built");
        }
    }

    #[test]
    fn icount_parsing() {
        let out = "ok 1 - fib\n# icount fib 12345\n#icount sieve.raku 99\n# icount bad x\n# other 1 2\n# icount fib 12000\n";
        let m = parse_icounts(out);
        assert_eq!(
            m,
            vec![
                Measurement::value("qemu.sieve_raku", 99.0, ""),
                Measurement::value("qemu.fib", 12000.0, "")
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn heap_and_flash_measurement() {
        use crate::util::testutil::TempDir;
        let t = TempDir::new("budgets");
        let bin = t.script(
            "bin/microraku",
            r#"case "$2" in *big*) echo '{"peak_bytes": 9000, "allocs": 3}' >&2;; *) echo '{"peak_bytes":100}' >&2;; esac"#,
        );
        assert_eq!(measure_heap(t.path(), Some(&bin)).value, None);
        t.write("t/bench/small.raku", "");
        t.write("t/bench/big.raku", "");
        let m = measure_heap(t.path(), Some(&bin));
        assert_eq!(m.value, Some(9000.0));
        assert_eq!(m.note, "worst: t/bench/big.raku");
        assert_eq!(measure_heap(t.path(), None).value, None);

        assert!(measure_flash_in(t.path(), None)
            .iter()
            .all(|m| m.value.is_none()));
        let mut elf = vec![0u8; 0x34];
        elf[..6].copy_from_slice(b"\x7fELF\x01\x01");
        elf[0x20..0x24].copy_from_slice(&0x34u32.to_le_bytes());
        elf[0x2e] = 40;
        elf[0x30] = 1;
        let mut sh = [0u8; 40];
        sh[4] = 1; // PROGBITS
        sh[8] = 6; // ALLOC|EXEC
        sh[20..24].copy_from_slice(&777u32.to_le_bytes());
        elf.extend_from_slice(&sh);
        let p = t
            .path()
            .join("ports/qemu/target/thumbv8m.main-none-eabihf/size/microraku-vm");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, &elf).unwrap();
        let m = measure_flash_in(t.path(), None);
        let vm = m.iter().find(|m| m.key == "flash.vm_bytes_max").unwrap();
        assert_eq!(vm.value, Some(777.0));
        assert!(m
            .iter()
            .any(|m| m.key == "flash.vm_compiler_bytes_max" && m.value.is_none()));

        // Regression: agents build with CARGO_TARGET_DIR, and a stale ELF
        // under ports/*/target used to be the only one measured. The newest
        // ELF wins, wherever it is (even when it is smaller).
        let elf_of = |size: u32| {
            let mut e = elf.clone();
            let at = e.len() - 40 + 20;
            e[at..at + 4].copy_from_slice(&size.to_le_bytes());
            e
        };
        let agent = t.path().join("target/agent");
        let fresh = agent.join("thumbv8m.main-none-eabihf/release/microraku-qemu");
        fs::create_dir_all(fresh.parent().unwrap()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&fresh, elf_of(999)).unwrap();
        let m = measure_flash_in(t.path(), Some(&agent));
        let vm = m.iter().find(|m| m.key == "flash.vm_bytes_max").unwrap();
        assert_eq!(vm.value, Some(999.0));
        assert_eq!(
            vm.note,
            "target/agent/thumbv8m.main-none-eabihf/release/microraku-qemu"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&p, elf_of(500)).unwrap();
        let m = measure_flash_in(t.path(), Some(&agent));
        let vm = m.iter().find(|m| m.key == "flash.vm_bytes_max").unwrap();
        assert_eq!(vm.value, Some(500.0));

        // The rp2 port: cargo's `microraku-rp2` (any board) is skipped, the
        // tools' per-board copy is measured under its board's key.
        let rp2 = t.path().join("ports/rp2/target/thumbv8m.main-none-eabihf/release");
        fs::create_dir_all(&rp2).unwrap();
        fs::write(rp2.join("microraku-rp2"), elf_of(640)).unwrap();
        fs::write(rp2.join("microraku-pico2.elf"), elf_of(641)).unwrap();
        fs::write(rp2.join("microraku-pico2.uf2"), elf_of(642)).unwrap();
        let m = measure_flash_in(t.path(), None);
        let pico2 = m.iter().find(|m| m.key == "flash.microraku_pico2_bytes").unwrap();
        assert_eq!(pico2.value, Some(641.0));
        assert!(m.iter().all(|m| !m.key.contains("rp2_bytes")));
        // The ESP port's cargo ELF is skipped too, until its per-board
        // keys (ADR 0018 D13, M9 step 5).
        let esp = t
            .path()
            .join("ports/esp/target/riscv32imc-unknown-none-elf/release");
        fs::create_dir_all(&esp).unwrap();
        fs::write(esp.join("microraku-esp"), elf_of(650)).unwrap();
        let m = measure_flash_in(t.path(), None);
        assert!(m.iter().all(|m| !m.key.contains("esp_bytes")));

        // A board's own target directory (ADR 0024 D4) and a chip's: their
        // copies are measured, and the newest copy of a board wins over an
        // older one in the port's target directory.
        fs::write(esp.join("microraku-esp32c3-rust.elf"), elf_of(660)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let board = t
            .path()
            .join("ports/esp/target/board/esp32c3-rust/riscv32imc-unknown-none-elf/release");
        fs::create_dir_all(&board).unwrap();
        fs::write(board.join("microraku-esp"), elf_of(661)).unwrap();
        fs::write(board.join("microraku-esp32c3-rust.elf"), elf_of(662)).unwrap();
        fs::write(board.join("microraku-esp32c3-rust.overflow-test"), elf_of(663)).unwrap();
        let chip = t
            .path()
            .join("ports/rp2/target/chip/rp2040/thumbv6m-none-eabi/release");
        fs::create_dir_all(&chip).unwrap();
        fs::write(chip.join("microraku-nano-rp2040.elf"), elf_of(670)).unwrap();
        let m = measure_flash_in(t.path(), None);
        let c3 = m
            .iter()
            .find(|m| m.key == "flash.microraku_esp32c3_rust_bytes")
            .unwrap();
        assert_eq!(c3.value, Some(662.0));
        assert_eq!(
            c3.note,
            "ports/esp/target/board/esp32c3-rust/riscv32imc-unknown-none-elf/release/microraku-esp32c3-rust.elf"
        );
        let nano = m
            .iter()
            .find(|m| m.key == "flash.microraku_nano_rp2040_bytes")
            .unwrap();
        assert_eq!(nano.value, Some(670.0));
        assert!(m.iter().all(|m| !m.key.contains("esp_bytes") && !m.key.contains("overflow")));
    }

    #[test]
    fn both_lanes_have_their_own_keys() {
        let out = "# firmware: t/thumbv8m.main-none-eabihf/release/microraku-qemu\n# flash-bytes: 300\n# icount hello 5\n\
                   # firmware: t/thumbv6m-none-eabi/release/microraku-qemu\n# flash-bytes: 310\n# icount hello-v6m 6\n\
                   # tether-firmware: t/thumbv8m.main-none-eabihf/release/microraku-qemu-tether\n# tether-flash-bytes: 600\n\
                   # tether-firmware: t/thumbv6m-none-eabi/release/microraku-qemu-tether\n# tether-flash-bytes: 620\n# icount stack-peak-v6m 12000\n";
        let m = measure_qemu_text(out);
        let get = |k: &str| m.iter().find(|m| m.key == k).and_then(|m| m.value);
        assert_eq!(get("flash.vm_bytes_max"), Some(300.0));
        assert_eq!(get("flash.vm_bytes_v6m_max"), Some(310.0));
        assert_eq!(get("flash.vm_compiler_bytes_max"), Some(600.0));
        assert_eq!(get("flash.vm_compiler_bytes_v6m_max"), Some(620.0));
        assert_eq!(get("qemu.hello"), Some(5.0));
        assert_eq!(get("qemu.hello-v6m"), Some(6.0));
        assert_eq!(get("qemu.stack-peak-v6m"), Some(12000.0));
        assert_eq!(flash_key_lane("microraku-qemu-suite", "-v6m"), None);
        assert_eq!(flash_key_lane("microraku-qemu-esp-suite", "-rv32"), None);
        // The RISC-V lanes (ADR 0018 D13).
        let out = "# firmware: p/qemu-esp/target/riscv32imac-unknown-none-elf/release/microraku-qemu-esp\n# flash-bytes: 400\n# icount hello-rv32 7\n\
                   # firmware: p/qemu-esp/target/riscv32imc-unknown-none-elf/release/microraku-qemu-esp\n# flash-bytes: 401\n# icount hello-rv32imc 8\n\
                   # tether-firmware: p/riscv32imac-unknown-none-elf/release/microraku-qemu-esp-tether\n# tether-flash-bytes: 800\n\
                   # tether-firmware: p/riscv32imc-unknown-none-elf/release/microraku-qemu-esp-tether\n# tether-flash-bytes: 801\n";
        let m = measure_qemu_text(out);
        let get = |k: &str| m.iter().find(|m| m.key == k).and_then(|m| m.value);
        assert_eq!(get("flash.vm_bytes_rv32_max"), Some(400.0));
        assert_eq!(get("flash.vm_bytes_rv32imc_max"), Some(401.0));
        assert_eq!(get("flash.vm_compiler_bytes_rv32_max"), Some(800.0));
        assert_eq!(get("flash.vm_compiler_bytes_rv32imc_max"), Some(801.0));
        assert_eq!(get("qemu.hello-rv32imc"), Some(8.0));
        assert_eq!(split_lane("hello-rv32imc"), ("hello", "-rv32imc"));
        assert_eq!(split_lane("hello-rv32"), ("hello", "-rv32"));
        assert_eq!(split_lane("hello"), ("hello", ""));
        // The suite the run packed, from its own line (the first lane's).
        let out = "# firmware: t/thumbv8m.main-none-eabihf/release/microraku-qemu
# flash-bytes: 300
# suite-flash-bytes: 552528
                   # firmware: t/thumbv6m-none-eabi/release/microraku-qemu
# flash-bytes: 310
# suite-flash-bytes: 552000
";
        let m = measure_qemu_text(out);
        let get = |k: &str| m.iter().find(|m| m.key == k).and_then(|m| m.value);
        assert_eq!(get("flash.microraku_qemu_suite_bytes"), Some(552528.0));
        assert_eq!(flash_key("microraku-qemu-suite"), "flash.microraku_qemu_suite_bytes");
    }

    #[test]
    fn run_qemu_flash_supersedes_the_scan() {
        let out = "# firmware: target/x/microraku-qemu\n# flash-bytes: 249636\n# ram-static-bytes: 1\n1..1\nok 1 - boot\n# icount vm-boot 10\n";
        let m = measure_qemu_text(out);
        assert!(m.contains(&Measurement::value("qemu.vm-boot", 10.0, "")));
        assert!(m.contains(&Measurement::value(
            "flash.vm_bytes_max",
            249636.0,
            "tools/run-qemu: target/x/microraku-qemu"
        )));
        assert!(parse_run_qemu_flash("1..0\n").is_empty());

        // A stale scan result is replaced by run-qemu's; a missing
        // newer entry never hides a measured one.
        let mut all = vec![
            Measurement::value("flash.vm_bytes_max", 225836.0, "ports/qemu/target/stale"),
            Measurement::missing("flash.vm_compiler_bytes_max", "no ELF"),
        ];
        supersede(&mut all, m);
        supersede(
            &mut all,
            vec![Measurement::missing("flash.vm_bytes_max", "skipped")],
        );
        let vm: Vec<_> = all
            .iter()
            .filter(|m| m.key == "flash.vm_bytes_max")
            .collect();
        assert_eq!(vm.len(), 1);
        assert_eq!(vm[0].value, Some(249636.0));
        let doc = toml::parse("[flash]\nvm_bytes_max = 225836\n").unwrap();
        let rows = compare(&doc, &all);
        assert_eq!(rows[0].status, Status::Regressed);
    }
}
