//! Tethered compiles evaluate compile-time code on the computer (ADR 0016
//! D8): the real host client and its compile-time VM against the board
//! runtime on a simulated board.

use std::io::Cursor;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use board_runtime::sim::{self, HostEnd, SimBoard, SimTransport};
use board_runtime::Config;
use port_common::proto::Hello;
use tether::ceval::Printed;
use tether::client::Captured;
use tether::link::LinkConfig;
use tether::{session, Board, FrontEnd, HostTransport, ReplStep};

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

fn fast() -> LinkConfig {
    LinkConfig {
        timeout: Duration::from_secs(3),
        retries: 10,
    }
}

/// A simulated board with `config`, connected, and the front end set for
/// it.
fn board(config: Config) -> (FrontEnd, SimBoard, Board<Loop>) {
    let mut front = FrontEnd::new().expect("front end");
    let (b, h) = sim::loopback();
    let flash = sim::flash_with_prelude(Some(&front.prelude_blob()));
    let sim = SimBoard::spawn(flash, SimTransport::Loop(b), config);
    let board = Board::connect(Loop(h), &front, fast()).unwrap_or_else(|e| panic!("connect: {e}"));
    front.set_board(board.hello());
    (front, sim, board)
}

/// A board that only said `HELLO` (no link): this host's prelude, the
/// given name and chip.
fn hello_only(name: &str, chip: &str) -> (FrontEnd, Hello) {
    let (front, sim, b) = board(Config::default());
    let mut h = b.hello().clone();
    drop(b);
    sim.power_off();
    h.board = String::from(name);
    h.chip = String::from(chip);
    (front, h)
}

fn exec(b: &mut Board<Loop>, img: &[u8]) -> Captured {
    let mut out = Captured::default();
    let end = b
        .exec(img, "prog.raku", &mut out, &AtomicBool::new(false))
        .unwrap_or_else(|e| panic!("exec: {e}"));
    assert_eq!(end.exit, 0, "{}", out.err_text());
    out
}

fn disasm(img: &[u8]) -> String {
    bytecode::disasm::disassemble(&bytecode::Image::from_bytes(img).ok().expect("image"))
}

fn minor(img: &[u8]) -> u32 {
    bytecode::Image::from_bytes(img)
        .ok()
        .expect("image")
        .version()
        & 0xffff
}

fn printed(front: &mut FrontEnd) -> (String, String) {
    let (mut out, mut err) = (String::new(), String::new());
    for p in front.take_printed() {
        match p {
            Printed::Out(b) => out.push_str(&String::from_utf8_lossy(&b)),
            Printed::Err(b) => err.push_str(&String::from_utf8_lossy(&b)),
        }
    }
    (out, err)
}

const TABLE: &str =
    "constant @W = (^4096).map(* * 2);\nsay @W.elems, ' ', @W[4095], ' ', @W.sum;\n";

/// The 4096-entry table is image data (no `map` in the code), and runs
/// from RAM on a board that takes 32 KiB images.
#[test]
fn a_table_is_computed_here_and_sent_as_data() {
    let (mut front, sim, mut b) = board(Config::default());
    assert_eq!(b.hello().max_ram_image, 32 * 1024);
    let img = front.compile_for_board("table.raku", TABLE, true).unwrap();
    let d = disasm(&img);
    assert!(d.contains("List(4096)"), "{d}");
    assert!(!d.contains("map"), "{d}");
    assert_eq!(minor(&img), 3);
    assert_eq!(printed(&mut front), (String::new(), String::new()));
    let out = exec(&mut b, &img);
    assert_eq!(out.out_text(), "4096 8190 16773120\n");
    drop(b);
    sim.power_off();
}

/// A RAM run over the board's `max_ram_image` because of its tables is
/// compiled again with the constants left to the board, with a warning
/// naming `--install`; an install keeps the data.
#[test]
fn a_ram_run_over_the_limit_computes_its_tables_on_the_board() {
    let (mut front, sim, mut b) = board(Config {
        max_ram_image: 16 * 1024,
        ..Config::default()
    });
    assert_eq!(b.hello().max_ram_image, 16 * 1024);
    let src = format!("constant @V = do {{ note 'init'; (1, 2) }};\n{TABLE}say @V;\n");
    let img = front.compile_for_board("table.raku", &src, true).unwrap();
    let (out, err) = printed(&mut front);
    assert_eq!(out, "");
    // The dropped compile's `note` is not shown: it runs on the board.
    assert!(!err.contains("init"), "{err}");
    assert!(
        err.contains("warning: table.raku with its constants evaluated is a"),
        "{err}"
    );
    assert!(
        err.contains("more than the 16384 bytes the board runs from RAM"),
        "{err}"
    );
    assert!(err.contains("`--install` keeps them in flash"), "{err}");
    assert_eq!(minor(&img), 2);
    assert!(img.len() < 16 * 1024);
    let run = exec(&mut b, &img);
    assert_eq!(run.out_text(), "4096 8190 16773120\n(1 2)\n");
    assert_eq!(run.err_text(), "init\n");
    // Installed, the tables stay data (the board's flash slot holds them).
    let installed = front.compile_for_board("table.raku", &src, false).unwrap();
    let (_, err) = printed(&mut front);
    assert_eq!(err, "init\n");
    assert_eq!(minor(&installed), 3);
    assert!(installed.len() > 16 * 1024);
    drop(b);
    sim.power_off();
}

/// A folded scalar constant can make a 1.2 image too large as well
/// (`"x" x 20000` is a 20 KB string the board built before M7): the RAM
/// run falls back whatever the image's version (the M7 review's finding).
/// A program that is too large without the evaluator too keeps its
/// evaluated image (the board refuses either).
#[test]
fn a_ram_run_over_the_limit_because_of_a_scalar_falls_back_too() {
    let (mut front, sim, mut b) = board(Config {
        max_ram_image: 16 * 1024,
        ..Config::default()
    });
    let src = "constant S = \"x\" x 20000;\nsay S.chars;\n";
    let img = front.compile_for_board("big.raku", src, true).unwrap();
    let (_, err) = printed(&mut front);
    assert!(
        err.contains("warning: big.raku with its constants evaluated is a"),
        "{err}"
    );
    assert!(img.len() < 16 * 1024);
    assert_eq!(exec(&mut b, &img).out_text(), "20000\n");
    // Too large either way: no fallback, no warning.
    let long = format!("say '{}';\nconstant T = 1 + 1;\n", "y".repeat(17000));
    let img = front.compile_for_board("long.raku", &long, true).unwrap();
    let (_, err) = printed(&mut front);
    assert!(!err.contains("warning"), "{err}");
    assert!(img.len() > 16 * 1024);
    drop(b);
    sim.power_off();
}

/// Compile-time output appears here, once; a `BEGIN` in statement position
/// and code that defines globals run on the board; a used `BEGIN` value
/// is computed here.
#[test]
fn begin_and_globals_run_on_the_board() {
    let (mut front, sim, mut b) = board(Config::default());
    let src = "constant @X = do { note 'init'; (1, 2) };\n\
               BEGIN { note 'stmt' }\n\
               my @t = BEGIN (^4).map(* * 2);\n\
               constant C = do { our $q = 1; 2 };\n\
               say @X, ' ', @t, ' ', C, ' ', $q;\n";
    let img = front.compile_for_board("p.raku", src, true).unwrap();
    assert_eq!(printed(&mut front), (String::new(), String::from("init\n")));
    let notes = front.take_notes();
    assert_eq!(notes, ["constant C at run time: defines $q"]);
    let d = disasm(&img);
    // `@X` and the BEGIN's Seq are image data.
    assert!(d.contains("List(2)") && d.contains("Seq(4)"), "{d}");
    let out = exec(&mut b, &img);
    assert_eq!(out.out_text(), "(1 2) [0 2 4 6] 2 1\n");
    assert_eq!(out.err_text(), "stmt\n");
    drop(b);
    sim.power_off();
}

/// `Board::chip()` and `name()` answer for the board of `HELLO`; devices
/// are refused at compile time.
#[test]
fn compile_time_code_sees_the_target_board() {
    let (mut front, h) = hello_only("pico", "rp2040");
    front.set_board(&h);
    let img = front
        .compile_for_board(
            "p.raku",
            "use Board;\nconstant C = Board::chip() ~ '/' ~ Board::name();\nsay C;\n",
            false,
        )
        .unwrap();
    assert!(front.take_notes().is_empty());
    let d = disasm(&img);
    assert!(d.contains("\"rp2040/pico\""), "{d}");
    let e = front
        .compile_for_board(
            "p.raku",
            "use Board;\nconstant P = Pin.new(25, :out);\n",
            false,
        )
        .unwrap_err();
    assert!(e.contains("compile-time code cannot use pins"), "{e}");
    // A pin named as the board names it says the same (the M7 review: the
    // name was resolved first, against the compile VM's empty pin table).
    let e = front
        .compile_for_board(
            "p.raku",
            "use Board;\nconstant P = do { Pin.new('LED', :out); 1 };\n",
            false,
        )
        .unwrap_err();
    assert!(e.contains("compile-time code cannot use pins"), "{e}");
}

/// With another prelude on the board, nothing is evaluated here.
#[test]
fn a_prelude_mismatch_leaves_constants_to_the_board() {
    let (mut front, mut h) = hello_only("sim", "rp2350");
    h.prelude_crc ^= 1;
    front.set_board(&h);
    let img = front.compile_for_board("t.raku", TABLE, false).unwrap();
    assert_eq!(minor(&img), 2);
    assert_eq!(
        front.take_notes(),
        ["constant @W at run time: evaluator unavailable: the board's prelude is not this host's"]
    );
}

/// The tethered REPL: a constant naming an earlier line's sub runs on the
/// board (the computer never ran that line) and still works; one that
/// needs nothing of the session is computed here.
#[test]
fn repl_lines_see_the_prelude_not_earlier_lines() {
    let (mut front, sim, mut b) = board(Config::default());
    front.repl_reset();
    let step = |front: &mut FrontEnd, line: &str| match front.repl_feed(line) {
        ReplStep::Image(_, img) => {
            front.repl_loaded(&img);
            img
        }
        _ => panic!("{line}: no image"),
    };
    step(&mut front, "sub sq($x) { $x * $x }");
    step(&mut front, "constant Q = sq(4)");
    assert_eq!(
        front.take_notes(),
        ["constant Q at run time: uses &sq (from an earlier line)"]
    );
    let img = step(&mut front, "constant @T = (^8).map(* + 1)");
    assert!(front.take_notes().is_empty());
    assert!(disasm(&img).contains("List(8)"));
    // The same through the board.
    let input = "sub sq($x) { $x * $x }\nconstant Q = sq(4)\nsay Q + 1\nconstant @T = (^8).map(* + 1); say @T.sum\n";
    let mut out = Captured::default();
    let code = session::repl(&mut b, &mut front, &mut Cursor::new(input), &mut out, false).unwrap();
    assert_eq!(code, 0);
    assert_eq!(out.out_text(), "&sq\n16\n17\n36\n", "{}", out.err_text());
    drop(b);
    sim.power_off();
}
