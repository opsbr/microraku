//! `microraku`: the host CLI and REPL.
//!
//! ```text
//! microraku FILE.raku            run a file
//! microraku -e CODE              run code
//! microraku                      REPL
//! microraku --compile FILE -o OUT.mrbc     write the program's bytecode image
//!     [--chip NAME]: for the registers of that chip (`?mmio`, ADR 0014 D7)
//! microraku --compile-prelude -o OUT.mrbc  write the prelude image bundle
//! microraku --run-image OUT.mrbc           run a precompiled image (bundle);
//!     with several, the files before the last are boot: the heap is
//!     sealed after each (ADR 0015 D7), as after the prelude
//! microraku --compile-prelude --blob -o P.mrpl  the prelude blob for a board's flash
//!
//! microraku --board PORT                   tethered REPL on a board
//! microraku --board PORT FILE.raku | -e CODE  compile here, run on the board
//! microraku --board PORT --install FILE.raku  install (runs at power-up, and now)
//!     [--disasm]: print the image sent (and why constants run on the board)
//! microraku --board PORT --uninstall | --info | --reset
//!     PORT: a serial device (/dev/ttyACM0), tcp:HOST:PORT, unix:PATH or auto
//!     (docs/board.md)
//! microraku --board PORT --hard-reset      reset an ESP board through its
//!     USB-Serial-JTAG's RTS/DTR lines (a hung board too; ADR 0018 D5)
//! microraku --repl-echo                    REPL printing prompts and echoing
//!     piped input, as a terminal session reads (t/repl transcripts)
//! microraku --board PORT --repl-transcripts [--typed] FILE...  run t/repl transcripts
//!     on the board's standalone REPL (plain console), TAP on stdout
//!
//! microraku pkg COMMAND ...                MicroRaku packages: add, install, update,
//!     remove, list, search, check, prune (crate `pkg`, docs/packages.md)

//! options: --heap-limit BYTES  --rust-heap-limit BYTES  --stats  --events FILE
//!          --event-queue N (fake HAL event queue capacity, default 32)
//!          --trace-pins (pin writes on stderr at exit)  --hal-trace FILE
//!          --disasm  --no-prelude
//!          --print-allocs[=all] (where FILE allocates, without running it;
//!          ADR 0015 D6)
//!          -I DIR (module search directory, repeatable; also with --compile
//!          and --board; ADR 0013)
//! env: MICRORAKU_GC_STRESS=1, MICRORAKU_IMAGE_LISTS=1, MICRORAKU_PRELUDE_DIR=dir,
//!      MICRORAKU_RUST_HEAP_LIMIT=BYTES (as --rust-heap-limit),
//!      MICRORAKU_GC_INCREMENTAL=1 (built with the `incremental` feature:
//!      the incremental marking prototype, ADR 0015 D8)
//! ```
//!
//! Exit status: 0 on success, 1 on an uncaught exception or compile error
//! (message on stderr), 2 on usage errors; `exit(n)` exits with `n`.

mod allocs;
mod host;
mod repl;
mod rheap;

use std::io::Write;
use std::process::ExitCode;

use host::{Host, Opts};

/// Smallest `--heap-limit` accepted.
const MIN_HEAP: usize = 48 * 1024;

fn usage() -> ExitCode {
    eprintln!(
        "usage: microraku [-I DIR]... [--heap-limit BYTES] [--rust-heap-limit BYTES] [--stats] [--events FILE]\n\
         \x20      [--event-queue N] [--trace-pins] [--hal-trace FILE] [--disasm] FILE.raku | -e CODE\n\
         \x20      microraku [-I DIR]... --print-allocs[=all] FILE.raku | -e CODE\n\
         \x20      microraku --compile FILE.raku -o OUT.mrbc [--chip rp2350|rp2040]\n\
         \x20      microraku --compile-prelude -o OUT.mrbc\n\
         \x20      microraku [--no-prelude] --run-image IMAGE.mrbc...\n\
         \x20      microraku --compile-prelude --blob -o PRELUDE.mrpl\n\
         \x20      microraku --board PORT [--disasm] [FILE.raku | -e CODE | --install FILE.raku]\n\
         \x20      microraku --board PORT --uninstall | --info | --reset | --hard-reset\n\
         \x20      microraku --board PORT --repl-transcripts [--typed] FILE...\n\
         \x20      microraku pkg add|install|update|remove|list|search|check|prune ...  (microraku pkg help)\n\
         \x20      microraku [--repl-echo]  (REPL)"

    );
    ExitCode::from(2)
}

enum Action {
    Run { name: String, src: String },
    Repl,
    Compile { file: String, out: String },
    CompilePrelude { out: String, blob: bool },
    RunImages(Vec<String>),
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // `microraku pkg ...`: the package manager (ADR 0013, phase 2).
    if args.first().map(String::as_str) == Some("pkg") {
        return ExitCode::from(pkg::cli::main(&args[1..]).clamp(0, 255) as u8);
    }
    let mut opts = Opts::default();
    let mut action = None;
    let mut out = None;
    let mut compile_file = None;
    let mut compile_prelude = false;
    let mut images = Vec::new();
    let mut board: Option<String> = None;
    let mut board_action: Option<tether::session::Action> = None;
    let mut blob = false;
    let mut repl_echo = false;
    let mut host_only: Vec<&'static str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let value = |i: &mut usize| -> Option<String> {
            *i += 1;
            args.get(*i).cloned()
        };
        match a {
            "-e" => {
                let Some(code) = value(&mut i) else {
                    return usage();
                };
                action = Some(Action::Run {
                    name: String::from("-e"),
                    src: code,
                });
                i += 1;
                // Remaining arguments belong to the program.
                opts.program_args = args[i..].to_vec();
                break;
            }
            "-I" => {
                // A module search directory (ADR 0013), repeatable.
                let Some(v) = value(&mut i) else {
                    return usage();
                };
                opts.include.push(v.into());
            }
            _ if a.starts_with("-I") && a.len() > 2 => opts.include.push(a[2..].into()),
            "--heap-limit" => {
                host_only.push("--heap-limit");
                let Some(v) = value(&mut i) else {
                    return usage();
                };
                match v.parse::<usize>() {
                    // The builtin classes plus the prelude need about 40 KB.
                    Ok(n) if n >= MIN_HEAP => opts.heap = n,
                    _ => {
                        eprintln!(
                            "microraku: --heap-limit needs a byte count of at least {MIN_HEAP} (the builtins and the prelude need about 40 KB)"
                        );
                        return ExitCode::from(2);
                    }
                }
            }
            "--rust-heap-limit" => {
                host_only.push("--rust-heap-limit");
                let Some(v) = value(&mut i) else {
                    return usage();
                };
                match v.parse::<usize>() {
                    Ok(n) => opts.rust_heap_limit = Some(n),
                    Err(_) => {
                        eprintln!("microraku: --rust-heap-limit needs a byte count");
                        return ExitCode::from(2);
                    }
                }
            }
            "--stats" => {
                host_only.push("--stats");
                opts.stats = true;
            }
            "--disasm" => opts.disasm = true,
            "--print-allocs" => opts.print_allocs = Some(false),
            "--print-allocs=all" => opts.print_allocs = Some(true),
            "--repl-echo" => repl_echo = true,
            "--no-prelude" => opts.no_prelude = true,
            "--events" => {
                host_only.push("--events");
                let Some(v) = value(&mut i) else {
                    return usage();
                };
                opts.events = Some(v);
            }
            "--event-queue" => {
                host_only.push("--event-queue");
                let Some(v) = value(&mut i) else {
                    return usage();
                };
                match v.parse::<usize>() {
                    Ok(n) if n >= 1 => opts.event_queue = Some(n),
                    _ => {
                        eprintln!("microraku: --event-queue needs a capacity of at least 1");
                        return ExitCode::from(2);
                    }
                }
            }
            "--trace-pins" => {
                host_only.push("--trace-pins");
                opts.trace_pins = true;
            }
            "--hal-trace" => {
                host_only.push("--hal-trace");
                let Some(v) = value(&mut i) else {
                    return usage();
                };
                opts.hal_trace = Some(v);
            }
            "--compile" => {
                let Some(v) = value(&mut i) else {
                    return usage();
                };
                compile_file = Some(v);
            }
            "--compile-prelude" => compile_prelude = true,
            "--blob" => blob = true,
            "--board" => {
                let Some(v) = value(&mut i) else {
                    return usage();
                };
                board = Some(v);
            }
            "--install" => {
                let Some(v) = value(&mut i) else {
                    return usage();
                };
                let src = match std::fs::read_to_string(&v) {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("microraku: cannot read {v}: {e}");
                        return ExitCode::from(2);
                    }
                };
                board_action = Some(tether::session::Action::Install { name: v, src });
            }
            "--uninstall" => board_action = Some(tether::session::Action::Uninstall),
            "--info" => board_action = Some(tether::session::Action::Info),
            "--repl-transcripts" => {
                // Test tool: the remaining arguments are transcript files.
                board_action = Some(tether::session::Action::Transcripts {
                    files: args[i + 1..].to_vec(),
                });
                break;
            }
            "--reset" => board_action = Some(tether::session::Action::Reset),
            "--hard-reset" => board_action = Some(tether::session::Action::HardReset),
            // Test tools (tools/test-qemu-tether, tools/run-hw): a
            // `test-commands` firmware overflows its stack, or hangs until
            // its watchdog resets it, on purpose.
            "--test-overflow" => board_action = Some(tether::session::Action::TestOverflow),
            "--test-hang" => board_action = Some(tether::session::Action::TestHang),
            "--chip" => {
                // `--compile --chip NAME`: the chip MMIO programs are for
                // (`?mmio`, ADR 0014 D7).
                host_only.push("--chip");
                let Some(v) = value(&mut i) else {
                    return usage();
                };
                if rp2_logic::chip::Chip::named(&v).is_none() {
                    let known: Vec<&str> =
                        rp2_logic::chip::Chip::ALL.iter().map(|c| c.name()).collect();
                    eprintln!(
                        "microraku: unknown chip '{v}' for --chip (known: {})",
                        known.join(", ")
                    );
                    return ExitCode::from(2);
                }
                opts.chip = Some(v);
            }
            "-o" => {
                let Some(v) = value(&mut i) else {
                    return usage();
                };
                out = Some(v);
            }
            "--run-image" => {
                let Some(v) = value(&mut i) else {
                    return usage();
                };
                images.push(v);
            }
            "-h" | "--help" => return usage(),
            _ if a.starts_with('-') && a.len() > 1 => {
                eprintln!("microraku: unknown option {a}");
                return usage();
            }
            _ => {
                let src = match std::fs::read_to_string(a) {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("microraku: cannot read {a}: {e}");
                        return ExitCode::from(2);
                    }
                };
                action = Some(Action::Run {
                    name: String::from(a),
                    src,
                });
                opts.program_args = args[i + 1..].to_vec();
                break;
            }
        }
        i += 1;
    }
    if let Some(port) = board {
        return board_main(
            &port,
            action,
            board_action,
            &host_only,
            &opts,
            &images,
            compile_file.is_some() || compile_prelude,
            repl_echo,
        );
    }
    if board_action.is_some() {
        eprintln!("microraku: --install, --uninstall, --info, --reset and --hard-reset need --board PORT");
        return usage();
    }
    if opts.chip.is_some() && compile_file.is_none() {
        // The host simulates the RP2350's registers; another chip's image
        // is for a board.
        eprintln!("microraku: --chip goes with --compile FILE -o OUT");
        return usage();
    }
    if let Some(file) = compile_file {
        let Some(out) = out.clone() else {
            return usage();
        };
        action = Some(Action::Compile { file, out });
    } else if compile_prelude {
        let Some(out) = out.clone() else {
            return usage();
        };
        action = Some(Action::CompilePrelude { out, blob });
    } else if !images.is_empty() {
        action = Some(Action::RunImages(images));
    }
    if opts.rust_heap_limit.is_none() {
        if let Ok(v) = std::env::var("MICRORAKU_RUST_HEAP_LIMIT") {
            opts.rust_heap_limit = v.parse().ok();
        }
    }
    if std::env::var("MICRORAKU_GC_STRESS")
        .map(|v| v == "1")
        .unwrap_or(false)
    {
        opts.gc_stress = true;
    }
    let action = action.unwrap_or(Action::Repl);
    let code = run(action, opts, repl::Style { echo: repl_echo });
    let _ = std::io::stdout().flush();
    code
}

fn run(action: Action, opts: Opts, style: repl::Style) -> ExitCode {
    let stats = opts.stats;
    let mut host = match Host::new(opts) {
        Ok(h) => h,
        Err(m) => {
            eprintln!("{m}");
            return ExitCode::from(1);
        }
    };
    let code = match action {
        Action::Run { name, src } => host.run_source(&name, &src),
        Action::Repl => repl::run(&mut host, style),
        Action::Compile { file, out } => host.compile_to_file(&file, &out),
        Action::CompilePrelude { out, blob: false } => host.compile_prelude_to_file(&out),
        Action::CompilePrelude { out, blob: true } => prelude_blob_to_file(&out),
        Action::RunImages(files) => host.run_image_files(&files),
    };
    host.flush();
    if let Err(m) = host.write_hal_traces() {
        eprintln!("{m}");
    }
    if stats {
        host.print_stats();
    }
    ExitCode::from(code)
}

/// `--compile-prelude --blob`: the prelude blob a board's flash holds
/// (`port_common::prelude`), compiled exactly as `--board` expects it.
fn prelude_blob_to_file(out: &str) -> u8 {
    match tether::FrontEnd::new() {
        Ok(front) => match std::fs::write(out, front.prelude_blob()) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("microraku: cannot write {out}: {e}");
                2
            }
        },
        Err(m) => {
            eprintln!("{m}");
            1
        }
    }
}

/// `--board PORT ...`: compile here, run on a board (crate `tether`).
#[allow(clippy::too_many_arguments)]
fn board_main(
    port: &str,
    action: Option<Action>,
    board_action: Option<tether::session::Action>,
    host_only: &[&str],
    opts: &Opts,
    images: &[String],
    compiling: bool,
    repl_echo: bool,
) -> ExitCode {
    use tether::session::Action as B;
    if let Some(o) = host_only.first() {
        eprintln!("microraku: {o} is not supported with --board (it configures the host's own VM)");
        return ExitCode::from(2);
    }
    if !images.is_empty() || compiling || opts.no_prelude || opts.print_allocs.is_some() {
        eprintln!("microraku: --board runs programs from source; --run-image, --compile, --print-allocs and --no-prelude are host-only");
        return ExitCode::from(2);
    }
    if !opts.program_args.is_empty() {
        eprintln!("microraku: program arguments are not supported with --board yet");
        return ExitCode::from(2);
    }
    let act = match (board_action, action) {
        (Some(a), None) => a,
        (None, Some(Action::Run { name, src })) => B::Run { name, src },
        (None, None) => B::Repl { echo: repl_echo },

        (Some(_), Some(_)) => {
            eprintln!(
                "microraku: give a program, or one of --install, --uninstall, --info, --reset, --hard-reset"
            );
            return usage();
        }
        (None, Some(_)) => return usage(),
    };
    if opts.disasm && !matches!(act, B::Run { .. } | B::Install { .. }) {
        eprintln!("microraku: --disasm with --board needs a program to run or install");
        return ExitCode::from(2);
    }
    ExitCode::from(tether::session::main_with(
        port,
        act,
        tether::LinkConfig::default(),
        opts.include.clone(),
        opts.disasm,
    ))
}
