//! End to end: the real host client (this crate) drives the real board
//! runtime (`ports/common/runtime`) with the real VM, on a simulated board
//! (hal-fake HAL, simulated NOR flash, in-process loopback link).

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use board_runtime::sim::{self, HostEnd, SimBoard, SimTransport};
use board_runtime::Config;
use port_common::flash::SimFlash;
use port_common::layout::SIM;
use port_common::proto::{self, outcome};
use tether::client::Captured;
use tether::link::LinkConfig;
use tether::{session, Board, Error, FrontEnd, HostTransport, JobEnd};

/// The host end of the loopback as a tether transport.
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

/// The loopback, keeping a copy of every byte the client reads. The link
/// reads in chunks, so plain text that arrives right behind a reply (a
/// rebooted board's banner and autorun output, behind RESET's reply) ends
/// up in the client, not in a later `read_until`.
struct Tee(HostEnd, Arc<std::sync::Mutex<Vec<u8>>>);

impl HostTransport for Tee {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
        let n = self.0.read_timeout(buf, timeout);
        self.1.lock().unwrap().extend_from_slice(&buf[..n]);
        Ok(n)
    }
    fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        self.0.write(buf);
        Ok(())
    }
    fn describe(&self) -> String {
        String::from("loopback (tee)")
    }
}

/// A transport that damages traffic in both directions: bit flips,
/// dropped bytes, duplicated chunks (whole frames), inserted garbage.
struct Faulty<T: HostTransport> {
    inner: T,
    rng: u64,
    /// Out of 1000, per write or read chunk.
    rate: u64,
    damaged: u64,
}

impl<T: HostTransport> Faulty<T> {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn mangle(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        let mut v = data.to_vec();
        let roll = self.next() % 1000;
        if roll >= self.rate * 4 || v.is_empty() {
            return vec![v];
        }
        self.damaged += 1;
        let at = (self.next() as usize) % v.len();
        match roll % 4 {
            0 => {
                v[at] ^= 1 << (self.next() % 8);
                vec![v]
            }
            1 => {
                v.remove(at);
                vec![v]
            }
            2 => vec![v.clone(), v],
            _ => {
                let junk: Vec<u8> = (0..1 + self.next() % 12)
                    .map(|_| self.next() as u8)
                    .collect();
                v.splice(at..at, junk);
                vec![v]
            }
        }
    }
}

impl<T: HostTransport> HostTransport for Faulty<T> {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
        let mut tmp = vec![0u8; buf.len() / 2];
        let n = self.inner.read(&mut tmp, timeout)?;
        let mut out = Vec::new();
        for piece in self.mangle(&tmp[..n]) {
            out.extend_from_slice(&piece);
        }
        let n = out.len().min(buf.len());
        buf[..n].copy_from_slice(&out[..n]);
        Ok(n)
    }
    fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        for piece in self.mangle(buf) {
            self.inner.write_all(&piece)?;
        }
        Ok(())
    }
    fn describe(&self) -> String {
        String::from("faulty")
    }
}

fn front() -> FrontEnd {
    FrontEnd::new().expect("front end")
}

/// The link for tests with a working board. A timeout only fires when a
/// reply is lost (never, on a healthy loopback), so it is generous: under
/// nextest every test runs at once and a reply can be late.
fn fast() -> LinkConfig {
    LinkConfig {
        timeout: Duration::from_secs(3),
        retries: 10,
    }
}

fn fresh_flash(front: &FrontEnd) -> SimFlash {
    sim::flash_with_prelude(Some(&front.prelude_blob()))
}

fn spawn(flash: SimFlash, config: Config) -> (SimBoard, HostEnd) {
    let (b, h) = sim::loopback();
    (SimBoard::spawn(flash, SimTransport::Loop(b), config), h)
}

fn connect(front: &FrontEnd, h: &HostEnd) -> Board<Loop> {
    Board::connect(Loop(h.clone()), front, fast()).unwrap_or_else(|e| panic!("connect: {e}"))
}

fn exec(board: &mut Board<impl HostTransport>, front: &FrontEnd, src: &str) -> (JobEnd, Captured) {
    let img = front.compile_program("prog.raku", src).unwrap();
    let mut out = Captured::default();
    let end = board
        .exec(&img, "prog.raku", &mut out, &AtomicBool::new(false))
        .unwrap_or_else(|e| panic!("exec: {e}"));
    (end, out)
}

/// Reads plain text from the board until `needle` shows up.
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

#[test]
fn plain_console_then_framed() {
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    let banner = read_until(&h, "> ", Duration::from_secs(10));
    assert!(
        banner.contains("microraku") && banner.contains("on sim"),
        "{banner}"
    );
    assert!(banner.contains("no program installed"), "{banner}");
    assert!(banner.contains(":help for commands"), "{banner}");
    h.write(b"help\r");
    let help = read_until(&h, "docs/board.md", Duration::from_secs(5));
    assert!(help.contains("help\r\n"), "echo: {help}");
    assert!(help.contains("--install"), "{help}");
    // The standalone REPL: the board compiles.
    h.write(b"say 42\r");
    let msg = read_until(&h, "42\r\n> ", Duration::from_secs(5));
    assert!(msg.contains("say 42\r\n42\r\n> "), "{msg}");
    h.write(b"info\r");
    let info = read_until(&h, "uptime-ms", Duration::from_secs(5));
    assert!(info.contains("prelude: ok"), "{info}");
    // The host tool takes over, then gives the console back.
    let mut board = connect(&f, &h);
    let (end, out) = exec(&mut board, &f, "say 'framed';");
    assert_eq!((end.exit, out.out_text().as_str()), (0, "framed\n"));
    board.bye().unwrap();
    h.write(b"\r");
    let p = read_until(&h, "> ", Duration::from_secs(5));
    assert!(p.contains("> "), "{p:?}");
    sim.power_off();
}

/// The banner waits `BANNER_DELAY_US` after a host opens the port: until
/// the host's tty is in raw mode it echoes what it receives, and on a real
/// Pico 2 an immediate banner came back as a line of input (an error
/// message on every connect).
#[test]
fn the_banner_waits_for_the_host_to_set_up_its_tty() {
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    // A link that is up at boot (a UART) gets the boot banner at once.
    let banner = read_until(&h, "> ", Duration::from_secs(10));
    assert!(banner.contains("no program installed"), "{banner}");
    // A host that opens the port (USB DTR) is greeted after the delay.
    h.set_connected(false);
    std::thread::sleep(Duration::from_millis(50));
    h.set_connected(true);
    let early = read_until(&h, "microraku", Duration::from_millis(60));
    assert_eq!(
        early, "",
        "the banner came before the host could set raw mode"
    );
    let again = read_until(&h, "> ", Duration::from_secs(10));
    assert!(again.contains("no program installed"), "{again}");
    // A host tool that starts its first frame within the delay gets none.
    h.set_connected(false);
    std::thread::sleep(Duration::from_millis(50));
    h.set_connected(true);
    let mut board = connect(&f, &h);
    board.bye().unwrap();
    let after = read_until(&h, "microraku", Duration::from_millis(400));
    assert!(
        !after.contains("microraku"),
        "banner after a host tool: {after:?}"
    );
    // Nor does a terminal that types within the delay (a script driving
    // the console: the banner came in the middle of its session on a
    // Pico 2, after its first prompts).
    h.set_connected(false);
    std::thread::sleep(Duration::from_millis(50));
    h.set_connected(true);
    h.write(b"\x03say 6 * 7\r");
    let typed = read_until(&h, "42\r\n> ", Duration::from_secs(5));
    assert!(typed.ends_with("say 6 * 7\r\n42\r\n> "), "{typed:?}");
    let after = read_until(&h, "microraku", Duration::from_millis(400));
    assert!(
        !after.contains("microraku"),
        "banner in a typed session: {after:?}"
    );
    sim.power_off();
}

#[test]
fn programs_run_with_output_exit_status_and_errors() {
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    let mut b = connect(&f, &h);
    let (end, out) = exec(&mut b, &f, "say 'hello'; say 1 + 2; note 'to stderr';");
    assert_eq!(
        end,
        JobEnd {
            outcome: outcome::OK,
            exit: 0
        }
    );
    assert_eq!(out.out_text(), "hello\n3\n");
    assert_eq!(out.err_text(), "to stderr\n");

    let (end, out) = exec(&mut b, &f, "say 'about to die';\nsub deep($n) { $n ?? deep($n - 1) !! die 'gave up' }\ndeep(3);\nsay 'unreachable';");
    assert_eq!(
        end,
        JobEnd {
            outcome: outcome::DIED,
            exit: 1
        }
    );
    assert_eq!(out.out_text(), "about to die\n");
    let err = out.err_text();
    assert!(err.starts_with("gave up\n"), "{err}");
    assert!(err.contains("in sub deep at prog.raku line 2"), "{err}");
    assert!(err.contains("repeated"), "{err}");

    let (end, out) = exec(
        &mut b,
        &f,
        "say 'before exit';\nEND { say 'END block' }\nexit 3;\nsay 'never';",
    );
    assert_eq!(
        end,
        JobEnd {
            outcome: outcome::EXIT,
            exit: 3
        }
    );
    assert_eq!(out.out_text(), "before exit\nEND block\n");

    let (end, out) = exec(&mut b, &f, "await Promise.new;");
    assert_eq!((end.outcome, end.exit), (outcome::DEADLOCK, 1));
    assert!(out.err_text().contains("deadlock"), "{}", out.err_text());

    // Each program gets a fresh VM: no globals leak between runs.
    let (_, out) = exec(&mut b, &f, "our $leak = 5; say 'set';");
    assert_eq!(out.out_text(), "set\n");
    let img = f.compile_program("p", "say 1;").unwrap();
    let mut o = Captured::default();
    b.exec(&img, "p", &mut o, &AtomicBool::new(false)).unwrap();
    assert_eq!(o.out_text(), "1\n");

    // Lots of output: backpressure through POLL, nothing lost or reordered.
    let (end, out) = exec(&mut b, &f, "for ^3000 { say \"line $_ of the output\" }");
    assert_eq!(end.exit, 0);
    let text = out.out_text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3000);
    assert_eq!(lines[2999], "line 2999 of the output");

    // react/whenever with HAL timers and pins, on the board's (fake) HAL.
    let (end, out) = exec(&mut b, &f, include_str!("../../../examples/blink.raku"));
    assert_eq!(end.exit, 0, "{}", out.err_text());
    assert_eq!(out.out_text(), "blinked 5 times; the LED is off\n");
    drop(b);
    let (_, hal) = sim.power_off();
    let writes: Vec<_> = hal.pin_writes().iter().filter(|w| w.pin == 25).collect();
    assert_eq!(writes.len(), 10, "blink toggled the LED ten times");
}

#[test]
fn tethered_repl_keeps_globals_and_survives_errors() {
    let mut f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    let mut b = connect(&f, &h);
    let input = "my $x = 41;\n\
                 $x + 1\n\
                 say $x * 2;\n\
                 sub triple($n) {\n\
                     $n * 3\n\
                 }\n\
                 triple(5)\n\
                 die 'oops';\n\
                 say 'still here';\n\
                 class Point { has $.x; method double { $!x * 2 } }\n\
                 Point.new(x => 21).double\n\
                 this is not raku (\n\
                 );\n\
                 say $x;\n\
                 exit 4;\n\
                 say 'not reached';\n";
    let mut out = Captured::default();
    let code = session::repl(&mut b, &mut f, &mut Cursor::new(input), &mut out, false).unwrap();
    assert_eq!(code, 4);
    // Exactly what the host REPL prints for the same input.
    assert_eq!(
        out.out_text(),
        "41\n42\n82\n&triple\n15\nstill here\n(Point)\n42\n41\n"
    );
    let err = out.err_text();
    assert!(
        err.contains("oops\n  in block <unit> at <repl-6> line 1\n"),
        "{err}"
    );
    assert!(err.contains("Undeclared routine"), "{err}");
    assert!(err.contains("SORRY"), "{err}");

    // A new session starts with no globals.
    let mut out = Captured::default();
    let code = session::repl(
        &mut b,
        &mut f,
        &mut Cursor::new("say $x;\nsay 'fresh';\n"),
        &mut out,
        false,
    )
    .unwrap();
    assert_eq!(code, 0);
    assert_eq!(out.out_text(), "fresh\n");
    assert!(out.err_text().contains("$x"), "{}", out.err_text());
    drop(b);
    sim.power_off();
}

#[test]
fn interrupt_stops_an_infinite_loop() {
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    let mut b = connect(&f, &h);
    let img = f
        .compile_program("spin.raku", "say 'spinning'; my $i = 0; loop { $i++ }")
        .unwrap();
    let flag = Arc::new(AtomicBool::new(false));
    let f2 = flag.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        f2.store(true, Ordering::SeqCst);
    });
    let mut out = Captured::default();
    let end = b.exec(&img, "spin.raku", &mut out, &flag).unwrap();
    t.join().unwrap();
    assert_eq!(
        end,
        JobEnd {
            outcome: outcome::INTERRUPTED,
            exit: 130
        }
    );
    assert_eq!(out.out_text(), "spinning\n");
    assert!(out.err_text().contains("Interrupted"));
    // The board is fine afterwards.
    let (end, out) = exec(&mut b, &f, "say 'next';");
    assert_eq!((end.exit, out.out_text().as_str()), (0, "next\n"));
    // A sleeping react is interruptible too (the wait wakes on input).
    let img = f
        .compile_program(
            "tick.raku",
            "react { whenever Supply.interval(1000) { say 'tick' } }",
        )
        .unwrap();
    let flag = Arc::new(AtomicBool::new(false));
    let f2 = flag.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        f2.store(true, Ordering::SeqCst);
    });
    let mut out = Captured::default();
    let end = b.exec(&img, "tick.raku", &mut out, &flag).unwrap();
    t.join().unwrap();
    assert_eq!(end.outcome, outcome::INTERRUPTED);
    drop(b);
    sim.power_off();
}

#[test]
fn install_reboot_autorun_uninstall() {
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    let mut b = connect(&f, &h);
    let blink = f
        .compile_program(
            "blink.raku",
            "use Board;\nmy $led = Pin.new(25, :out);\nfor ^4 { $led.toggle; sleep 0.25 }\nsay 'blink done';\n",
        )
        .unwrap();
    let seq = b.install(&blink, "blink.raku").unwrap();
    assert_eq!(seq, 1);
    let info = b.info().unwrap();
    let get = |k: &str| info.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    assert_eq!(
        get("installed"),
        Some(proto::InfoValue::Text("blink.raku".into()))
    );
    assert_eq!(
        get("installed-bytes"),
        Some(proto::InfoValue::Num(blink.len() as u32))
    );
    // Garbage never gets installed: the verifier rejects it.
    match b.install(&[0x55; 300], "junk") {
        Err(Error::Board(m)) => assert!(
            m.contains("refused the image: not a microraku bytecode image"),
            "{m}"
        ),
        r => panic!("{r:?}"),
    }
    let too_big = vec![0u8; SIM.slots[0].size as usize + 1];
    match b.install(&too_big, "big") {
        Err(Error::Board(m)) => assert!(m.contains("larger than a program slot"), "{m}"),
        r => panic!("{r:?}"),
    }
    drop(b);
    let (flash, _) = sim.power_off();

    // Power up: the installed program runs by itself, output as plain text.
    let (sim, h) = spawn(flash, Config::default());
    let text = read_until(&h, "blink done\r\n", Duration::from_secs(10));
    assert!(text.contains("installed: blink.raku"), "{text}");
    assert!(text.contains("blink done\r\n"), "{text}");
    let mut b = connect(&f, &h);
    let mut out = Captured::default();
    let end = b.run_installed(&mut out, &AtomicBool::new(false)).unwrap();
    assert_eq!((end.exit, out.out_text().as_str()), (0, "blink done\n"));
    drop(b);
    let (flash, hal) = sim.power_off();
    // Each program starts with a fresh simulated HAL: the second run.s writes.
    assert_eq!(hal.pin_writes().iter().filter(|w| w.pin == 25).count(), 4);

    // Uninstall: the next boot runs nothing.
    let (sim, h) = spawn(flash, Config::default());
    let mut b = connect(&f, &h);
    b.uninstall().unwrap();
    drop(b);
    let (flash, _) = sim.power_off();
    let (sim, h) = spawn(flash, Config::default());
    let text = read_until(&h, "> ", Duration::from_secs(10));
    assert!(text.contains("no program installed"), "{text}");
    assert!(!text.contains("blink done"), "{text}");
    sim.power_off();
}

/// `RESET` resets the board only once the host has the reply: on USB a
/// packet the host has not taken yet is lost at a reset (the loopback's
/// USB-like mode), which made about 1 `--reset` in 10 fail on a Pico 2
/// ("lost the board", M8). Each reset here is answered on the first try,
/// and none drops output the host had not read.
#[test]
fn reset_waits_until_the_host_has_the_reply() {
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    h.set_usb_like(true);
    for i in 0..5 {
        let mut b = connect(&f, &h);
        let before = b.link().stats.retransmits;
        b.reset().unwrap_or_else(|e| panic!("reset {i}: {e}"));
        assert_eq!(
            b.link().stats.retransmits,
            before,
            "reset {i}: the reply was lost"
        );
        drop(b);
        let end = Instant::now() + Duration::from_secs(10);
        while sim.boots() < i + 2 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(sim.boots(), i + 2, "reset {i}: no reboot");
        assert_eq!(h.lost_at_reset(), 0, "reset {i}: output lost at the reset");
    }
    sim.power_off();
}

#[test]
fn install_then_reset_command_reboots_into_the_program() {
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut b = Board::connect(Tee(h.clone(), seen.clone()), &f, fast())
        .unwrap_or_else(|e| panic!("connect: {e}"));
    let img = f
        .compile_program("hi.raku", "say 'hi from flash';")
        .unwrap();
    b.install(&img, "hi.raku").unwrap();
    seen.lock().unwrap().clear();
    b.reset().unwrap();
    // The reboot's output: what the client read behind the reply, then the
    // rest of it.
    let mut text = String::from_utf8_lossy(&seen.lock().unwrap()).into_owned();
    if !text.contains("hi from flash") {
        text.push_str(&read_until(&h, "hi from flash", Duration::from_secs(10)));
    }
    assert!(text.contains("hi from flash"), "{text:?}");
    assert_eq!(sim.boots(), 2);
    // Autorun can be disabled by the port (safe boot).
    let (flash, _) = sim.power_off();
    let safe = Config {
        autorun: false,
        ..Config::default()
    };
    let (sim, h) = spawn(flash, safe);
    let text = read_until(&h, "> ", Duration::from_secs(10));
    assert!(
        text.contains("installed: hi.raku") && !text.contains("hi from flash"),
        "{text}"
    );
    sim.power_off();
}

#[test]
fn power_cut_during_install_keeps_the_old_program() {
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    let mut b = connect(&f, &h);
    let old = f.compile_program("old.raku", "say 'old';").unwrap();
    b.install(&old, "old.raku").unwrap();
    drop(b);
    let (flash, _) = sim.power_off();
    let snapshot = flash.snapshot();
    let mut new_src = String::new();
    for i in 0..150 {
        new_src.push_str(&format!("say 'new {i}';\n"));
    }
    let new = f.compile_program("new.raku", &new_src).unwrap();
    // Cut the power after k flash operations of the new install, for a
    // spread of k, then boot and check which program runs.
    let mut flash = flash;
    let mut seen_new = false;
    for k in [0u32, 1, 2, 5, 9, 14, 20, 30, 40, 1000] {
        flash.restore(&snapshot);
        flash.set_power_cut(Some(port_common::flash::PowerCut { at_op: k, keep: 7 }));
        let (sim, h) = spawn(
            flash,
            Config {
                autorun: false,
                ..Config::default()
            },
        );
        let mut b = connect(&f, &h);
        let _ = b.install(&new, "new.raku");
        drop(b);
        let (mut fl, _) = sim.power_off();
        fl.reboot();
        let (sim, h) = spawn(fl, Config::default());
        let text = read_until(&h, "> ", Duration::from_secs(10));
        let old_ran = text.contains("old\r\n");
        let new_ran = text.contains("new 149\r\n");
        assert!(
            old_ran ^ new_ran,
            "k={k}: exactly one of old/new runs:\n{text}"
        );
        seen_new |= new_ran;
        flash = sim.power_off().0;
    }
    assert!(
        seen_new,
        "the uninterrupted install (k=1000) boots the new program"
    );
}

#[test]
fn prelude_problems_fail_cleanly() {
    let f = front();
    // No prelude at all.
    let (sim, h) = spawn(sim::flash_with_prelude(None), Config::default());
    let banner = read_until(&h, "> ", Duration::from_secs(10));
    assert!(banner.contains("no prelude in flash"), "{banner}");
    match Board::connect(Loop(h.clone()), &f, fast()) {
        Err(Error::Mismatch(m)) => assert!(m.contains("no prelude"), "{m}"),
        Err(e) => panic!("{e}"),
        Ok(_) => panic!("connected to a board without a prelude"),
    }
    sim.power_off();
    // A prelude compiled for other builtins (wrong build id).
    let refs: Vec<&[u8]> = f.prelude_images().iter().map(|v| v.as_slice()).collect();
    let wrong = port_common::prelude::build(&refs, tether::front::IMAGE_VERSION, f.build_id() ^ 1);
    let (sim, h) = spawn(sim::flash_with_prelude(Some(&wrong)), Config::default());
    match Board::connect(Loop(h.clone()), &f, fast()) {
        Err(Error::Mismatch(m)) => assert!(m.contains("different firmware build"), "{m}"),
        Err(e) => panic!("{e}"),
        Ok(_) => panic!("connected"),
    }
    sim.power_off();
    // A prelude of a future bytecode format.
    let future = port_common::prelude::build(&refs, 0x0002_0000, f.build_id());
    let (sim, h) = spawn(sim::flash_with_prelude(Some(&future)), Config::default());
    match Board::connect(Loop(h.clone()), &f, fast()) {
        Err(Error::Mismatch(m)) => assert!(m.contains("bytecode format 2.0"), "{m}"),
        Err(e) => panic!("{e}"),
        Ok(_) => panic!("connected"),
    }
    sim.power_off();
    // A corrupted prelude.
    let mut bad = f.prelude_blob();
    let n = bad.len();
    bad[n - 100] ^= 1;
    let (sim, h) = spawn(sim::flash_with_prelude(Some(&bad)), Config::default());
    match Board::connect(Loop(h.clone()), &f, fast()) {
        Err(Error::Mismatch(m)) => assert!(m.contains("corrupt"), "{m}"),
        Err(e) => panic!("{e}"),
        Ok(_) => panic!("connected"),
    }
    sim.power_off();
}

/// A fake board that answers HELLO as another protocol version would:
/// the message says which side is older (ADR 0014 D7).
#[test]
fn protocol_version_mismatch_is_explained() {
    let f = front();
    // A newer board: update microraku.
    let m = fake_protocol(&f, 7);
    assert!(m.contains("tether protocol 7"), "{m}");
    assert!(m.contains("this microraku is older than the board's firmware: update microraku"), "{m}");
    // An older board: flash it.
    let m = fake_protocol(&f, 0);
    assert!(m.contains("tether protocol 0"), "{m}");
    assert!(m.contains("the board's firmware is older than this microraku: flash the firmware"), "{m}");
}

fn fake_protocol(f: &FrontEnd, version: u16) -> String {
    let (b_end, h) = sim::loopback();
    let stop = Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
    let fake = std::thread::spawn(move || {
        use board_runtime::Transport;
        let mut t = SimTransport::Loop(b_end);
        let mut r = proto::FrameReader::new();
        while !s2.load(Ordering::SeqCst) {
            let mut buf = [0u8; 256];
            let n = t.read(&mut buf);
            for &byte in &buf[..n] {
                if let proto::Received::Frame(fr) = r.feed(byte) {
                    let mut p = vec![proto::status::OK];
                    p.extend_from_slice(&proto::BOARD_MAGIC);
                    p.extend_from_slice(&version.to_le_bytes());
                    let reply = proto::frame_bytes(proto::kind::RESP, fr.seq, &p);
                    t.write(&reply);
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    let m = match Board::connect(Loop(h), f, fast()) {
        Err(Error::Mismatch(m)) => m,
        Err(e) => panic!("{e}"),
        Ok(_) => panic!("connected"),
    };
    stop.store(true, Ordering::SeqCst);
    fake.join().unwrap();
    m
}

#[test]
fn no_board_times_out_cleanly() {
    let f = front();
    let (_b, h) = sim::loopback();
    let cfg = LinkConfig {
        timeout: Duration::from_millis(50),
        retries: 2,
    };
    match Board::connect(Loop(h), &f, cfg) {
        Err(Error::Mismatch(m)) => assert!(m.contains("no answer"), "{m}"),
        Err(e) => panic!("{e}"),
        Ok(_) => panic!("connected to nothing"),
    }
}

/// Late replies from an earlier session, one on every sequence number,
/// ahead of the board's own: whatever number the link starts from, one of
/// them answers the first HELLO, and the handshake still finds the board
/// (the 1-in-256 flake of `fuzzed_link_converges`, seed 2, 2026-12-04).
#[test]
fn stale_replies_before_hello() {
    struct Stale {
        inner: Loop,
        stale: Vec<u8>,
    }
    impl HostTransport for Stale {
        fn read(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
            if self.stale.is_empty() {
                return self.inner.read(buf, timeout);
            }
            let n = buf.len().min(self.stale.len());
            buf[..n].copy_from_slice(&self.stale[..n]);
            self.stale.drain(..n);
            Ok(n)
        }
        fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
            self.inner.write_all(buf)
        }
        fn describe(&self) -> String {
            String::from("stale")
        }
    }
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    let mut stale = Vec::new();
    for seq in 0..=255u8 {
        // An OK reply with an empty payload, as BYE's.
        stale.push(0);
        stale.extend_from_slice(&proto::frame_bytes(proto::kind::RESP, seq, &[proto::status::OK]));
    }
    let t = Stale {
        inner: Loop(h.clone()),
        stale,
    };
    let mut b = Board::connect(t, &f, fast()).unwrap_or_else(|e| panic!("connect: {e}"));
    let (end, out) = exec(&mut b, &f, "say 6 * 7;");
    assert_eq!(end.exit, 0);
    assert_eq!(out.out_text(), "42\n");
    let _ = b.bye();
    sim.power_off();
}

/// The link under fire: damaged traffic in both directions still gives
/// exactly the clean results (or a clean error, never a wrong answer).
#[test]
fn fuzzed_link_converges() {
    let mut f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    let program = "for ^40 { say \"row $_\" }\nnote 'done';\n";
    let img = f.compile_program("fuzz.raku", program).unwrap();
    let want_out: String = (0..40).map(|i| format!("row {i}\n")).collect();
    let mut damaged = 0;
    let mut retransmits = 0;
    for seed in 1..=6u64 {
        let t = Faulty {
            inner: Loop(h.clone()),
            rng: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15),
            rate: 40,
            damaged: 0,
        };
        let cfg = LinkConfig {
            timeout: Duration::from_millis(150),
            retries: 20,
        };
        let mut b = match Board::connect(t, &f, cfg) {
            Ok(b) => b,
            Err(e) => panic!("seed {seed}: connect: {e}"),
        };
        for _ in 0..2 {
            let mut out = Captured::default();
            let end = b
                .exec(&img, "fuzz.raku", &mut out, &AtomicBool::new(false))
                .unwrap();
            assert_eq!(end.exit, 0, "seed {seed}");
            assert_eq!(out.out_text(), want_out, "seed {seed}");
            assert_eq!(out.err_text(), "done\n", "seed {seed}");
        }
        let mut out = Captured::default();
        let code = session::repl(
            &mut b,
            &mut f,
            &mut Cursor::new("my @a = 1..5;\n@a.sum\nsay @a.map(* * 2).join(',');\n"),
            &mut out,
            false,
        )
        .unwrap();
        assert_eq!(code, 0);
        assert_eq!(
            out.out_text(),
            "[1 2 3 4 5]\n15\n2,4,6,8,10\n",
            "seed {seed}"
        );
        let blob = vec![7u8; 4000];
        // An install of garbage: rejected by the verifier, cleanly.
        assert!(
            matches!(b.install(&blob, "junk"), Err(Error::Board(_))),
            "seed {seed}"
        );
        retransmits += b.link().stats.retransmits;
        damaged += b.link().transport().damaged;
        let _ = b.bye();
    }
    assert!(damaged > 50, "the fuzzer damaged traffic ({damaged})");
    assert!(retransmits > 10, "retransmissions happened ({retransmits})");
    sim.power_off();
}

#[test]
fn disconnect_returns_the_console_to_plain_text() {
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    let mut b = connect(&f, &h);
    let _ = exec(&mut b, &f, "say 1;");
    drop(b);
    h.set_connected(false);
    std::thread::sleep(Duration::from_millis(100));
    h.set_connected(true);
    let banner = read_until(&h, "> ", Duration::from_secs(10));
    assert!(banner.contains("microraku"), "{banner}");
    sim.power_off();
}

/// A host that stops polling never hangs the board: after a while the
/// program's oldest output is dropped (and counted) so it keeps running.
#[test]
fn a_host_that_stops_polling_does_not_hang_the_board() {
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    let mut b = connect(&f, &h);
    let img = f
        .compile_program(
            "chatty.raku",
            "for ^2000 { say \"chatter $_ with some padding\" }\nsay 'finished';\n",
        )
        .unwrap();
    b.install(&img, "chatty.raku").unwrap();
    // Start it without polling.
    let r = b.link().request(proto::cmd::RUN_INSTALLED, &[]).unwrap();
    assert_eq!(r.status, proto::status::OK);
    std::thread::sleep(Duration::from_millis(3500));
    // Meanwhile the board kept answering (HELLO-level requests work).
    let mut out = Captured::default();
    let job = u16::from_le_bytes([r.payload[0], r.payload[1]]);
    let end = b.follow(job, &mut out, &AtomicBool::new(false)).unwrap();
    assert_eq!(end.exit, 0);
    assert!(
        out.err_text().contains("bytes of output dropped"),
        "{}",
        out.err_text()
    );
    assert!(out.out_text().ends_with("finished\n"), "{}", out.out_text());
    drop(b);
    sim.power_off();
}

#[test]
fn ram_limits_are_reported_not_fatal() {
    let mut f = front();
    let small = Config {
        repl_budget: 1500,
        max_ram_image: 4096,
        ..Config::default()
    };
    let (sim, h) = spawn(fresh_flash(&f), small);
    let mut b = connect(&f, &h);
    let mut big = String::new();
    for i in 0..200 {
        big.push_str(&format!("say 'line {i}';\n"));
    }
    let img = f.compile_program("big.raku", &big).unwrap();
    assert!(img.len() > 4096);
    match b.exec(
        &img,
        "big.raku",
        &mut Captured::default(),
        &AtomicBool::new(false),
    ) {
        Err(Error::Board(m)) => assert!(m.contains("at most 4096"), "{m}"),
        r => panic!("{r:?}"),
    }
    // REPL lines until the session's image budget is used up; then a clear
    // message, and a new session works again.
    let input: String = (0..40).map(|i| format!("my $v{i} = {i};\n")).collect();
    let mut out = Captured::default();
    let code = session::repl(&mut b, &mut f, &mut Cursor::new(input), &mut out, false).unwrap();
    assert_eq!(code, 0);
    assert!(
        out.err_text().contains("used all of its image memory"),
        "{}",
        out.err_text()
    );
    let mut out = Captured::default();
    session::repl(
        &mut b,
        &mut f,
        &mut Cursor::new("say 'again';\n"),
        &mut out,
        false,
    )
    .unwrap();
    assert_eq!(out.out_text(), "again\n");
    drop(b);
    sim.power_off();
}

/// Filling the GC heap is an ordinary Raku exception on the board too:
/// reported, and the board carries on with a fresh VM.
#[test]
fn out_of_memory_is_recoverable() {
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    let mut b = connect(&f, &h);
    let (end, out) = exec(&mut b, &f, "my @a; loop { @a.push: 'x' x 1000 ~ @a.elems }");
    assert_eq!((end.outcome, end.exit), (outcome::DIED, 1));
    assert!(
        out.err_text().starts_with("Out of memory\n"),
        "{}",
        out.err_text()
    );
    let (end, out) = exec(&mut b, &f, "say 'alive';");
    assert_eq!((end.exit, out.out_text().as_str()), (0, "alive\n"));
    drop(b);
    sim.power_off();
}

/// A host that dies in the middle of an install leaves nothing behind: the
/// next host's HELLO abandons the transfer, so a stray LOAD_DATA cannot
/// continue the dead session's install (and a RAM transfer's buffer is
/// freed).
#[test]
fn a_new_host_abandons_a_dead_hosts_transfer() {
    use port_common::crc32::crc32;
    use port_common::proto::{cmd, status, target, Writer, CHUNK};
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    let mut b = connect(&f, &h);
    let a = f.compile_program("a.raku", "say 'A';").unwrap();
    b.install(&a, "a.raku").unwrap();
    let mut src = String::new();
    for i in 0..60 {
        src.push_str(&format!("say 'line {i} of b';\n"));
    }
    let img = f.compile_program("b.raku", &src).unwrap();
    assert!(img.len() > 4 * CHUNK);
    let begin = |tgt: u8| {
        let mut w = Writer::new();
        w.u8(tgt)
            .u32(img.len() as u32)
            .u32(crc32(&img))
            .str("b.raku");
        w.finish()
    };
    let chunk = |i: usize| {
        let mut w = Writer::new();
        w.u32((i * CHUNK) as u32)
            .bytes(&img[i * CHUNK..(i + 1) * CHUNK]);
        w.finish()
    };
    for tgt in [target::INSTALL, target::PROGRAM] {
        let r = b.link().request(cmd::LOAD_BEGIN, &begin(tgt)).unwrap();
        assert_eq!(r.status, status::OK);
        for i in 0..3 {
            let r = b.link().request(cmd::LOAD_DATA, &chunk(i)).unwrap();
            assert_eq!(r.status, status::OK);
        }
        // The host vanishes without BYE; another one connects.
        drop(b);
        b = connect(&f, &h);
        let r = b.link().request(cmd::LOAD_DATA, &chunk(3)).unwrap();
        assert_eq!(r.status, status::ERROR, "target {tgt}");
        assert!(
            String::from_utf8_lossy(&r.payload).contains("no transfer in progress"),
            "{}",
            String::from_utf8_lossy(&r.payload)
        );
    }
    // The old program is still the installed one, and installs still work.
    let mut out = Captured::default();
    let end = b.run_installed(&mut out, &AtomicBool::new(false)).unwrap();
    assert_eq!((end.exit, out.out_text().as_str()), (0, "A\n"));
    b.install(&img, "b.raku").unwrap();
    let mut out = Captured::default();
    b.run_installed(&mut out, &AtomicBool::new(false)).unwrap();
    assert!(out.out_text().ends_with("line 59 of b\n"));
    drop(b);
    sim.power_off();
}

/// An install is checked by loading the program into a booted VM before
/// the header is committed: a program that would not leave enough RAM to
/// run (here: an impossible headroom) is refused, and the old program
/// stays installed, instead of failing at every boot.
#[test]
fn install_refuses_a_program_too_large_for_the_boards_ram() {
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    let mut b = connect(&f, &h);
    let a = f.compile_program("a.raku", "say 'A';").unwrap();
    b.install(&a, "a.raku").unwrap();
    drop(b);
    let (flash, _) = sim.power_off();
    let tight = Config {
        install_headroom: usize::MAX,
        ..Config::default()
    };
    let (sim, h) = spawn(
        flash,
        Config {
            autorun: false,
            ..tight
        },
    );
    let mut b = connect(&f, &h);
    let img = f.compile_program("b.raku", "say 'B';").unwrap();
    match b.install(&img, "b.raku") {
        Err(Error::Board(m)) => assert!(m.contains("too large for this board"), "{m}"),
        r => panic!("{r:?}"),
    }
    let mut out = Captured::default();
    let end = b.run_installed(&mut out, &AtomicBool::new(false)).unwrap();
    assert_eq!((end.exit, out.out_text().as_str()), (0, "A\n"));
    drop(b);
    sim.power_off();
}

/// Ctrl-C at the tethered REPL's prompt ends the REPL with status 130
/// (the caller then says BYE) instead of killing the tool, which would
/// leave the board in framed mode until its silence timeout. The reader
/// stands in for a terminal read that SIGINT interrupts (EINTR).
#[test]
fn ctrl_c_at_the_repl_prompt_ends_the_session_cleanly() {
    struct Interrupting {
        first: Option<Cursor<&'static [u8]>>,
    }
    impl std::io::Read for Interrupting {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            unreachable!("the REPL reads through BufRead")
        }
    }
    impl std::io::BufRead for Interrupting {
        fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
            if let Some(c) = self.first.as_mut() {
                if (c.position() as usize) < c.get_ref().len() {
                    return c.fill_buf();
                }
            }
            // The user presses Ctrl-C at the prompt.
            tether::sigint::flag().store(true, Ordering::SeqCst);
            Err(std::io::Error::from(std::io::ErrorKind::Interrupted))
        }
        fn consume(&mut self, n: usize) {
            if let Some(c) = self.first.as_mut() {
                c.consume(n);
            }
        }
    }
    let mut f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    let mut b = connect(&f, &h);
    let mut input = Interrupting {
        first: Some(Cursor::new(b"say 'before';\n")),
    };
    let mut out = Captured::default();
    let code = session::repl(&mut b, &mut f, &mut input, &mut out, false).unwrap();
    assert_eq!(code, session::EXIT_SIGINT);
    assert_eq!(out.out_text(), "before\n");
    // The board is still in framed mode and answers; BYE gives the plain
    // console back right away.
    b.bye().unwrap();
    h.write(b"help\r");
    let help = read_until(&h, "Ctrl-C", Duration::from_secs(5));
    assert!(help.contains("Commands (at the"), "{help}");
    sim.power_off();

}

/// `INFO` must fit in one reply (`MAX_PAYLOAD`): its last keys, the
/// standalone REPL's measurements, are there.
#[test]
fn info_reply_holds_every_key() {
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    let mut b = connect(&f, &h);
    // With an installed program (its name, size, CRC and slot are keys).
    let img = f.compile_program("p.raku", "say 1").unwrap();
    b.install(&img, "a-program-with-a-long-name.raku").unwrap();
    let info = b.info().unwrap();
    let keys: Vec<&str> = info.iter().map(|(k, _)| k.as_str()).collect();
    assert!(keys.contains(&"installed-slot"), "{keys:?}");
    // Page 1 of INFO (ADR 0014 D7) comes on top of the frame below.
    const PAGE_1: [&str; 7] = [
        "repl",
        "chip",
        "max-depth",
        "repl-const-compile-us-max",
        "installed-abi",
        "rust-heap-idle",
        "handler-stack-peak",
    ];
    for k in ["repl", "chip", "max-depth", "installed-abi"] {
        assert!(keys.contains(&k), "{k} missing from {keys:?}");
    }
    // The boards add rust-heap-used/-peak/-bytes and idle-ms (about 70
    // bytes): they must fit too.
    let bytes: usize = info
        .iter()
        .filter(|(k, _)| !PAGE_1.contains(&k.as_str()))
        .map(|(k, v)| {
            2 + k.len()
                + match v {
                    proto::InfoValue::Num(_) => 5,
                    proto::InfoValue::Text(t) => 3 + t.len(),
                }
        })
        .sum();
    assert!(bytes + 80 < proto::MAX_PAYLOAD, "INFO is {bytes} bytes");


    for k in [
        "uptime-ms",
        "repl-compile-us-max",
        "repl-const-compile-us-max",
        "repl-compile-ns",
        "repl-heap-peak",
        "repl-stack-peak",
    ] {
        assert!(keys.contains(&k), "{k} missing from {keys:?}");
    }
    b.bye().unwrap();
    sim.power_off();
}

/// A host tool that takes over in the middle of a standalone REPL input
/// (ADR 0012): the half-typed input is dropped, the tool's job runs, and
/// after BYE the console prompts for a new input.
#[test]
fn a_host_tool_takes_over_a_half_typed_repl_input() {
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    read_until(&h, "> ", Duration::from_secs(10));
    h.write(b"my $kept = 5\r");
    read_until(&h, "5\r\n> ", Duration::from_secs(10));
    h.write(b"sub f {\r");
    let cont = read_until(&h, "* ", Duration::from_secs(10));
    assert!(cont.ends_with("* "), "{cont:?}");
    let mut board = connect(&f, &h);
    let (end, out) = exec(&mut board, &f, "say 'framed';");
    assert_eq!((end.exit, out.out_text().as_str()), (0, "framed\n"));
    board.bye().unwrap();
    // (The client may have read the prompt behind BYE's reply: an empty
    // line prompts again, `> ` and not `* `.)
    h.write(b"\r");
    let p = read_until(&h, "\r\n> ", Duration::from_secs(5));
    assert!(p.ends_with("\r\n> "), "{p:?}");
    // The program ran in a fresh VM: a new session.

    h.write(b"say 1 + 1\r");
    let out = read_until(&h, "2\r\n> ", Duration::from_secs(10));
    assert!(out.contains("say 1 + 1\r\n2\r\n> "), "{out:?}");
    sim.power_off();
}

/// A host tool attaches while compile-time code of a standalone REPL input
/// runs (`BEGIN { loop { } }`): its HELLO is answered at once, and its
/// first request interrupts the compile-time code (as it stops a running
/// REPL line), so the program runs. Before, the reply sat unsent and every
/// request was BUSY until the tool gave up.
#[test]
fn a_host_tool_takes_over_from_compile_time_code() {
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    read_until(&h, "> ", Duration::from_secs(10));
    h.write(b"BEGIN { loop { } }\r");
    read_until(&h, "BEGIN { loop { } }\r\n", Duration::from_secs(5));
    std::thread::sleep(Duration::from_millis(50));
    let t0 = Instant::now();
    let mut board = connect(&f, &h);
    assert!(t0.elapsed() < Duration::from_secs(2), "connect took {:?}", t0.elapsed());
    let (end, out) = exec(&mut board, &f, "say 'framed';");
    assert_eq!((end.exit, out.out_text().as_str()), (0, "framed\n"));
    board.bye().unwrap();
    h.write(b"say 6 * 7\r");
    let out = read_until(&h, "42\r\n> ", Duration::from_secs(10));
    assert!(out.contains("say 6 * 7\r\n42\r\n> "), "{out:?}");
    sim.power_off();
}

/// Pastes that hit a limit of the board's REPL: the rest of the paste is
/// discarded (and counted), never run line by line at top level (the body
/// of a half-pasted sub ran there, on a board that could drive pins), and
/// the prompt comes back once the paste is over.
#[test]
fn a_paste_over_a_limit_runs_none_of_its_rest() {
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    read_until(&h, "> ", Duration::from_secs(10));
    // A line over 256 bytes inside a sub.
    let long = format!("  say '{}';", "x".repeat(300));
    let paste = format!("sub g {{\r  say 'start';\r{long}\r  say 'end';\r}}\rg()\r");
    h.write(paste.as_bytes());
    let out = read_until(&h, " per line]\r\n> ", Duration::from_secs(10));
    assert!(out.contains("line too long"), "{out:?}");
    assert!(out.contains("bytes of pasted input discarded"), "{out:?}");
    h.write(b"say 'after'\r");
    let after = read_until(&h, "after\r\n> ", Duration::from_secs(10));
    let all = out + &after;
    assert!(after.contains("say 'after'\r\nafter\r\n> "), "{all:?}");
    for never in ["\r\nend\r\n", "\r\nstart\r\n", "Expected a term", "Undeclared"] {
        assert!(!all.contains(never), "{never:?} in {all:?}");
    }
    // An input over 2 KiB: a block of 200 statements.
    let mut paste = String::from("{\r");
    for n in 0..200 {
        paste.push_str(&format!("my $q{n} = {n};\r"));
    }
    paste.push_str("}\r");
    h.write(paste.as_bytes());
    let out = read_until(&h, " per line]\r\n> ", Duration::from_secs(10));
    assert!(out.contains("input too long"), "{out:?}");
    h.write(b"say 'again'\r");
    let after = read_until(&h, "again\r\n> ", Duration::from_secs(10));
    let all = out + &after;
    assert!(after.contains("say 'again'\r\nagain\r\n> "), "{all:?}");
    assert!(!all.contains("\r\n199\r\n") && !all.contains("Expected a term"), "{all:?}");
    sim.power_off();
}

/// ADR 0014 D7: a program compiled for the board records its build id and
/// prelude CRC (`?abi`); one installed for other builtins still autoruns,
/// with a banner line and `INFO` `installed-abi` saying what differs; a
/// failed link names both halves; `?mmio` images run only on their chip.
#[test]
fn abi_and_mmio_metadata_on_a_board() {
    let mut f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    let mut b = connect(&f, &h);
    let hello = b.hello().clone();
    assert_eq!(hello.chip, "rp2350");
    assert_eq!(hello.repl, proto::repl_kind::STANDALONE);
    f.set_board(&hello);
    let ours = format!("{:08x} {:08x}", hello.build_id, hello.prelude_crc);
    let info_text = |b: &mut Board<Loop>, k: &str| {
        b.info()
            .unwrap()
            .into_iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| match v {
                proto::InfoValue::Text(t) => t,
                proto::InfoValue::Num(n) => n.to_string(),
            })
    };

    // Compiled for this board: same abi, no banner line.
    let img = f.compile_program("p.raku", "say 'p ran'").unwrap();
    let view = bytecode::Image::from_bytes(&img).ok().unwrap();
    assert_eq!(bytecode::meta::abi(&view).map(|a| a.text()), Some(ours.clone()));
    b.install(&img, "p.raku").unwrap();
    assert_eq!(info_text(&mut b, "installed-abi"), Some(ours.clone()));
    assert_eq!(info_text(&mut b, "chip").as_deref(), Some("rp2350"));
    assert_eq!(info_text(&mut b, "repl").as_deref(), Some("standalone"));
    assert_eq!(info_text(&mut b, "max-depth").as_deref(), Some("32"));
    drop(b);
    let (flash, _) = sim.power_off();
    let (sim, h) = spawn(flash, Config::default());
    let text = read_until(&h, "p ran\r\n", Duration::from_secs(10));
    assert!(!text.contains("was compiled for"), "{text}");

    // Compiled for other builtins: it links (same names), autoruns, and
    // the banner says so.
    let mut b = connect(&f, &h);
    let mut other = hello.clone();
    other.build_id ^= 1;
    f.set_board(&other);
    let img = f.compile_program("p.raku", "say 'p ran'").unwrap();
    b.install(&img, "p.raku").unwrap();
    let t = info_text(&mut b, "installed-abi").unwrap();
    assert!(t.ends_with(" (other builtins)"), "{t}");
    // A failed link names both halves.
    let mut env = f.base_env().clone();
    env.add("&no-such-sub");
    let opts = compiler::CompileOptions {
        abi: Some(bytecode::meta::Abi {
            build_id: other.build_id,
            prelude_crc: other.prelude_crc,
        }),
        ..Default::default()
    };
    let bad = compiler::compile_str("no-such-sub()", &env, &opts, None).ok().unwrap();
    let mut out = Captured::default();
    match b.exec(&bad, "bad.raku", &mut out, &AtomicBool::new(false)) {
        Err(Error::Board(m)) => assert!(
            m.contains(&format!(
                "image needs '&no-such-sub', which no loaded image or builtin provides (compiled for builtins {:08x} and prelude {:08x}; this firmware has {:08x} and {:08x}: recompile it)",
                other.build_id, other.prelude_crc, hello.build_id, hello.prelude_crc
            )),
            "{m}"
        ),
        r => panic!("{r:?}"),
    }
    // MMIO compiled for another chip is refused; for this one it runs.
    let mmio = "class SIO is repr('MMIO') is address(0xD000_0000) { has uint32 $.cpuid }\nsay SIO.cpuid;\n";
    let mut pico = hello.clone();
    pico.chip = String::from("rp2040");
    f.set_board(&pico);
    let img = f.compile_program("m.raku", mmio).unwrap();
    match b.exec(&img, "m.raku", &mut Captured::default(), &AtomicBool::new(false)) {
        Err(Error::Board(m)) => assert_eq!(
            m,
            "this program uses the registers of the rp2040 (compiled for it); this board is an rp2350"
        ),
        r => panic!("{r:?}"),
    }
    f.set_board(&hello);
    let (end, out) = exec(&mut b, &f, mmio);
    assert_eq!((end.exit, out.out_text().as_str()), (0, "0\n"));
    drop(b);
    let (flash, _) = sim.power_off();
    let (sim, h) = spawn(flash, Config::default());
    let text = read_until(&h, "p ran\r\n", Duration::from_secs(10));
    assert!(
        text.contains("installed program p.raku was compiled for other builtins; reinstall it if it misbehaves\r\n"),
        "{text}"
    );
    assert!(text.contains("p ran\r\n"), "it still autoruns: {text}");
    sim.power_off();
}

/// The test requests (`--test-overflow`, `--test-hang`) need a
/// `test-commands` firmware; any other refuses them with a message that
/// says what to flash, and keeps working.
#[test]
fn test_requests_need_a_test_commands_firmware() {
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    let mut b = connect(&f, &h);
    let unknown = |r: Result<(), Error>| match r {
        Err(Error::Mismatch(m)) => assert!(
            m.contains("does not know request 0x7f") && m.contains("flash the firmware"),
            "{m}"
        ),
        r => panic!("{r:?}"),
    };
    unknown(b.test_command(proto::test::STACK_OVERFLOW));
    unknown(b.test_hang());
    let (end, out) = exec(&mut b, &f, "say 6 * 7;\n");
    assert_eq!((end.exit, out.out_text().as_str()), (0, "42\n"));
    drop(b);
    sim.power_off();
}

/// The loopback until `mute` is set, then a board that reads and says
/// nothing (a hung one), counting the writes it swallows.
struct Muted {
    inner: Loop,
    mute: Arc<AtomicBool>,
    swallowed: Arc<std::sync::atomic::AtomicUsize>,
}

impl HostTransport for Muted {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
        if self.mute.load(Ordering::SeqCst) {
            std::thread::sleep(timeout.min(Duration::from_millis(5)));
            return Ok(0);
        }
        self.inner.read(buf, timeout)
    }
    fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        if self.mute.load(Ordering::SeqCst) {
            self.swallowed.fetch_add(1, Ordering::SeqCst);
            return Ok(());
        }
        self.inner.write_all(buf)
    }
    fn describe(&self) -> String {
        String::from("muted loopback")
    }
}

/// `--test-hang` sends its request at most three times: a copy that
/// reached the board after its watchdog reset would hang it again. The
/// link's own retry count is back afterwards.
#[test]
fn a_hang_request_is_sent_at_most_three_times() {
    let f = front();
    let (sim, h) = spawn(fresh_flash(&f), Config::default());
    let mute = Arc::new(AtomicBool::new(false));
    let swallowed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let t = Muted {
        inner: Loop(h.clone()),
        mute: mute.clone(),
        swallowed: swallowed.clone(),
    };
    let config = LinkConfig {
        timeout: Duration::from_millis(100),
        retries: 10,
    };
    let mut b = Board::connect(t, &f, fast()).unwrap_or_else(|e| panic!("connect: {e}"));
    b.link().config = config;
    mute.store(true, Ordering::SeqCst);
    match b.test_hang() {
        Err(Error::Link(tether::link::LinkError::NoReply {
            kind: 0x7F,
            tries: 3,
        })) => {}
        r => panic!("{r:?}"),
    }
    assert_eq!(swallowed.load(Ordering::SeqCst), 3, "requests sent");
    assert_eq!(b.link().config.retries, 10, "the link's retries restored");
    drop(b);
    sim.power_off();
}
