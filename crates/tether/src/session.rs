//! The tethered REPL and the `microraku --board` actions.

use std::io::{BufRead, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use port_common::proto::outcome;

use crate::ceval::Printed;
use crate::client::{format_info, Board, Error, Output, StdOutput};
use crate::front::{FrontEnd, ReplStep};
use crate::link::LinkConfig;
use crate::sigint;
use crate::transport::{self, HostTransport};

/// What `microraku --board PORT ...` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// The tethered REPL; `echo` (`--repl-echo`) prints the prompts and
    /// echoes piped input, as the host REPL does.
    Repl {
        /// `--repl-echo`.
        echo: bool,
    },
    /// Compile a program and run it on the board.
    Run {
        /// Its name (file name or `-e`).
        name: String,
        /// Its source.
        src: String,
    },
    /// Compile a program and install it (it runs at power-up, and now).
    Install {
        /// Its name.
        name: String,
        /// Its source.
        src: String,
    },
    /// Remove the installed program.
    Uninstall,
    /// Print board statistics.
    Info,
    /// Reboot the board (the protocol's `RESET`).
    Reset,
    /// Reset an ESP board through its console's modem lines
    /// (`--hard-reset`, ADR 0018 D5): works on a board that hangs, needs
    /// no handshake.
    HardReset,
    /// Overflow the board's stack on purpose (`--test-overflow`; a
    /// `test-commands` firmware only, ADR 0014 D8): it must fault and
    /// reset.
    TestOverflow,
    /// Hang the board on purpose (`--test-hang`; a `test-commands`
    /// firmware only): its watchdog must reset it one period later.
    TestHang,
    /// Run REPL transcripts (`t/repl/*.txt`) on the board's plain console
    /// (the standalone REPL) and report TAP: a test tool for tiers 1 and 2.
    Transcripts {
        /// The transcript files (those not targeting `board`, or `console` on
        /// a tethered-only board, are skipped).
        files: Vec<String>,
    },
}

/// Opens `port` and performs the handshake, printing its warnings.
pub fn connect(
    port: &str,
    front: &FrontEnd,
    config: LinkConfig,
) -> Result<Board<Box<dyn HostTransport>>, String> {
    let t = transport::open(port).map_err(|e| format!("microraku: {e}"))?;
    let board = Board::connect(t, front, config).map_err(|e| format!("microraku: {e}"))?;
    for w in &board.warnings {
        eprintln!("microraku: {w}");
    }
    Ok(board)
}

/// The name a program gets on the board: its file name.
fn program_name(path: &str) -> &str {
    std::path::Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(path)
}

/// Runs an action; returns the process exit status: the program's own for
/// a run, 1 for a compile error, 2 when the board cannot be used.
pub fn main(port: &str, action: Action, config: LinkConfig) -> u8 {
    main_with(port, action, config, Vec::new(), false)
}

/// Writes what compile-time code printed (ADR 0016 D8), in order.
fn print_compile_time(front: &mut FrontEnd, out: &mut dyn Output) {
    for p in front.take_printed() {
        match p {
            Printed::Out(b) => out.stdout(&b),
            Printed::Err(b) => out.stderr(&b),
        }
    }
}

/// [`main`] with `-I` module search directories (ADR 0013); `disasm`
/// (`--disasm`): print why constants run on the board and the image sent,
/// on standard error, as `microraku --disasm` does on the host.
pub fn main_with(
    port: &str,
    action: Action,
    config: LinkConfig,
    include: Vec<std::path::PathBuf>,
    disasm: bool,
) -> u8 {
    if let Action::Transcripts { files } = &action {
        return transcripts(port, files);
    }
    if action == Action::HardReset {
        return match transport::hard_reset(port) {
            Ok(m) => {
                eprintln!("microraku: {m}");
                0
            }
            Err(m) => {
                eprintln!("microraku: {m}");
                2
            }
        };
    }
    let mut front = match FrontEnd::new() {
        Ok(f) => f,
        Err(m) => {
            eprintln!("{m}");
            return 1;
        }
    };
    front.set_include(include);
    // Compile before touching the board: a typo should not need a board.
    let image = match &action {
        Action::Run { name, src } | Action::Install { name, src } => {
            match front.compile_program(name, src) {
                Ok(i) => Some(i),
                Err(m) => {
                    eprintln!("{m}");
                    return 1;
                }
            }
        }
        _ => None,
    };
    let mut board = match connect(port, &front, config) {
        Ok(b) => b,
        Err(m) => {
            eprintln!("{m}");
            return 2;
        }
    };
    // Compiled again for this board: the image records what it links
    // against and the chip of its registers (ADR 0014 D7), and its
    // constants are evaluated here (ADR 0016 D8).
    front.set_board(board.hello());
    let image = match (&action, image) {
        (Action::Run { name, src } | Action::Install { name, src }, Some(_)) => {
            let ram = matches!(action, Action::Run { .. });
            let r = front.compile_for_board(name, src, ram);
            print_compile_time(&mut front, &mut StdOutput);
            match r {
                Ok(i) => {
                    if disasm {
                        for n in front.take_notes() {
                            eprintln!("; {n}");
                        }
                        if let Ok(view) = bytecode::Image::from_bytes(&i) {
                            eprint!("{}", bytecode::disasm::disassemble(&view));
                        }
                    }
                    Some(i)
                }
                Err(m) => {
                    eprintln!("{m}");
                    let _ = board.bye();
                    return 1;
                }
            }
        }
        (_, image) => image,
    };
    let code = match (&action, image) {
        (Action::Run { name: path, .. }, Some(img)) => {
            let _g = sigint::Guard::install();
            match board.exec(&img, program_name(path), &mut StdOutput, sigint::flag()) {
                Ok(end) => end.exit,
                Err(e) => fail(&e),
            }
        }
        (Action::Install { name: path, .. }, Some(img)) => {
            let name = program_name(path);
            match board.install(&img, name) {
                Ok(_) => {
                    eprintln!(
                        "microraku: installed {name} ({} bytes) on {}; it runs at power-up",
                        img.len(),
                        board.hello().board
                    );
                    // Start it now, detached: the board keeps running it
                    // after this tool exits.
                    let interrupt = AtomicBool::new(false);
                    match start_detached(&mut board, &interrupt) {
                        Ok(()) => 0,
                        Err(e) => fail(&e),
                    }
                }
                Err(e) => fail(&e),
            }
        }
        (Action::Uninstall, _) => match board.uninstall() {
            Ok(()) => {
                eprintln!("microraku: uninstalled; the board starts with its console only");
                0
            }
            Err(e) => fail(&e),
        },
        (Action::Info, _) => match board.info() {
            Ok(info) => {
                print!("{}", format_info(&info));
                0
            }
            Err(e) => fail(&e),
        },
        (Action::Reset, _) => match board.reset() {
            Ok(()) => 0,
            Err(e) => fail(&e),
        },
        (Action::TestOverflow, _) => {
            match board.test_command(port_common::proto::test::STACK_OVERFLOW) {
                Ok(()) => 0,
                Err(e) => fail(&e),
            }
        }
        (Action::TestHang, _) => match board.test_hang() {
            Ok(()) => 0,
            Err(e) => fail(&e),
        },
        (Action::Repl { echo }, _) => {
            let stdin = std::io::stdin();
            let interactive = stdin.is_terminal();
            let mut input = stdin.lock();
            match repl_with(
                &mut board,
                &mut front,
                &mut input,
                &mut StdOutput,
                interactive,
                *echo,
            ) {
                Ok(code) => code,
                Err(e) => fail(&e),
            }
        }
        _ => 2,
    };
    // A board that resets (or hangs) reads no `BYE`.
    if !matches!(
        action,
        Action::Reset | Action::TestOverflow | Action::TestHang
    ) {
        let _ = board.bye();
    }
    code
}

/// `--repl-transcripts`: every board transcript, typed line by line and,
/// for those without control keys, pasted in one write; TAP on stdout.
fn transcripts(port: &str, files: &[String]) -> u8 {
    // `--typed` first: no pasted runs (the board receives nothing while it
    // compiles, so its compile-time counters are deterministic).
    let typed_only = files.first().is_some_and(|f| f == "--typed");
    let files = if typed_only { &files[1..] } else { files };
    use crate::transcript::{
        board_info, device_of, installed_program, new_session, run_board_timed, Device,
        LineTime, Transcript,
    };
    let step = Duration::from_secs(20);
    let mut t = match transport::open(port) {
        Ok(t) => t,
        Err(m) => {
            eprintln!("microraku: {m}");
            return 2;
        }
    };
    let mut cases = Vec::new();
    for f in files {
        match std::fs::read_to_string(f) {
            Ok(text) => {
                cases.push(Transcript::parse(f, &text));
            }
            Err(e) => {
                eprintln!("microraku: cannot read {f}: {e}");
                return 2;
            }
        }
    }
    // The board's installed program (for transcripts that depend on it),
    // its properties (requirement tags), and what compiles there: a
    // tethered-only board runs the `console` transcripts instead of the
    // `board` ones (ADR 0014 D3).
    let (installed, device, target): (Option<String>, Device, &str) =
        match new_session(&mut t, step).and_then(|()| board_info(&mut t, step)) {
            Ok(info) => {
                let tethered = info.iter().any(|(k, v)| k == "repl" && v == "tethered-only");
                (
                    installed_program(&info),
                    device_of(&info),
                    if tethered { "console" } else { "board" },
                )
            }
            Err(m) => {
                eprintln!("microraku: {port}: no `:info` from the plain console: {m}");
                return 2;
            }
        };
    cases.retain(|c| c.applies_to(target));
    let mut runs = Vec::new();
    for tr in &cases {
        runs.push((tr, false));
        if !typed_only && crate::transcript::pastable(tr) {
            runs.push((tr, true));
        }
    }
    println!("1..{}", runs.len());
    let mut failed = 0;
    let mut skipped = 0;
    let mut times: Vec<LineTime> = Vec::new();
    for (i, (tr, paste)) in runs.iter().enumerate() {
        let how = if *paste { "pasted" } else { "typed" };
        if let Some(why) = tr.unmet(&device) {
            skipped += 1;
            println!("ok {} - {} ({how}) # SKIP {why}", i + 1, tr.name);
            continue;
        }
        if !tr.fits_installed(installed.as_deref()) {
            println!(
                "ok {} - {} ({how}) # SKIP needs installed: {}; the board has {}",
                i + 1,
                tr.name,
                tr.installed.as_deref().unwrap_or("none"),
                installed.as_deref().unwrap_or("none")
            );
            continue;
        }
        match run_board_timed(&mut t, tr, *paste, step) {
            Ok((got, lt)) if got == tr.expected => {
                times.extend(lt);
                println!("ok {} - {} ({how})", i + 1, tr.name);
            }
            Ok((got, _)) => {
                failed += 1;
                println!("not ok {} - {} ({how})", i + 1, tr.name);
                for l in crate::transcript::diff(&tr.expected, &got).lines() {
                    println!("#   {l}");
                }
            }
            Err(m) => {
                failed += 1;
                println!("not ok {} - {} ({how}): {m}", i + 1, tr.name);
            }
        }
    }
    println!("# skipped by requirement tags: {skipped}");
    report_line_times(&mut times);
    // The board's own REPL statistics (since its boot), for budgets.
    match new_session(&mut t, step).and_then(|()| board_info(&mut t, step)) {
        Ok(info) => {
            for (k, v) in &info {
                if k.starts_with("repl-") || k.starts_with("rust-heap-") {
                    println!("# repl-info {k} {v}");
                }
            }
        }
        Err(m) => println!("# repl-info: no `:info` after the transcripts: {m}"),
    }
    u8::from(failed > 0)
}

/// Prints the typed lines' latencies (passing transcripts only): count,
/// median and the slowest line, as `# repl-line-*` comments.
/// Colon commands are left out: they compile nothing (`:new` boots a
/// VM, about 100 ms on a Pico 2).
fn report_line_times(times: &mut Vec<crate::transcript::LineTime>) {
    times.retain(|l| !l.line.starts_with(':'));
    if times.is_empty() {
        return;
    }
    times.sort_by_key(|l| l.took);
    let us = |d: Duration| d.as_micros();
    let median = times[times.len() / 2].took;
    let max = &times[times.len() - 1];
    println!("# repl-lines-timed {}", times.len());
    println!("# repl-line-us-median {}", us(median));
    println!("# repl-line-us-max {}", us(max.took));
    let mut line: String = max.line.chars().take(60).collect();
    if line.len() < max.line.len() {
        line.push_str("...");
    }
    println!("# repl-line-slowest {}: {line}", max.transcript);
}

fn fail(e: &Error) -> u8 {

    eprintln!("microraku: {e}");
    2
}

/// Starts the installed program without following its output.
fn start_detached<T: HostTransport>(
    board: &mut Board<T>,
    _interrupt: &AtomicBool,
) -> Result<(), Error> {
    use port_common::proto::cmd;
    // `RUN_INSTALLED` returns as soon as the job started.
    let r = board.link().request(cmd::RUN_INSTALLED, &[])?;
    if r.status != port_common::proto::status::OK {
        return Err(Error::Board(
            String::from_utf8_lossy(&r.payload).into_owned(),
        ));
    }
    Ok(())
}

/// Exit status of a REPL ended with Ctrl-C at the prompt (128 + SIGINT).
pub const EXIT_SIGINT: u8 = 130;

/// What [`read_line`] got.
enum Read {
    Line(String),
    Eof,
    /// Ctrl-C (the SIGINT flag was set).
    Interrupted,
}

/// Reads one line, returning early when `interrupted` is set: a SIGINT
/// interrupts the blocking terminal read (`sigint`: `siginterrupt`), and
/// unlike `BufRead::read_line` (which retries on `EINTR`) this then
/// checks the flag.
fn read_line(input: &mut dyn BufRead, interrupted: &AtomicBool) -> Read {
    let mut line = Vec::new();
    loop {
        if interrupted.swap(false, Ordering::SeqCst) {
            return Read::Interrupted;
        }
        let avail = match input.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Read::Eof,
        };
        if avail.is_empty() {
            return if line.is_empty() {
                Read::Eof
            } else {
                Read::Line(String::from_utf8_lossy(&line).into_owned())
            };
        }
        match avail.iter().position(|&b| b == b'\n') {
            Some(i) => {
                line.extend_from_slice(&avail[..=i]);
                input.consume(i + 1);
                return Read::Line(String::from_utf8_lossy(&line).into_owned());
            }
            None => {
                let n = avail.len();
                line.extend_from_slice(avail);
                input.consume(n);
            }
        }
    }
}

/// The tethered REPL: the same UX as the host REPL (multi-line input,
/// persistent lexicals, errors do not end the session, a line's value is
/// shown when it printed nothing), with each line compiled here and run on
/// the board. Ctrl-C stops a running line; at the prompt it ends the REPL
/// with [`EXIT_SIGINT`] (the caller then says `BYE`, so the board's plain
/// console is back at once). Returns the exit status (`exit` in a line
/// ends the REPL with its status).
pub fn repl<T: HostTransport>(
    board: &mut Board<T>,
    front: &mut FrontEnd,
    input: &mut dyn BufRead,
    out: &mut dyn Output,
    interactive: bool,
) -> Result<u8, Error> {
    repl_with(board, front, input, out, interactive, false)
}

/// Standard output that remembers whether its last byte ended a line
/// (`--repl-echo`: prompts and error reports start on a fresh line).
struct LineTracker<'o> {
    inner: &'o mut dyn Output,
    at_line_start: bool,
}

impl LineTracker<'_> {
    fn end_line(&mut self) {
        if !self.at_line_start {
            self.inner.stdout(b"\n");
            self.at_line_start = true;
        }
    }
}

impl Output for LineTracker<'_> {
    fn stdout(&mut self, bytes: &[u8]) {
        if let Some(&b) = bytes.last() {
            self.at_line_start = b == b'\n';
        }
        self.inner.stdout(bytes);
    }
    fn stderr(&mut self, bytes: &[u8]) {
        self.inner.stderr(bytes);
    }
}

/// [`repl`] with `--repl-echo` (`echo`): prompts are printed even when
/// standard input is not a terminal, piped input is echoed after them, and
/// prompts and compile errors start on a fresh line, as `microraku
/// --repl-echo` prints a session.
pub fn repl_with<T: HostTransport>(
    board: &mut Board<T>,
    front: &mut FrontEnd,
    input: &mut dyn BufRead,
    out: &mut dyn Output,
    interactive: bool,
    echo: bool,
) -> Result<u8, Error> {
    let mut tracker = LineTracker {
        inner: out,
        at_line_start: true,
    };
    let out = &mut tracker;
    let prompts = interactive || echo;
    let echo = echo && !interactive;
    front.set_board(board.hello());
    board.repl_reset()?;
    front.repl_reset();
    if interactive {
        println!(
            "Welcome to microraku on {} (compiled here, run on the board). Ctrl-D to exit, Ctrl-C stops a running line.",
            board.hello().board
        );
    }
    // For the whole session: Ctrl-C must not kill the tool at the prompt
    // (the board would stay in framed mode until its silence timeout).
    let _g = sigint::Guard::install();
    let mut buf = String::new();
    loop {
        let prompt = if buf.is_empty() { "> " } else { "* " };
        if prompts && !echo {
            if !interactive {
                out.end_line();
            }
            print!("{prompt}");
            let _ = std::io::stdout().flush();
        }
        let line = match read_line(input, sigint::flag()) {
            Read::Line(l) => l,
            Read::Eof => break,
            Read::Interrupted => {
                if interactive {
                    println!();
                }
                return Ok(EXIT_SIGINT);
            }
        };
        let line = line.trim_end_matches(['\n', '\r']);
        if echo {
            out.end_line();
            out.stdout(format!("{prompt}{line}\n").as_bytes());
        }
        if prompts {
            out.at_line_start = true;
        }
        if !buf.is_empty() {
            buf.push('\n');
        }
        buf.push_str(line);
        let mut step = front.repl_feed(&buf);
        print_compile_time(front, out);
        if let ReplStep::Modules(name, img) = step {
            // The modules the line loaded run first; the line compiles
            // after them, or is dropped when one of their mainlines died.
            sigint::take();
            let r = board.exec_repl(&img, &name, out, sigint::flag());
            sigint::take();
            step = match r {
                Ok(end) if end.outcome == outcome::OK => front.repl_modules_ran(&img, true),
                Ok(end) if end.outcome == outcome::EXIT => return Ok(end.exit),
                Ok(_) => front.repl_modules_ran(&img, false),
                Err(Error::Board(m)) => {
                    out.stderr(format!("microraku: {m}\n").as_bytes());
                    front.repl_modules_ran(&img, false)
                }
                Err(e) => return Err(e),
            };
            print_compile_time(front, out);
            buf.clear();
        }
        match step {
            ReplStep::Modules(..) => unreachable!("handled above"),
            ReplStep::Incomplete => continue,
            ReplStep::Empty => buf.clear(),
            ReplStep::Error(m) => {
                buf.clear();
                if echo {
                    out.end_line();
                }
                out.stderr(m.as_bytes());
                out.stderr(b"\n");
            }
            ReplStep::Image(name, img) => {
                buf.clear();
                sigint::take();
                let r = board.exec_repl(&img, &name, out, sigint::flag());
                // A Ctrl-C that stopped the line is used up.
                sigint::take();
                match r {
                    Ok(end) => {
                        front.repl_loaded(&img);
                        if end.outcome == outcome::EXIT {
                            return Ok(end.exit);
                        }
                    }
                    Err(Error::Board(m)) => {
                        out.stderr(format!("microraku: {m}\n").as_bytes());
                    }
                    Err(e) => return Err(e),
                }
            }
        }
    }
    if interactive {
        println!();
    } else if echo {
        out.end_line();
    }
    Ok(0)
}

