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
//! `MICRORAKU_REPL_SHOW=1` prints what each REPL printed (to write a new
//! transcript).

use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use board_runtime::sim::{self, HostEnd, SimBoard, SimTransport};
use board_runtime::Config;
use tether::transcript::{diff, run_board, Key, Transcript};
use tether::{session, FrontEnd, HostTransport, LinkConfig, Output};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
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
    for t in transcripts("host") {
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
    let (b, h) = sim::loopback();
    let flash = sim::flash_with_prelude(Some(&front.prelude_blob()));
    (
        SimBoard::spawn(flash, SimTransport::Loop(b), Config::default()),
        h,
    )
}

#[test]
fn board_repl_prints_the_transcripts_typed_and_pasted() {
    let front = FrontEnd::new().expect("front end");
    let (sim, h) = board(&front);
    let mut t = Loop(h);
    let mut failures = Vec::new();
    // The simulated board has no installed program.
    for tr in transcripts("board").into_iter().filter(|t| t.fits_installed(None)) {
        let step = Duration::from_secs(20);
        match run_board(&mut t, &tr, false, step) {
            Ok(got) => failures.extend(check("board (typed)", &tr, &got)),
            Err(m) => failures.push(format!("board (typed) {}: {m}", tr.name)),
        }
        if tether::transcript::pastable(&tr) {
            match run_board(&mut t, &tr, true, step) {
                Ok(got) => failures.extend(check("board (pasted)", &tr, &got)),
                Err(m) => failures.push(format!("board (pasted) {}: {m}", tr.name)),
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
        for t in transcripts("tethered") {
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
