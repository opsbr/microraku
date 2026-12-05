//! The shared REPL transcripts (`t/repl/*.txt`, format in
//! `tether::transcript`): every REPL prints the same session for the same
//! input (ADR 0012).
//!
//! * host: `microraku --repl-echo < input`;
//! * board: the board runtime's standalone REPL on its plain console, in
//!   the host simulator (the same runtime the firmwares run), typed line by
//!   line and, for transcripts without control keys, pasted in one write;
//! * tethered: `microraku --board` against the simulator (compiled here,
//!   run there).
//!
//! `# requires:` tags (ADR 0014 D8) select by device: the host and the
//! simulator are an RP2350's register map, the host compiles 48 levels
//! deep, the simulated board as the Pico 2 (32) and, in a second run of
//! the board transcripts, as the Pico (20: the `-d20` transcripts).
//!
//! `MICRORAKU_REPL_SHOW=1` prints what each REPL printed (to write a new
//! transcript).

use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use board_runtime::sim::{self, HostEnd, SimBoard, SimTransport};
use board_runtime::Config;
use tether::transcript::{diff, run_board, Device, Key, Transcript};
use tether::{session, FrontEnd, HostTransport, LinkConfig, Output};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A device for the requirement tags: the simulated RP2350 register map
/// with its `LED` pin, compiling `max_depth` levels deep.
fn device(max_depth: u32) -> Device {
    Device {
        chip: Some(String::from("rp2350")),
        gc_free: None,
        max_depth: Some(max_depth),
        led: Some(true),
    }
}

/// The transcripts for `target` that `dev` meets the requirements of.
fn transcripts_for(target: &str, dev: &Device) -> Vec<Transcript> {
    transcripts(target)
        .into_iter()
        .filter(|t| t.unmet(dev).is_none())
        .collect()
}

fn transcripts(target: &str) -> Vec<Transcript> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(root().join("t/repl"))
        .expect("t/repl")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "txt"))
        .collect();
    files.sort();
    let all: Vec<Transcript> = files
        .iter()
        .map(|p| {
            let text = std::fs::read_to_string(p).expect("read transcript");
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            Transcript::parse(&name, &text)
        })
        .collect();
    assert!(all.len() >= 8, "only {} transcripts", all.len());
    for t in &all {
        // An empty file would pass everywhere and check nothing (keys.txt
        // once was one).
        assert!(!t.keys.is_empty(), "{}: no input", t.name);
    }
    all.into_iter().filter(|t| t.applies_to(target)).collect()
}

/// Compares; returns a failure report.
fn check(what: &str, t: &Transcript, got: &str) -> Option<String> {
    if std::env::var_os("MICRORAKU_REPL_SHOW").is_some() {
        eprintln!("==== {what} {}\n{got}====", t.name);
    }
    (got != t.expected).then(|| format!("{what} {}:\n{}", t.name, diff(&t.expected, got)))
}

fn assert_all(failures: Vec<String>) {
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[test]
fn host_repl_prints_the_transcripts() {
    let exe = env!("CARGO_BIN_EXE_microraku");
    let mut failures = Vec::new();
    for t in transcripts_for("host", &device(48)) {
        assert!(
            t.keys.iter().all(|k| matches!(k, Key::Line(_))),
            "{}: control keys are board-only",
            t.name
        );
        // stdout and stderr into one file, in the order they were written.
        let path = std::env::temp_dir().join(format!(
            "microraku-repl-{}-{}.out",
            std::process::id(),
            t.name
        ));
        let file = std::fs::File::create(&path).unwrap();
        let mut child = Command::new(exe)
            .arg("--repl-echo")
            .current_dir(root())
            .stdin(Stdio::piped())
            .stdout(file.try_clone().unwrap())
            .stderr(file)
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(t.stdin().as_bytes())
            .unwrap();
        child.wait().unwrap();
        let got = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        failures.extend(check("host", &t, &got));
    }
    assert_all(failures);
}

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

fn board(front: &FrontEnd) -> (SimBoard, HostEnd) {
    board_with(front, Config::default())
}

fn board_with(front: &FrontEnd, config: Config) -> (SimBoard, HostEnd) {
    let (b, h) = sim::loopback();
    let flash = sim::flash_with_prelude(Some(&front.prelude_blob()));
    (SimBoard::spawn(flash, SimTransport::Loop(b), config), h)
}

#[test]
fn board_repl_prints_the_transcripts_typed_and_pasted() {
    board_transcripts(Config::default(), "board");
}

/// The board transcripts on a simulated board with the Pico's REPL and
/// image limits (`rp2_logic::boards::PICO`: `max_depth` 20, a 40 KiB REPL
/// reserve, 16 KiB RAM images; ADR 0014 D3): the `-d20` variants instead
/// of the transcripts written for `max_depth` 32.
#[test]
fn board_repl_with_the_picos_limits_prints_the_transcripts() {
    board_transcripts(config_of(&rp2_logic::boards::PICO.run), "pico");
}

/// The simulator's settings for a board's REPL and image limits.
fn config_of(run: &port_common::board::RunTime) -> Config {
    Config {
        max_ram_image: run.images.max_ram_image as usize,
        repl_budget: run.images.repl_budget as usize,
        install_headroom: run.images.install_headroom as usize,
        max_depth: run.repl.max_depth,
        stack_margin: run.repl.stack_margin as usize,
        eval_stack: run.repl.eval_stack as usize,
        repl_heap_reserve: run.repl.heap_reserve as usize,
        ..Config::default()
    }
}

/// ADR 0018 D12 (tier 0, M9a criterion 3): the board transcripts on a
/// simulated board with every ESP board's REPL and image limits
/// (`esp_logic::boards`: 16 KiB RAM images, `max_depth` 32, the 40 KiB
/// REPL reserve), once per distinct set of limits. Only the limits are the
/// ESP boards': the simulated board's pins, chip and heap stay
/// `hal-fake`'s (a Pico 2's), so this does not show which transcripts an
/// ESP board runs; those that open pins by number are tagged `# requires:
/// chip rp2350|rp2040` and skipped on ESP boards (`t/repl/board.txt`,
/// `run-blink.txt`).
#[test]
fn board_repl_with_each_esp_boards_limits_prints_the_transcripts() {
    let mut done: Vec<(Vec<u32>, Vec<&str>)> = Vec::new();
    for b in esp_logic::boards::BOARDS.iter() {
        let (r, i) = (&b.run.repl, &b.run.images);
        let key = vec![
            r.max_depth,
            r.stack_margin,
            r.eval_stack,
            r.heap_reserve,
            i.max_ram_image,
            i.repl_budget,
            i.install_headroom,
        ];
        match done.iter_mut().find(|(k, _)| *k == key) {
            Some((_, names)) => names.push(b.name),
            None => done.push((key, vec![b.name])),
        }
    }
    for (_, names) in &done {
        let b = esp_logic::boards::by_name(names[0]).expect("board");
        board_transcripts(config_of(&b.run), &names.join("/"));
    }
}

fn board_transcripts(config: Config, what: &str) {
    let front = FrontEnd::new().expect("front end");
    let dev = device(config.max_depth);
    let (sim, h) = board_with(&front, config);
    let mut t = Loop(h);
    let mut failures = Vec::new();
    let typed = format!("{what} (typed)");
    let pasted = format!("{what} (pasted)");
    // The simulated board has no installed program.
    for tr in transcripts_for("board", &dev)
        .into_iter()
        .filter(|t| t.fits_installed(None))
    {
        let step = Duration::from_secs(20);
        match run_board(&mut t, &tr, false, step) {
            Ok(got) => failures.extend(check(&typed, &tr, &got)),
            Err(m) => failures.push(format!("{typed} {}: {m}", tr.name)),
        }
        if tether::transcript::pastable(&tr) {
            match run_board(&mut t, &tr, true, step) {
                Ok(got) => failures.extend(check(&pasted, &tr, &got)),
                Err(m) => failures.push(format!("{pasted} {}: {m}", tr.name)),
            }
        }
    }
    sim.power_off();
    assert_all(failures);
}

/// Both streams into one buffer, as a terminal shows them.
#[derive(Default)]
struct Merged(Vec<u8>);

impl Output for Merged {
    fn stdout(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }
    fn stderr(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }
}

#[test]
fn tethered_repl_prints_the_transcripts() {
    // `use lib` is relative to the current directory: the transcripts are
    // written for the repository root, where the host REPL runs them.
    std::env::set_current_dir(root()).expect("cd to the repository root");
    let mut front = FrontEnd::new().expect("front end");
    let (sim, h) = board(&front);
    let config = LinkConfig {
        timeout: Duration::from_secs(3),
        retries: 10,
    };
    let mut failures = Vec::new();
    {
        let mut b = tether::Board::connect(Loop(h), &front, config).expect("connect");
        for t in transcripts_for("tethered", &device(48)) {
            let mut out = Merged::default();
            let mut input = Cursor::new(t.stdin().into_bytes());
            let code = session::repl_with(&mut b, &mut front, &mut input, &mut out, false, true)
                .expect("tethered REPL");
            assert_eq!(code, 0, "{}", t.name);
            let got = String::from_utf8_lossy(&out.0).into_owned();
            failures.extend(check("tethered", &t, &got));
        }
        let _ = b.bye();
    }
    sim.power_off();
    assert_all(failures);
}
