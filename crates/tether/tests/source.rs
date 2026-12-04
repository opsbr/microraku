//! Programs compiled on the board from source (ADR 0017 D1: the runtime's
//! `run_source` and `install_source`, what the browser playground's editor
//! calls), on a simulated board: the same output, exit status and errors
//! as the host's compile run with `EXEC`, installs that survive power cuts,
//! and the limits.

use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use board_runtime::sim::{self, HostEnd, SimBoard, SimTransport};
use board_runtime::Config;
use port_common::flash::SimFlash;
use port_common::proto::outcome;
use tether::client::Captured;
use tether::link::LinkConfig;
use tether::{Board, FrontEnd, HostTransport};

struct Loop(HostEnd);

impl HostTransport for Loop {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
        Ok(self.0.read_timeout(buf, timeout))
    }
    fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        self.0.write(buf);
        Ok(())
    }
    fn describe(&self) -> String {
        String::from("loopback")
    }
}

fn link() -> LinkConfig {
    LinkConfig {
        timeout: Duration::from_secs(3),
        retries: 10,
    }
}

fn spawn(flash: SimFlash, config: Config) -> (SimBoard, HostEnd) {
    let (b, h) = sim::loopback();
    (SimBoard::spawn(flash, SimTransport::Loop(b), config), h)
}

/// Reads plain text from the board until it contains `needle`.
fn read_until(h: &HostEnd, needle: &str, within: Duration) -> String {
    let end = Instant::now() + within;
    let mut text = Vec::new();
    while Instant::now() < end {
        let mut buf = [0u8; 4096];
        let n = h.read_timeout(&mut buf, Duration::from_millis(20));
        text.extend_from_slice(&buf[..n]);
        if String::from_utf8_lossy(&text).contains(needle) {
            break;
        }
    }
    String::from_utf8_lossy(&text).into_owned()
}

/// A booted board at its first prompt, with nothing left to read.
fn booted(flash: SimFlash, config: Config) -> (SimBoard, HostEnd) {
    let (board, h) = spawn(flash, config);
    let banner = read_until(&h, "> ", Duration::from_secs(10));
    assert!(banner.ends_with("> "), "{banner:?}");
    (board, h)
}

/// Waits for the program the board runs to end; returns (exit, outcome)
/// and the plain text it printed up to the next prompt.
fn finish(board: &SimBoard, h: &HostEnd, within: Duration) -> ((u8, u8), String) {
    let end = Instant::now() + within;
    let mut text = Vec::new();
    let mut buf = [0u8; 4096];
    let got = loop {
        let n = h.read_timeout(&mut buf, Duration::from_millis(1));
        text.extend_from_slice(&buf[..n]);
        if let Some(o) = board.with_runtime(|rt| rt.take_outcome()) {
            break o;
        }
        assert!(Instant::now() < end, "the program did not end: {:?}", String::from_utf8_lossy(&text));
    };
    // The prompt follows the end of the job.
    while !text.ends_with(b"> ") && Instant::now() < end {
        let n = h.read_timeout(&mut buf, Duration::from_millis(20));
        text.extend_from_slice(&buf[..n]);
    }
    (got, String::from_utf8_lossy(&text).into_owned())
}

/// Is `got` (lines) the lines of `out` and `err` interleaved, each in
/// order? The plain console merges the two streams.
fn interleaves(got: &str, out: &str, err: &str) -> bool {
    let g: Vec<&str> = got.split_inclusive('\n').collect();
    let o: Vec<&str> = out.split_inclusive('\n').collect();
    let e: Vec<&str> = err.split_inclusive('\n').collect();
    if g.len() != o.len() + e.len() {
        return false;
    }
    // ok[i][j]: the first i lines of `out` and j of `err` make the first
    // i + j lines of `got`.
    let mut ok = vec![vec![false; e.len() + 1]; o.len() + 1];
    ok[0][0] = true;
    for i in 0..=o.len() {
        for j in 0..=e.len() {
            if (i, j) == (0, 0) {
                continue;
            }
            let k = i + j - 1;
            ok[i][j] = (i > 0 && ok[i - 1][j] && g[k] == o[i - 1])
                || (j > 0 && ok[i][j - 1] && g[k] == e[j - 1]);
        }
    }
    ok[o.len()][e.len()]
}

/// The program's output in what the console printed: line ends as the
/// program wrote them, without the line the prompt's end left, the
/// `[program ended ...]` notice and the prompt.
fn program_text(console: &str) -> String {
    let mut t = console.replace("\r\n", "\n");
    if let Some(rest) = t.strip_prefix('\n') {
        t = rest.to_string();
    }
    let mut t = t.strip_suffix("> ").expect("ends at a prompt").to_string();
    if let Some(i) = t.rfind("[program ended: exit status ") {
        if t[i..].ends_with("]\n") && (i == 0 || t[..i].ends_with('\n')) {
            t.truncate(i);
        }
    }
    t
}

#[test]
fn run_source_equals_exec_of_the_host_compiled_image() {
    let front = FrontEnd::new().expect("front end");
    let blob = front.prelude_blob();
    let mut files: Vec<_> = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../t/qemu"))
        .expect("t/qemu")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|x| x == "raku"))
        .collect();
    files.sort();
    // `modules.raku` needs `use lib` and t/qemu/lib: a board has no module
    // files (its compile finds the prelude's modules only).
    files.retain(|p| !p.ends_with("modules.raku"));
    assert!(files.len() >= 20, "{files:?}");
    let failures: Vec<String> = std::thread::scope(|scope| {
        let handles: Vec<_> = files
            .iter()
            .map(|path| {
                let blob = &blob;
                scope.spawn(move || {
                    // A front end per thread (it holds a VM: not `Sync`).
                    let front = &FrontEnd::new().expect("front end");
                    let name = path.file_name().unwrap().to_string_lossy().into_owned();
                    let src = std::fs::read_to_string(path).expect("source");
                    // The host's compile, run with EXEC.
                    let (board, h) = spawn(sim::flash_with_prelude(Some(blob)), Config::default());
                    let mut b = Board::connect(Loop(h.clone()), front, link())
                        .unwrap_or_else(|e| panic!("connect: {e}"));
                    let img = front.compile_program(&name, &src).expect("host compile");
                    let mut out = Captured::default();
                    let end = b
                        .exec(&img, &name, &mut out, &AtomicBool::new(false))
                        .unwrap_or_else(|e| panic!("exec {name}: {e}"));
                    drop(b);
                    board.power_off();
                    // The board's compile.
                    let (board, h) = booted(sim::flash_with_prelude(Some(blob)), Config::default());
                    let (n, s) = (name.clone(), src.clone());
                    let r = board.with_runtime(move |rt| rt.run_source(&n, &s));
                    if let Err(m) = r {
                        return Some(format!("{name}: run_source: {m}"));
                    }
                    let (got, console) = finish(&board, &h, Duration::from_secs(60));
                    board.power_off();
                    let text = program_text(&console);
                    let (o, e) = (out.out_text(), out.err_text());
                    // A last line without its newline gets one from the console.
                    let same = interleaves(&text, &o, &e)
                        || text
                            .strip_suffix('\n')
                            .is_some_and(|t| interleaves(t, &o, &e));
                    if got != (end.exit, end.outcome) || !same {
                        return Some(format!(
                            "{name}: exit/outcome {got:?} vs {:?}\n--- console\n{text}\n--- exec stdout\n{o}\n--- exec stderr\n{e}",
                            (end.exit, end.outcome)
                        ));
                    }
                    None
                })
            })
            .collect();
        handles.into_iter().filter_map(|t| t.join().expect("thread")).collect()
    });
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn compile_errors_are_the_hosts_with_status_1() {
    let front = FrontEnd::new().expect("front end");
    let (board, h) = booted(sim::flash_with_prelude(Some(&front.prelude_blob())), Config::default());
    for (name, src) in [
        ("syntax.raku", "say 1;\nsay (;\n"),
        ("undeclared.raku", "say 1;\n\nnosuch(2);\n"),
        ("nomodule.raku", "use Nope::Such;\n"),
    ] {
        let (n, s) = (name.to_string(), src.to_string());
        let m = board
            .with_runtime(move |rt| rt.run_source(&n, &s))
            .expect_err("does not compile");
        assert!(m.starts_with(&format!("===SORRY!=== Error while compiling {name}\n")), "{m}");
        if name != "nomodule.raku" {
            // Word for word what `microraku --board` says (the host's
            // module search differs: it looks in files).
            assert_eq!(Err(m.clone()), front.compile_program(name, src), "{name}");
        }
        let text = read_until(&h, "> ", Duration::from_secs(10));
        assert!(text.replace("\r\n", "\n").contains(&format!("{m}\n")), "{text:?}");
        assert_eq!(board.with_runtime(|rt| rt.take_outcome()), Some((1, outcome::DIED)));
    }
    // BEGIN and constants run in the program's VM while it compiles.
    let src = "BEGIN { say 'compiling' }\nconstant T = (1..4).map(* * 2).List;\nsay T;\n";
    let r = board.with_runtime(move |rt| rt.run_source("begin.raku", src));
    assert_eq!(r, Ok(()));
    let (got, text) = finish(&board, &h, Duration::from_secs(10));
    assert_eq!((got, program_text(&text).as_str()), ((0, outcome::OK), "compiling\n(2 4 6 8)\n"));
    // A program starts in a fresh VM, as EXEC of a program: the REPL's
    // definitions are gone.
    h.write(b"sub helper { 42 }\r");
    read_until(&h, "> ", Duration::from_secs(10));
    let m = board
        .with_runtime(|rt| rt.run_source("helper.raku", "say helper()"))
        .expect_err("helper is the REPL's");
    assert!(m.contains("helper"), "{m}");
    board.power_off();
}

#[test]
fn a_running_program_refuses_another_until_stopped() {
    let front = FrontEnd::new().expect("front end");
    let (board, h) = booted(sim::flash_with_prelude(Some(&front.prelude_blob())), Config::default());
    assert!(!board.with_runtime(|rt| rt.busy()));
    let r = board.with_runtime(|rt| rt.run_source("loop.raku", "say 'looping'; loop { }"));
    assert_eq!(r, Ok(()));
    read_until(&h, "looping", Duration::from_secs(10));
    assert!(board.with_runtime(|rt| rt.busy()));
    let r = board.with_runtime(|rt| rt.run_source("again.raku", "say 1"));
    assert!(r.is_err_and(|m| m.contains("busy")));
    // Ctrl-C on the console stops it, as on a board.
    h.write(&[0x03]);
    let ((exit, out), text) = finish(&board, &h, Duration::from_secs(10));
    assert_eq!((exit, out), (130, outcome::INTERRUPTED));
    assert!(text.contains("Interrupted"), "{text:?}");
    assert!(!board.with_runtime(|rt| rt.busy()));
    let r = board.with_runtime(|rt| rt.run_source("again.raku", "say 'again'"));
    assert_eq!(r, Ok(()));
    let (got, text) = finish(&board, &h, Duration::from_secs(10));
    assert_eq!(got, (0, outcome::OK));
    assert_eq!(program_text(&text), "again\n");
    board.power_off();
}

#[test]
fn oversized_programs_are_refused_for_ram_but_install() {
    let front = FrontEnd::new().expect("front end");
    let small = Config {
        max_ram_image: 512,
        ..Config::default()
    };
    let (board, h) = booted(sim::flash_with_prelude(Some(&front.prelude_blob())), small);
    let mut src = String::new();
    for i in 0..150 {
        src.push_str(&format!("say 'line {i}';\n"));
    }
    let s = src.clone();
    let m = board
        .with_runtime(move |rt| rt.run_source("big.raku", &s))
        .expect_err("too large for RAM");
    assert!(m.starts_with("the image is ") && m.ends_with(" bytes; the board accepts at most 512"), "{m}");
    let text = read_until(&h, "> ", Duration::from_secs(10));
    assert!(text.contains("the board accepts at most 512"), "{text:?}");
    assert_eq!(board.with_runtime(|rt| rt.take_outcome()), Some((1, outcome::DIED)));
    // Installed programs run from flash: no RAM image limit.
    let s = src.clone();
    let r = board.with_runtime(move |rt| rt.install_source("big.raku", &s));
    assert_eq!(r, Ok(()));
    let text = read_until(&h, "> ", Duration::from_secs(10));
    assert!(text.contains("installed big.raku ("), "{text:?}");
    assert_eq!(board.with_runtime(|rt| rt.installed_name().map(String::from)), Some("big.raku".into()));
    let (flash, _) = board.power_off();
    // The next boot runs it.
    let (board, h) = spawn(flash, small);
    let text = read_until(&h, "line 149\r\n", Duration::from_secs(10));
    assert!(text.contains("line 149\r\n"), "{text:?}");
    // Its last line comes before its end: under load the board can still
    // be busy here ("stop the running program first", 2026-12-04).
    let end = Instant::now() + Duration::from_secs(10);
    while board.with_runtime(|rt| rt.busy()) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    // A compile error installs nothing.
    let r = board.with_runtime(|rt| rt.install_source("bad.raku", "say ("));
    assert!(r.as_ref().is_err_and(|m| m.starts_with("===SORRY!===")), "{r:?}");
    assert_eq!(board.with_runtime(|rt| rt.installed_name().map(String::from)), Some("big.raku".into()));
    board.power_off();
}

#[test]
fn power_cut_during_install_source_keeps_the_old_program() {
    let front = FrontEnd::new().expect("front end");
    let (board, _h) = booted(sim::flash_with_prelude(Some(&front.prelude_blob())), Config::default());
    let r = board.with_runtime(|rt| rt.install_source("old.raku", "say 'old';"));
    assert_eq!(r, Ok(()));
    let (flash, _) = board.power_off();
    let snapshot = flash.snapshot();
    let mut new_src = String::new();
    for i in 0..150 {
        new_src.push_str(&format!("say 'new {i}';\n"));
    }
    let mut flash = flash;
    let mut seen_new = false;
    for k in [0u32, 1, 2, 5, 9, 14, 20, 30, 40, 1000] {
        flash.restore(&snapshot);
        flash.set_power_cut(Some(port_common::flash::PowerCut { at_op: k, keep: 7 }));
        let (board, _h) = booted(
            flash,
            Config {
                autorun: false,
                ..Config::default()
            },
        );
        let s = new_src.clone();
        let _ = board.with_runtime(move |rt| rt.install_source("new.raku", &s));
        let (mut fl, _) = board.power_off();
        fl.reboot();
        let (board, h) = spawn(fl, Config::default());
        let text = read_until(&h, "> ", Duration::from_secs(10));
        let old_ran = text.contains("old\r\n");
        let new_ran = text.contains("new 149\r\n");
        assert!(old_ran ^ new_ran, "k={k}: exactly one of old/new runs:\n{text}");
        seen_new |= new_ran;
        flash = board.power_off().0;
    }
    assert!(seen_new, "the uninterrupted install (k=1000) boots the new program");
}
