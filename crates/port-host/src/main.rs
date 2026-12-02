//! `microraku`: the host CLI and REPL.
//!
//! ```text
//! microraku FILE.raku            run a file
//! microraku -e CODE              run code
//! microraku                      REPL
//! microraku --compile FILE -o OUT.mrbc     write the program's bytecode image
//! microraku --compile-prelude -o OUT.mrbc  write the prelude image bundle
//! microraku --run-image OUT.mrbc           run a precompiled image (bundle)
//! options: --heap-limit BYTES  --rust-heap-limit BYTES  --stats  --events FILE
//!          --event-queue N (fake HAL event queue capacity, default 32)
//!          --trace-pins (pin writes on stderr at exit)  --hal-trace FILE
//!          --disasm  --no-prelude
//! env: MICRORAKU_GC_STRESS=1, MICRORAKU_PRELUDE_DIR=dir,
//!      MICRORAKU_RUST_HEAP_LIMIT=BYTES (as --rust-heap-limit)
//! ```
//!
//! Exit status: 0 on success, 1 on an uncaught exception or compile error
//! (message on stderr), 2 on usage errors; `exit(n)` exits with `n`.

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
        "usage: microraku [--heap-limit BYTES] [--rust-heap-limit BYTES] [--stats] [--events FILE]\n\
         \x20      [--event-queue N] [--trace-pins] [--hal-trace FILE] [--disasm] FILE.raku | -e CODE\n\
         \x20      microraku --compile FILE.raku -o OUT.mrbc\n\
         \x20      microraku --compile-prelude -o OUT.mrbc\n\
         \x20      microraku [--no-prelude] --run-image IMAGE.mrbc...\n\
         \x20      microraku            (REPL)"
    );
    ExitCode::from(2)
}

enum Action {
    Run { name: String, src: String },
    Repl,
    Compile { file: String, out: String },
    CompilePrelude { out: String },
    RunImages(Vec<String>),
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut opts = Opts::default();
    let mut action = None;
    let mut out = None;
    let mut compile_file = None;
    let mut compile_prelude = false;
    let mut images = Vec::new();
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
            "--heap-limit" => {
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
            "--stats" => opts.stats = true,
            "--disasm" => opts.disasm = true,
            "--no-prelude" => opts.no_prelude = true,
            "--events" => {
                let Some(v) = value(&mut i) else {
                    return usage();
                };
                opts.events = Some(v);
            }
            "--event-queue" => {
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
            "--trace-pins" => opts.trace_pins = true,
            "--hal-trace" => {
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
    if let Some(file) = compile_file {
        let Some(out) = out.clone() else {
            return usage();
        };
        action = Some(Action::Compile { file, out });
    } else if compile_prelude {
        let Some(out) = out.clone() else {
            return usage();
        };
        action = Some(Action::CompilePrelude { out });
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
    let code = run(action, opts);
    let _ = std::io::stdout().flush();
    code
}

fn run(action: Action, opts: Opts) -> ExitCode {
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
        Action::Repl => repl::run(&mut host),
        Action::Compile { file, out } => host.compile_to_file(&file, &out),
        Action::CompilePrelude { out } => host.compile_prelude_to_file(&out),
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
