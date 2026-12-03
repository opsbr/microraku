//! The REPL: multi-line input (continued while the parser reports an
//! incomplete construct), persistent top-level lexicals (each line's
//! definitions are exported globals the next line imports), `use` that
//! lasts for the session, `BEGIN`/`constant` evaluated at compile time,
//! errors that do not end the session. The board's standalone REPL
//! (`ports/common/runtime`, ADR 0012) prints the same transcript for the
//! same input; `t/repl/*.txt` holds the shared transcripts.
//!
//! `--repl-echo` prints the prompts (`> `, `* `) and, when standard input
//! is not a terminal, echoes each input line after its prompt, so a piped
//! session reads like the terminal one: `microraku --repl-echo < input`
//! reproduces a transcript. Like the board's console it starts every
//! prompt and every error report on a fresh line.

use std::io::{BufRead, Write};

use compiler::UnitKind;
use parser::{ParseContext, ReplParse};
use vm_core::Value;

use crate::host::{sorry, Host, Outcome};

/// How the REPL talks to its terminal.
#[derive(Clone, Copy, Default)]
pub struct Style {
    /// `--repl-echo`: prompts always, input echoed when not a terminal.
    pub echo: bool,
}

pub fn run(host: &mut Host, style: Style) -> u8 {
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    let mut ctx = ParseContext::new();
    let mut buf = String::new();
    let interactive = is_tty();
    let prompts = interactive || style.echo;
    let echo = style.echo && !interactive;
    if interactive {
        println!("Welcome to microraku (Pico profile). Ctrl-D to exit.");
    }
    host.track_line_start = style.echo;
    // Modules `use`d by earlier lines: every later line starts with them.
    let mut uses: Vec<String> = Vec::new();
    let mut n = 0;
    loop {
        let prompt = if buf.is_empty() { "> " } else { "* " };
        if prompts && !echo {
            host.flush();
            host.end_line();
            print!("{prompt}");
            let _ = std::io::stdout().flush();
        }
        let Some(Ok(line)) = lines.next() else {
            break;
        };
        if echo {
            host.flush();
            host.end_line();
            println!("{prompt}{line}");
            let _ = std::io::stdout().flush();
        }
        if prompts {
            // The terminal (or the echo) ended the line.
            host.at_line_start = true;
        }
        if !buf.is_empty() {
            buf.push('\n');
        }
        buf.push_str(&line);
        let unit = match ctx.parse_repl(&buf) {
            ReplParse::Incomplete(_) => continue,
            ReplParse::Error(e) => {
                host.flush();
                host.end_line();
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
            imports: uses.clone(),
            ..Default::default()
        };
        // Defence in depth: a compiler bug must not end the session.
        let compiled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            host.compile_unit(&unit, &opts)
        }));
        let img = match compiled {
            Ok(Ok(i)) => i,
            Ok(Err(e)) => {
                host.flush();
                host.end_line();
                eprintln!("{}", sorry(&name, &e));
                continue;
            }
            Err(_) => {
                host.flush();
                host.end_line();
                eprintln!("===SORRY!=== internal compiler error in {name} (please report)");
                continue;
            }
        };
        let before = host.written;
        let bytes: &'static [u8] = Box::leak(img.into_boxed_slice());
        let idx = match host.vm.load_image(bytes) {
            Ok(i) => i,
            Err(e) => {
                host.flush();
                host.end_line();
                eprintln!("microraku: {}", e.render());
                continue;
            }
        };
        host.env.add_repl_exports(bytes);
        for m in compiler::used_modules(&unit) {
            if !uses.contains(&m) {
                uses.push(m);
            }
        }
        if host.vm.start_main(idx).is_err() {
            continue;
        }
        match host.run_to_end() {
            Outcome::Done(v) => {
                // Show the value when the line printed nothing.
                if host.written == before && v != Value::NIL && !v.is_empty() {
                    if let Some(s) = host.gist(v) {
                        host.flush();
                        println!("{s}");
                        host.at_line_start = true;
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
    host.flush();
    if interactive {
        println!();
    } else if style.echo {
        host.end_line();
    }
    host.finish(0)
}

fn is_tty() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}
