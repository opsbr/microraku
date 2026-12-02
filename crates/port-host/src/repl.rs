//! The REPL: multi-line input (continued while the parser reports an
//! incomplete construct), persistent top-level lexicals (each line's
//! definitions are exported globals the next line imports), errors that do
//! not end the session.

use std::io::{BufRead, Write};

use compiler::UnitKind;
use parser::{ParseContext, ReplParse};
use vm_core::Value;

use crate::host::{sorry, Host, Outcome};

pub fn run(host: &mut Host) -> u8 {
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    let mut ctx = ParseContext::new();
    let mut buf = String::new();
    let interactive = is_tty();
    if interactive {
        println!("Welcome to microraku (Pico profile). Ctrl-D to exit.");
    }
    let mut n = 0;
    loop {
        if interactive {
            print!("{}", if buf.is_empty() { "> " } else { "* " });
            let _ = std::io::stdout().flush();
        }
        let Some(Ok(line)) = lines.next() else {
            break;
        };
        if !buf.is_empty() {
            buf.push('\n');
        }
        buf.push_str(&line);
        let unit = match ctx.parse_repl(&buf) {
            ReplParse::Incomplete(_) => continue,
            ReplParse::Error(e) => {
                eprintln!("===SORRY!=== {}", e.render());
                buf.clear();
                continue;
            }
            ReplParse::Complete(u) => u,
        };
        buf.clear();
        if unit.stmts.is_empty() {
            continue;
        }
        n += 1;
        let name = format!("<repl-{n}>");
        let opts = compiler::CompileOptions {
            source_name: name.clone(),
            kind: UnitKind::Repl,
        };
        let env = host.env.clone();
        // Defence in depth: a compiler bug must not end the session.
        let compiled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            compiler::compile(&unit, &env, &opts, None)
        }));
        let img = match compiled {
            Ok(Ok(i)) => i,
            Ok(Err(e)) => {
                eprintln!("{}", sorry(&name, &e));
                continue;
            }
            Err(_) => {
                eprintln!("===SORRY!=== internal compiler error in {name} (please report)");
                continue;
            }
        };
        let before = host.written;
        let bytes: &'static [u8] = Box::leak(img.into_boxed_slice());
        let idx = match host.vm.load_image(bytes) {
            Ok(i) => i,
            Err(e) => {
                eprintln!("microraku: {}", e.render());
                continue;
            }
        };
        host.env.add_repl_exports(bytes);
        if host.vm.start_main(idx).is_err() {
            continue;
        }
        match host.run_to_end() {
            Outcome::Done(v) => {
                // Show the value when the line printed nothing.
                if host.written == before && v != Value::NIL && !v.is_empty() {
                    if let Ok(s) = host.vm.format(v, vm_core::fmt::Mode::Gist) {
                        host.flush();
                        println!("{s}");
                    }
                }
            }
            Outcome::Died => {
                if host.vm.exit_code.is_some() {
                    host.flush();
                    return host.finish(0);
                }
                host.vm.reset();
            }
        }
        host.flush();
    }
    if interactive {
        println!();
    }
    host.finish(0)
}

fn is_tty() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}
