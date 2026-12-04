//! The standalone REPL on the plain console (ADR 0012): its input side.
//!
//! * **Input**: the console's line editor delivers physical lines
//!   (`Input::Line`); a line at the primary prompt may be a command
//!   (`:help`, `:info`, `:run`, `:new`, `:reset`, `:bootsel`, or one of
//!   the bare words `help`, `info`, `run`, `reset`, `bootsel` when the
//!   session has no sub of that name). Everything else is Raku, collected
//!   while the parser says the input is incomplete (`* ` prompt), at most
//!   [`Config::max_input`](crate::Config) bytes.
//! * **Compile and run**: `compile.rs` (the `standalone-repl` feature,
//!   default on). A board built without it is tethered-only (ADR 0014):
//!   the commands work, and Raku typed at the console gets one line
//!   saying where to run it instead.

use alloc::string::String;
use alloc::vec::Vec;

use bytecode::image::global;
use bytecode::Image;
use port_common::proto::{stream, InfoValue};

use super::{push_hex32, push_num, Runtime};
use crate::console::Mode;
use crate::platform::Platform;

/// What Raku typed at the console of a board without the compiler gets.
const TETHERED_ONLY: &str = "This board is tethered-only (no compiler): use microraku --board PORT on your computer, or :run for the installed program.\n";

/// The `:help` text.
const HELP: &str = "\
microraku REPL on the board: type Raku code; an unfinished input continues at `* `.
Commands (at the `> ` prompt):
  :help     this text
  :info     board, memory and REPL statistics
  :run      run the installed program (in a fresh VM)
  :new      start a new session (as Ctrl-D: its definitions are lost)
  :reset    reboot the board
  :bootsel  reboot into the USB bootloader (to flash new firmware)
Keys: Ctrl-C interrupts a running line or discards the input, Ctrl-D on an
empty line starts a new session, Up/Down recall earlier lines, Ctrl-U erases
the line.
From a computer: microraku --board PORT [FILE.raku | --install FILE.raku] (docs/board.md).
";

/// The `:help` text of a tethered-only board (ADR 0014 D3).
const HELP_TETHERED: &str = "\
microraku on a tethered-only board: it has no compiler, so programs and the
REPL run from a computer: microraku --board PORT [FILE.raku | -e CODE |
--install FILE.raku] (docs/board.md).
Commands (at the `> ` prompt):
  :help     this text
  :info     board and memory statistics
  :run      run the installed program (in a fresh VM)
  :reset    reboot the board
  :bootsel  reboot into the USB bootloader (to flash new firmware)
Keys: Ctrl-C interrupts the running program.
";

/// What a line at the primary prompt asks for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Command {
    Help,
    Info,
    Run,
    New,
    Reset,
    Bootsel,
}

fn command(text: &str) -> Option<(Command, bool)> {
    let (word, colon) = match text.strip_prefix(':') {
        Some(w) => (w, true),
        None => (text, false),
    };
    let c = match word {
        "help" => Command::Help,
        "info" => Command::Info,
        "run" => Command::Run,
        "reset" => Command::Reset,
        "bootsel" => Command::Bootsel,
        "new" if colon => Command::New,
        _ => return None,
    };
    Some((c, colon))
}

/// The memory peaks of compiles, for `INFO`.
#[derive(Clone, Copy, Default)]
pub(crate) struct ReplStats {
    pub(crate) compile_us_last: u32,
    /// The slowest compile that ran no compile-time code.
    pub(crate) compile_us_max: u32,
    /// The slowest compile that ran compile-time code (a constant table
    /// computed while the line compiles, ADR 0016): kept apart so that
    /// one table line does not hide the ordinary compiles' figure.
    pub(crate) const_compile_us_max: u32,
    /// The current compile ran compile-time code (set by the evaluator).
    #[cfg(feature = "standalone-repl")]
    pub(crate) evaluated: bool,
    /// Time of every compile so far, in nanoseconds (from the pause
    /// clock's ticks; under QEMU's `-icount shift=0` one instruction).
    pub(crate) compile_ns_total: u64,
    pub(crate) heap_peak: usize,
    pub(crate) stack_peak: usize,
}

impl<P: Platform> Runtime<P> {
    /// A line typed on the plain console.
    pub(super) fn plain_line(&mut self, l: &[u8]) {
        let Ok(text) = core::str::from_utf8(l) else {
            self.input.clear();
            self.repl_error("microraku: the input is not valid UTF-8\n");
            return;
        };
        if self.input.is_empty() {
            let t = text.trim();
            if t.is_empty() {
                self.prompt();
                return;
            }
            if let Some((c, colon)) = command(t) {
                // A bare word is Raku when the session has a sub, a
                // constant or a type of that name (`reset` must not
                // reboot the board when it names the user's own term).
                let shadowed = !colon && {
                    let mut name = String::from("&");
                    name.push_str(t);
                    self.session.as_ref().is_some_and(|s| {
                        s.vm_ref().has_global(&name)
                            || s.vm_ref().has_global(t)
                            || s.repl.is_term(t)
                    })
                };
                if !shadowed {
                    self.run_command(c);
                    return;
                }
            }
        } else {
            self.input.push('\n');
        }
        if !cfg!(feature = "standalone-repl") {
            self.repl_error(TETHERED_ONLY);
            return;
        }
        if self.input.len() + text.len() > self.config.max_input {
            self.input.clear();
            // A paste's further lines would run on their own (the body of
            // a half-pasted block at top level): they are discarded.
            self.con.start_discard();
            let mut m = String::from("microraku: input too long: ");
            push_num(&mut m, self.config.max_input as u64);
            m.push_str(
                " bytes at most on the board; run larger programs with `microraku --board PORT FILE.raku`\n",
            );
            self.repl_error(&m);
            return;
        }
        self.input.push_str(text);
        self.input_ready = true;
    }

    /// An error of the REPL itself: printed, then the prompt.
    pub(super) fn repl_error(&mut self, m: &str) {
        self.con.end_line();
        self.con.write_out(stream::STDERR, m.as_bytes());
        self.prompt();
    }

    fn run_command(&mut self, c: Command) {
        match c {
            Command::Help => self.con.say(if cfg!(feature = "standalone-repl") {
                HELP
            } else {
                HELP_TETHERED
            }),
            Command::Info => {
                let mut s = String::new();
                let mut pairs = self.info_pairs();
                pairs.retain(|(k, _)| !k.starts_with("repl-"));
                pairs.extend(self.info_pairs_more());
                self.repl_info(&mut pairs, true);
                for (k, v) in pairs {
                    s.push_str(k);
                    s.push_str(": ");
                    match v {
                        // In hex, as `microraku --board PORT --info` and
                        // the host's handshake messages show them.
                        InfoValue::Num(n) if k == "build-id" || k.ends_with("-crc") => {
                            push_hex32(&mut s, n)
                        }
                        InfoValue::Num(n) => push_num(&mut s, u64::from(n)),
                        InfoValue::Text(t) => s.push_str(&t),
                    }
                    s.push('\n');
                }
                self.con.say(&s);
            }
            Command::Run => match self.run_installed() {
                Ok(_) => return,
                Err(m) => {
                    self.con.say(&m);
                    self.con.say("\n");
                }
            },
            Command::New => {
                self.end_session(None);
                return;
            }
            Command::Bootsel => {
                // The board's sentence (ADR 0018 D3): what happens next, or
                // how to reach its bootloader when the firmware cannot.
                self.con.say(self.plat.info().bootsel);
                self.con.say("\n");
                self.con.flush(&mut self.transport);
                self.plat.reboot_to_bootloader();
            }
            Command::Reset => {
                self.con.say("resetting\n");
                self.con.flush(&mut self.transport);
                self.reset_requested = true;
                self.plat.reset();
                return;
            }
        }
        if self.job.is_none() {
            self.prompt();
        }
    }
}

/// The top-level `use`/`need`/`import`s of a program image (its `?use
/// <spec>` globals, ADR 0013) as the imports a REPL that continues in its
/// VM starts with (ADR 0012 R10).
///
/// An image compiled before ADR 0013 (installed before a firmware update;
/// an install survives one) has no `?use` globals: for it, the modules of
/// the qualified names it imports (`&Test::ok`, `Board::Pin`), as the
/// board guessed them before, so the REPL after such a program still has
/// `Pin`. An image with `use` statements always has `?use` globals, and a
/// new image without them refers to no module's names (a qualified name
/// needs its module loaded), so the fallback finds nothing there.
pub(super) fn program_uses(image: &[u8]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let mut legacy: Vec<String> = Vec::new();
    if let Ok(view) = Image::from_bytes(image) {
        for i in 0..view.global_count() {
            let g = view.global(i);
            if g.flags == global::DEFINE {
                if let Some(spec) = g.name.strip_prefix("?use ") {
                    if !v.iter().any(|x| x == spec) {
                        v.push(String::from(spec));
                    }
                }
            } else if g.flags & global::DEFINE == 0 {
                let n = g.name.trim_start_matches(['&', '$', '@', '%']);
                if let Some((m, rest)) = n.split_once("::") {
                    if !m.is_empty() && !rest.contains("::") && !legacy.iter().any(|x| x == m) {
                        legacy.push(String::from(m));
                    }
                }
            }
        }
    }
    if v.is_empty() {
        legacy
    } else {
        v
    }
}

impl<P: Platform> Runtime<P> {
    /// The REPL keys of `INFO`. The framed reply holds at most
    /// `MAX_PAYLOAD` bytes, so it gets the measurements only; `:info` on
    /// the console (`all`) adds the session's state.
    pub(super) fn repl_info(&self, v: &mut Vec<(&'static str, InfoValue)>, all: bool) {
        let st = &self.repl_stats;
        if all {
            let lines = self.session.as_ref().map_or(0, |s| s.repl.lines);
            v.push(("repl-lines", InfoValue::Num(lines)));
            v.push(("repl-max-depth", InfoValue::Num(self.config.max_depth)));
            v.push(("repl-compile-us-last", InfoValue::Num(st.compile_us_last)));
        }
        v.push(("repl-compile-us-max", InfoValue::Num(st.compile_us_max)));
        // A 64-bit count as decimal text: in nanoseconds a u32 is full
        // after 4.3 s of compiling, which a board up for a while passes.
        let mut ns = String::new();
        push_num(&mut ns, st.compile_ns_total);
        v.push(("repl-compile-ns", InfoValue::Text(ns)));
        v.push(("repl-heap-peak", InfoValue::Num(st.heap_peak as u32)));
        v.push(("repl-stack-peak", InfoValue::Num(st.stack_peak as u32)));
    }

    /// The prompt: `> `, or `* ` while the input continues. Releases the
    /// console's held input (type-ahead is replayed after it). While the
    /// console discards the rest of a paste, the prompt waits for it to
    /// end ([`Runtime::service`] prints it then): a `> ` always means the
    /// board reads input again, so what is typed after it is kept.
    pub(super) fn prompt(&mut self) {
        if self.con.discarding() {
            self.prompt_pending = true;
            return;
        }
        self.prompt_pending = false;
        let dropped = self.con.release();
        if dropped > 0 {
            // The input the discarded bytes belonged to is incomplete:
            // nothing after the gap may run, nor continue it.
            self.input.clear();
        }
        if self.con.mode() == Mode::Plain {
            self.con.end_line();
            if dropped > 0 {
                let mut m = String::from("[");
                push_num(&mut m, dropped as u64);
                m.push_str(" bytes of pasted input discarded: the board takes ");
                push_num(&mut m, crate::console::AHEAD_MAX as u64);
                m.push_str(" bytes ahead, ");
                push_num(&mut m, crate::console::LINE_MAX as u64);
                m.push_str(" per line]\n");
                self.con.say(&m);
            }
            self.con
                .say(if self.input.is_empty() { "> " } else { "* " });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "standalone-repl")]
    use compiler::CompileOptions;

    #[test]
    fn commands_and_bare_words() {
        assert!(command(":help") == Some((Command::Help, true)));
        assert!(command("help") == Some((Command::Help, false)));
        assert!(command(":new") == Some((Command::New, true)));
        assert!(command("new").is_none(), "bare `new` is Raku");
        assert!(command(":bootsel") == Some((Command::Bootsel, true)));
        assert!(command("say 1").is_none());
        assert!(command(":nope").is_none());
    }

    #[cfg(feature = "standalone-repl")]
    #[test]
    fn program_uses_are_its_module_imports() {
        let mut env = compiler::Env::new();
        for n in [
            "&say",
            "?mod Board",
            "Board::Pin",
            "Board::EXPORT::DEFAULT::Pin",
            "?mod Test",
            "&Test::EXPORT::DEFAULT::ok",
            "&Test::EXPORT::DEFAULT::plan",
        ] {
            env.add(n);
        }
        let opts = CompileOptions::default();
        let img = compiler::compile_str(
            "use Board; use Test :DEFAULT; ok 1; say 2; use Board",
            &env,
            &opts,
            None,
        )
        .ok()
        .expect("compiles");
        // The program's `?use` globals, in order, once each (ADR 0013).
        let uses = program_uses(&img);
        assert_eq!(uses, ["Board", "Test :DEFAULT"]);
        // No `use` at all: no imports.
        let img = compiler::compile_str("say 2", &env, &opts, None)
            .ok()
            .expect("compiles");
        assert!(program_uses(&img).is_empty());
    }

    #[cfg(feature = "standalone-repl")]
    #[test]
    fn program_uses_of_an_image_from_before_modules() {
        // An image compiled before ADR 0013 (no `?use` globals) imports
        // `&Board::Pin`-style names: the REPL after it still gets Board.
        let mut b = bytecode::ImageBuilder::new();
        for n in ["&say", "Board::Pin", "&Test::ok", "&Test::plan", "$Foo::Bar::x"] {
            assert!(b.add_global(n, 0).is_ok());
        }
        assert!(b.add_global("&main-helper", global::DEFINE).is_ok());
        let img = b.finish().ok().expect("image");
        assert_eq!(program_uses(&img), ["Board", "Test"]);
    }
}
