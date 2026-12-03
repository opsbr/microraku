//! Modules on a (simulated) board (ADR 0013): a program and its modules
//! compile into one image that runs and installs like any program; the
//! tethered REPL runs a line's new modules before the line; the
//! standalone REPL that continues after the installed program finds the
//! modules linked into it, and refuses what it cannot do (`use lib`,
//! modules that are not linked, exported operators).

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use board_runtime::sim::{self, HostEnd, SimBoard, SimTransport};
use board_runtime::Config;
use tether::client::Captured;
use tether::link::LinkConfig;
use tether::{session, Board, FrontEnd, HostTransport};

#[derive(Clone)]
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

/// A module directory for the tests.
fn lib_dir() -> PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("mr-tether-modules-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("Blink")).unwrap();
    std::fs::write(
        d.join("Blink/Pattern.rakumod"),
        "unit module Blink::Pattern;\nuse Board;\nsay 'pattern loaded';\nconstant STEPS is export = 3;\nour $count = 0;\nsub blink-on(Pin $p) is export { for ^STEPS { $p.toggle; $count++ }; $count }\nsub pattern-name() is export { 'triple' }\nsub infix:<~~~>($a, $b) is export { \"$a~$b\" }\nsub infix:<+++>($a, $b) is export is tighter(&infix:<*>) { \"($a+$b)\" }\nsub infix:<***>($a, $b) is export is tighter(&infix:<+++>) { \"[$a*$b]\" }\n",
    )
    .unwrap();
    d
}

fn front(include: &[PathBuf]) -> FrontEnd {
    let mut f = FrontEnd::new().expect("front end");
    f.set_include(include.to_vec());
    f
}

fn fast() -> LinkConfig {
    LinkConfig {
        timeout: Duration::from_secs(3),
        retries: 10,
    }
}

fn spawn(f: &FrontEnd, flash: Option<port_common::flash::SimFlash>) -> (SimBoard, HostEnd) {
    let flash = flash.unwrap_or_else(|| sim::flash_with_prelude(Some(&f.prelude_blob())));
    let (b, h) = sim::loopback();
    (SimBoard::spawn(flash, SimTransport::Loop(b), Config::default()), h)
}

fn read_until(h: &HostEnd, needle: &str, within: Duration) -> String {
    let end = Instant::now() + within;
    let mut text = Vec::new();
    while Instant::now() < end {
        let mut buf = [0u8; 512];
        let n = h.read_timeout(&mut buf, Duration::from_millis(20));
        text.extend_from_slice(&buf[..n]);
        if String::from_utf8_lossy(&text).contains(needle) {
            break;
        }
    }
    String::from_utf8_lossy(&text).into_owned()
}

const PROGRAM: &str = "use Board;\nuse Blink::Pattern;\nmy $led = Pin.new(25, :out);\nsay blink-on($led);\nsay $Blink::Pattern::count;\nsay 'done ', pattern-name();\n";

#[test]
fn a_program_with_modules_runs_installs_and_continues_in_the_repl() {
    let lib = lib_dir();
    let f = front(std::slice::from_ref(&lib));
    let img = f.compile_program("main.raku", PROGRAM).expect("compiles");
    let (sim_board, h) = spawn(&f, None);
    let mut b = Board::connect(Loop(h.clone()), &f, fast()).expect("connect");
    let mut out = Captured::default();
    let end = b
        .exec(&img, "main.raku", &mut out, &AtomicBool::new(false))
        .expect("exec");
    assert_eq!(end.exit, 0, "{}", out.err_text());
    assert_eq!(out.out_text(), "pattern loaded\n3\n3\ndone triple\n");
    // Installed: one image, the same install path as any program.
    b.install(&img, "main.raku").expect("install");
    drop(b);
    let (flash, hal) = sim_board.power_off();
    let _ = hal;
    // Power up: the program runs, then the standalone REPL continues in
    // its VM with its imports (`?use`), so the linked module is there.
    let (sim_board, h) = spawn(&f, Some(flash));
    let text = read_until(&h, "done triple\r\n", Duration::from_secs(10));
    assert!(text.contains("pattern loaded\r\n3\r\n3\r\ndone triple\r\n"), "{text}");
    let _ = read_until(&h, "> ", Duration::from_secs(5));
    h.write(b"say pattern-name(), ' ', STEPS + 1\r");
    let t = read_until(&h, "triple 4\r\n> ", Duration::from_secs(5));
    assert!(t.contains("triple 4\r\n"), "imports continue: {t}");
    h.write(b"use Blink::Pattern; say $Blink::Pattern::count\r");
    let t = read_until(&h, "\r\n> ", Duration::from_secs(5));
    assert!(t.contains("3\r\n"), "{t}");
    h.write(b"use Nope::Mod;\r");
    let t = read_until(&h, "\r\n> ", Duration::from_secs(5));
    assert!(
        t.contains("Nope::Mod is not linked into this session: on the board, use finds the prelude's modules and those of the installed program (after it ran)"),
        "{t}"
    );
    h.write(b"use lib 'x';\r");
    let t = read_until(&h, "\r\n> ", Duration::from_secs(5));
    assert!(t.contains("use lib is a host directive"), "{t}");
    h.write(b"use Blink::Pattern:ver<1.0>;\r");
    let t = read_until(&h, "\r\n> ", Duration::from_secs(5));
    assert!(t.contains("no :ver, :auth or :api adverbs"), "{t}");
    // Exported operators parse with their precedence (the image records it
    // in `?op` globals): from the program's imports, and from a `use`.
    h.write(b"say 1 ~~~ 2 ~ '!'\r");
    let t = read_until(&h, "\r\n> ", Duration::from_secs(5));
    assert!(t.contains("1~2!\r\n"), "{t}");
    // An operator relative to another of the same module comes after it
    // (the sorted global names put `***` before `+++`).
    h.write(b"say 1 +++ 2 *** 3\r");
    let t = read_until(&h, "\r\n> ", Duration::from_secs(5));
    assert!(t.contains("(1+[2*3])\r\n"), "{t}");
    h.write(b"use Blink::Pattern :ALL; say 3 ~~~ 4\r");
    let t = read_until(&h, "\r\n> ", Duration::from_secs(5));
    assert!(t.contains("3~4\r\n"), "{t}");
    h.write(b"say 1 +++ 2 *** 3\r");
    let t = read_until(&h, "\r\n> ", Duration::from_secs(5));
    assert!(t.contains("(1+[2*3])\r\n"), "after a use: {t}");
    // Qualified names of a module the session did not load are not
    // checked on the board (it knows names only): documented.
    sim_board.power_off();
    let _ = std::fs::remove_dir_all(&lib);
}

#[test]
fn the_tethered_repl_links_a_module_into_the_line_that_uses_it() {
    let lib = lib_dir();
    let mut f = front(std::slice::from_ref(&lib));
    let (sim_board, h) = spawn(&f, None);
    let mut b = Board::connect(Loop(h.clone()), &f, fast()).expect("connect");
    let input = "use Blink::Pattern;\nsay pattern-name();\nsay STEPS * 2;\nsay 1 ~~~ 2;\nuse Blink::Pattern;\nsay $Blink::Pattern::count;\nuse Missing;\nsay 'still here';\n";
    let mut out = Captured::default();
    let code = session::repl(&mut b, &mut f, &mut Cursor::new(input), &mut out, false).unwrap();
    assert_eq!(code, 0);
    // The module's mainline ran once, with the first line that used it.
    assert_eq!(out.out_text(), "pattern loaded\ntriple\n6\n1~2\n0\nstill here\n");
    assert!(out.err_text().contains("Could not find Missing in:"), "{}", out.err_text());
    drop(b);
    sim_board.power_off();
    let _ = std::fs::remove_dir_all(&lib);
}
