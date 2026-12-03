//! The tethered REPL and the `microraku --board` actions.

use std::io::{BufRead, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use port_common::proto::outcome;

use crate::client::{format_info, Board, Error, Output, StdOutput};
use crate::front::{FrontEnd, ReplStep};
use crate::link::LinkConfig;
use crate::sigint;
use crate::transport::{self, HostTransport};

/// What `microraku --board PORT ...` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// The tethered REPL.
    Repl,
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
    /// Reboot the board.
    Reset,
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
    let mut front = match FrontEnd::new() {
        Ok(f) => f,
        Err(m) => {
            eprintln!("{m}");
            return 1;
        }
    };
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
        (Action::Repl, _) => {
            let stdin = std::io::stdin();
            let interactive = stdin.is_terminal();
            let mut input = stdin.lock();
            match repl(
                &mut board,
                &mut front,
                &mut input,
                &mut StdOutput,
                interactive,
            ) {
                Ok(code) => code,
                Err(e) => fail(&e),
            }
        }
        _ => 2,
    };
    if action != Action::Reset {
        let _ = board.bye();
    }
    code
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
        if interactive {
            print!("{}", if buf.is_empty() { "> " } else { "* " });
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
        if !buf.is_empty() {
            buf.push('\n');
        }
        buf.push_str(line);
        match front.repl_feed(&buf) {
            ReplStep::Incomplete => continue,
            ReplStep::Empty => buf.clear(),
            ReplStep::Error(m) => {
                buf.clear();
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
    }
    Ok(0)
}
