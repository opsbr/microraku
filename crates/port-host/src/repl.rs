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
use modules::{Loader, ReplStep};
use parser::ParseContext;
use vm_core::Value;

use crate::host::{Host, Outcome};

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
    // Modules `use`d by the session (ADR 0013): the new modules of a line
    // run first, as an image of their own ([`load_modules`]).
    let mut loader = Loader::new(host.search_config(None));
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
        let unit = match loader.parse_repl(&mut ctx, &format!("<repl-{}>", n + 1), &buf) {
            ReplStep::Incomplete => continue,
            ReplStep::Error(e) => {
                host.flush();
                host.end_line();
                eprintln!("{e}");
                buf.clear();
                continue;
            }
            ReplStep::Complete(u) => u,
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
        // The modules this line loaded run first, in an image of their
        // own (Rakudo loads a module when its `use` compiles): a mainline
        // that dies fails the line, and the next `use` loads it again.
        match load_modules(host, &mut loader, &opts) {
            Loaded::Ok => {}
            Loaded::Failed => continue,
            Loaded::Exit => return host.finish(0),
        }
        // Defence in depth: a compiler bug must not end the session.
        let compiled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            host.compile_line(&mut loader, &unit, &opts)
        }));
        let linked = match compiled {
            Ok(Ok(l)) => l,
            Ok(Err(e)) => {
                loader.discard_pending();
                host.flush();
                host.end_line();
                eprintln!("{e}");
                continue;
            }
            Err(_) => {
                loader.discard_pending();
                host.flush();
                host.end_line();
                eprintln!("===SORRY!=== internal compiler error in {name} (please report)");
                continue;
            }
        };
        let img = linked.image;
        let before = host.written;
        let bytes: &'static [u8] = Box::leak(img.into_boxed_slice());
        let idx = match host.vm.load_image(bytes) {
            Ok(i) => i,
            Err(e) => {
                loader.discard_pending();
                host.flush();
                host.end_line();
                eprintln!("microraku: {}", e.render());
                continue;
            }
        };
        host.env.add_repl_exports(bytes);
        loader.mark_linked();
        for (name, info) in linked.info {
            host.env.add_info(&name, info);
        }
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

/// How [`load_modules`] went.
enum Loaded {
    /// No new modules, or their mainlines ran: compile the line.
    Ok,
    /// Reported; the line is skipped.
    Failed,
    /// A mainline called `exit`.
    Exit,
}

/// Links the modules the line's `use`s loaded (if any) into an image of
/// their own, loads it and runs their mainlines. On an error or a dying
/// mainline the modules are forgotten, so the session has none of their
/// imports and a later `use` loads them again (as Rakudo's REPL does).
fn load_modules(host: &mut Host, loader: &mut Loader, opts: &compiler::CompileOptions) -> Loaded {
    if loader.pending().is_empty() {
        return Loaded::Ok;
    }
    let failed = |host: &mut Host, loader: &mut Loader, msg: Option<String>| {
        loader.discard_pending();
        host.flush();
        host.end_line();
        if let Some(m) = msg {
            eprintln!("{m}");
        }
        Loaded::Failed
    };
    let compiled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        host.compile_modules(loader, opts)
    }));
    let linked = match compiled {
        Ok(Ok(l)) => l,
        Ok(Err(e)) => return failed(host, loader, Some(e)),
        Err(_) => {
            let m = format!(
                "===SORRY!=== internal compiler error in {} (please report)",
                opts.source_name
            );
            return failed(host, loader, Some(m));
        }
    };
    let bytes: &'static [u8] = Box::leak(linked.image.into_boxed_slice());
    let idx = match host.vm.load_image(bytes) {
        Ok(i) => i,
        Err(e) => return failed(host, loader, Some(format!("microraku: {}", e.render()))),
    };
    if host.vm.start_main(idx).is_err() {
        return failed(host, loader, None);
    }
    match host.run_to_end() {
        Outcome::Done(_) => {
            host.env.add_repl_exports(bytes);
            loader.mark_linked();
            for (name, info) in linked.info {
                host.env.add_info(&name, info);
            }
            Loaded::Ok
        }
        Outcome::Died => {
            if host.vm.exit_code.is_some() {
                host.flush();
                return Loaded::Exit;
            }
            host.vm.reset();
            failed(host, loader, None)
        }
    }
}

fn is_tty() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}
