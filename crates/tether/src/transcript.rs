//! REPL transcripts (`t/repl/*.txt`): one file is a session as the user
//! sees it, and every REPL must print it byte for byte for the same input
//! (ADR 0012): the host REPL (`microraku --repl-echo < input`), the board's
//! standalone REPL on its plain console, and the tethered REPL
//! (`microraku --board PORT --repl-echo`).
//!
//! # Format
//!
//! ```text
//! # What the transcript shows (header: `#` lines at the top).
//! # targets: host board tethered
//! > my $x = 41
//! 41
//! > sub f {
//! *   $x + 1 }
//! &f
//! ```
//!
//! After the header, the file is exactly the session's output, with line
//! ends as `\n`: each input line follows its prompt (`> `, or `* ` while
//! the input continues), and everything else is output (standard output
//! and standard error, interleaved as they were written). Control keys
//! are input lines of their own: `> ^C` and `> ^D` press Ctrl-C and
//! Ctrl-D at a prompt (the board echoes `^C`/`^D`), and a line `^C` with
//! no prompt presses Ctrl-C while the input before it runs. `targets`
//! lists where the transcript applies (default: `host board`); control
//! keys and colon commands are board-only. `console` is the plain console of
//! a tethered-only board (no compiler, ADR 0014 D3): its commands, and one
//! line of refusal for typed Raku. `# installed: NAME` (or
//! `none`) makes a board transcript depend on the board's installed
//! program (`:run`); a board with another one skips it. `# requires:`
//! names what the device must have (ADR 0014 D8; [`Device`]): `chip
//! rp2350` (or one of several: `chip rp2350|rp2040`), `gc-free N` (GC heap bytes free after boot), `max-depth N`
//! (the board compiler's nesting limit, matched exactly: the transcript
//! prints it), `led` (no value: the board has an `LED` pin); several may
//! share a line, comma-separated. A device that lacks one skips the
//! transcript with the reason.
//!
//! [`run_board`] drives a board's plain console: it starts a new session
//! (`:new`), sends one input line at a time and waits for the next prompt
//! (or, with `paste`, sends the whole input in one write, as a terminal
//! paste does), and returns the output in the transcript's form.
//! [`run_board_timed`] also returns how long each typed line took, from
//! its Enter to the next prompt (the board's compile and run time plus
//! the link's latency).

use std::time::{Duration, Instant};

use crate::transport::HostTransport;

/// The `KEY VALUE` pairs of a `# requires:` line (comma-separated).
pub fn parse_requires(line: &str) -> Vec<(String, String)> {
    line.split(',')
        .filter_map(|p| {
            let mut w = p.split_whitespace();
            let k = w.next()?;
            Some((String::from(k), w.collect::<Vec<_>>().join(" ")))
        })
        .collect()
}

/// What a device has, for `# requires:` tags (ADR 0014 D8). `None` is
/// unknown, and an unknown property meets every requirement (an older
/// firmware that does not report it runs everything, as before tags).
#[derive(Clone, Debug, Default)]
pub struct Device {
    /// The register map (`rp2350`, `rp2040`); the host and QEMU are
    /// `rp2350` (their simulated board).
    pub chip: Option<String>,
    /// GC heap bytes free after boot.
    pub gc_free: Option<u64>,
    /// The board compiler's `max_depth`.
    pub max_depth: Option<u32>,
    /// Whether the board has an `LED` pin (the host and the simulated
    /// boards do; `:info` does not say, so a board's is unknown and the
    /// transcripts tagged `led` are tagged by chip too).
    pub led: Option<bool>,
}

impl Device {
    /// Why the device does not meet `requires`, or `None`. An unknown key
    /// or a malformed number is a reason too (the tag is wrong).
    pub fn unmet(&self, requires: &[(String, String)]) -> Option<String> {
        for (k, v) in requires {
            match k.as_str() {
                "chip" => {
                    if let Some(c) = &self.chip {
                        if !v.split('|').any(|alt| alt == c) {
                            return Some(format!("needs chip {v}, this board is {c}"));
                        }
                    }
                }
                "gc-free" => {
                    let Ok(n) = v.parse::<u64>() else {
                        return Some(format!("bad requirement 'gc-free {v}'"));
                    };
                    if let Some(free) = self.gc_free {
                        if free < n {
                            return Some(format!("needs gc-free {n}, this board has {free}"));
                        }
                    }
                }
                "max-depth" => {
                    let Ok(n) = v.parse::<u32>() else {
                        return Some(format!("bad requirement 'max-depth {v}'"));
                    };
                    if let Some(d) = self.max_depth {
                        if d != n {
                            return Some(format!("needs max-depth {n}, this board has {d}"));
                        }
                    }
                }
                "led" => {
                    if !v.is_empty() {
                        return Some(format!("bad requirement 'led {v}'"));
                    }
                    if self.led == Some(false) {
                        return Some(String::from("needs led, this board has no LED pin"));
                    }
                }
                _ => return Some(format!("unknown requirement '{k} {v}'")),
            }
        }
        None
    }
}

/// One input step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    /// A line (sent with `\r`).
    Line(String),
    /// Ctrl-C at a prompt.
    CtrlCPrompt,
    /// Ctrl-C while the previous input runs.
    CtrlCJob,
    /// Ctrl-D at a prompt.
    CtrlD,
}

/// A parsed transcript.
#[derive(Clone, Debug)]
pub struct Transcript {
    /// Its file name.
    pub name: String,
    /// Where it applies (`host`, `board`, `tethered`, `console`).
    pub targets: Vec<String>,
    /// The installed program a board must have (`none`: no program), from
    /// `# installed:`; `None` when the transcript does not depend on it.
    pub installed: Option<String>,
    /// What the device must have, from `# requires:` (`(key, value)`).
    pub requires: Vec<(String, String)>,
    /// The expected session output (the file after its header).
    pub expected: String,
    /// The input.
    pub keys: Vec<Key>,
}

impl Transcript {
    /// Parses a transcript file's text.
    pub fn parse(name: &str, text: &str) -> Transcript {
        let mut targets: Vec<String> = vec![String::from("host"), String::from("board")];
        let mut installed = None;
        let mut requires = Vec::new();
        let mut body_start = 0;
        for line in text.split_inclusive('\n') {
            if !line.starts_with('#') {
                break;
            }
            if let Some(t) = line.strip_prefix("# targets:") {
                targets = t.split_whitespace().map(String::from).collect();
            }
            if let Some(t) = line.strip_prefix("# installed:") {
                installed = Some(String::from(t.trim()));
            }
            if let Some(t) = line.strip_prefix("# requires:") {
                requires.extend(parse_requires(t));
            }
            body_start += line.len();
        }
        let expected = String::from(&text[body_start..]);
        let mut keys = Vec::new();
        for line in expected.lines() {
            let k = if line == "> ^C" || line == "* ^C" {

                Key::CtrlCPrompt
            } else if line == "> ^D" {
                Key::CtrlD
            } else if line == "^C" {
                Key::CtrlCJob
            } else if let Some(l) = line.strip_prefix("> ").or_else(|| line.strip_prefix("* ")) {
                Key::Line(String::from(l))
            } else if line == ">" || line == "*" {
                Key::Line(String::new())
            } else {
                continue;
            };
            keys.push(k);
        }
        Transcript {
            name: String::from(name),
            targets,
            installed,
            requires,
            expected,
            keys,
        }
    }

    /// Why `dev` cannot run the transcript (a TAP skip reason: `needs
    /// max-depth 32, this board has 20`), or `None` when it can.
    pub fn unmet(&self, dev: &Device) -> Option<String> {
        dev.unmet(&self.requires)
    }

    /// True when the transcript applies to `target`.
    pub fn applies_to(&self, target: &str) -> bool {
        self.targets.iter().any(|t| t == target)
    }

    /// True when a board whose installed program is `installed` (`None`:
    /// no program) can run the transcript.
    pub fn fits_installed(&self, installed: Option<&str>) -> bool {
        match self.installed.as_deref() {
            None => true,
            Some("none") => installed.is_none(),
            Some(want) => installed == Some(want),
        }
    }

    /// The input as a piped standard input (lines only).
    pub fn stdin(&self) -> String {
        let mut s = String::new();
        for k in &self.keys {
            if let Key::Line(l) = k {
                s.push_str(l);
                s.push('\n');
            }
        }
        s
    }
}

/// Number of prompts in `text` (normalised): `> ` or `* ` at a line start.
fn prompts(text: &str) -> usize {
    let mut n = 0;
    let mut at_start = true;
    let b = text.as_bytes();
    for i in 0..b.len() {
        if at_start && (b[i] == b'>' || b[i] == b'*') && b.get(i + 1) == Some(&b' ') {
            n += 1;
        }
        at_start = b[i] == b'\n';
    }
    n
}

/// Board output as a transcript shows it: `\r\n` → `\n`.
pub fn normalise(raw: &[u8]) -> String {
    String::from_utf8_lossy(raw).replace("\r\n", "\n")
}

/// Reads until `done(text so far)` holds or `within` passes.
fn read_until<T: HostTransport + ?Sized>(
    t: &mut T,
    got: &mut Vec<u8>,
    within: Duration,
    done: &dyn Fn(&str) -> bool,
) -> Result<(), String> {
    let end = Instant::now() + within;
    loop {
        if done(&normalise(got)) {
            return Ok(());
        }
        if Instant::now() >= end {
            return Err(format!(
                "timed out; the board said: {:?}",
                normalise(got).chars().rev().take(300).collect::<String>().chars().rev().collect::<String>()
            ));
        }
        let mut buf = [0u8; 1024];
        let n = t
            .read(&mut buf, Duration::from_millis(20))
            .map_err(|e| format!("read: {e}"))?;
        got.extend_from_slice(&buf[..n]);
    }
}

/// Starts a new session on the board's plain console (Ctrl-C, then
/// `:new`) and waits for its prompt.
pub fn new_session<T: HostTransport + ?Sized>(t: &mut T, within: Duration) -> Result<(), String> {
    let mut got = Vec::new();
    t.write_all(b"\x03").map_err(|e| format!("write: {e}"))?;
    read_until(t, &mut got, within, &|s| s.ends_with("> "))?;
    // No need to drain what else the board says: the wait below ends only
    // at the new session's prompt. (A drain cost 0.1 s per transcript on
    // a USB tty, whose reads wait that long for data that never comes.)
    let mut got = Vec::new();
    t.write_all(b":new\r").map_err(|e| format!("write: {e}"))?;
    read_until(t, &mut got, within, &|s| s.ends_with("[new session]\n> "))
}

/// Sends `:info` at the board's prompt (which must be showing) and returns
/// its `key: value` lines as pairs. `:info` compiles nothing, so it leaves
/// the session and the REPL's statistics as they were.
pub fn board_info<T: HostTransport + ?Sized>(
    t: &mut T,
    within: Duration,
) -> Result<Vec<(String, String)>, String> {
    let mut got = Vec::new();
    t.write_all(b":info\r").map_err(|e| format!("write: {e}"))?;
    read_until(t, &mut got, within, &|s| s.ends_with("\n> "))?;
    let text = normalise(&got);
    // Only what follows the command's echo (not a late banner's
    // `installed: NAME (N bytes)`).
    let after = text.rfind(":info\n").map_or(&text[..], |i| &text[i + 6..]);
    Ok(after
        .lines()
        .filter_map(|l| {
            let (k, v) = l.split_once(": ")?;
            (!k.is_empty() && !k.contains(' ')).then(|| (String::from(k), String::from(v)))
        })
        .collect())
}

/// The device properties a board's `:info` reports, for `# requires:`:
/// `chip`, `heap-free-boot` and `repl-max-depth` (absent keys stay
/// unknown).
pub fn device_of(info: &[(String, String)]) -> Device {
    let get = |key: &str| info.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
    Device {
        chip: get("chip").map(String::from),
        gc_free: get("heap-free-boot").and_then(|v| v.parse().ok()),
        max_depth: get("repl-max-depth").and_then(|v| v.parse().ok()),
        led: None,
    }
}

/// The board's installed program, from [`board_info`] (`None`: none).
pub fn installed_program(info: &[(String, String)]) -> Option<String> {
    info.iter()
        .find(|(k, _)| k == "installed")
        .map(|(_, v)| v.clone())
        .filter(|v| v != "none")
}

/// Bytes a board keeps typed ahead while it compiles or runs an input
/// (`board_runtime::console::AHEAD_MAX`): of a paste longer than this, the
/// board runs the lines it read before the overflow and discards the rest
/// (by design; ADR 0012).
pub const PASTE_MAX: usize = 2048;

/// True when the transcript can be pasted in one write: no control keys,
/// and its input fits in the board's type-ahead.
pub fn pastable(tr: &Transcript) -> bool {
    tr.keys.iter().all(|k| matches!(k, Key::Line(_))) && tr.stdin().len() <= PASTE_MAX
}

/// Runs a transcript on a board's plain console (see the module docs);
/// returns the output in the transcript's form. `step` bounds each wait.
pub fn run_board<T: HostTransport + ?Sized>(
    t: &mut T,
    tr: &Transcript,
    paste: bool,
    step: Duration,
) -> Result<String, String> {
    run_board_timed(t, tr, paste, step).map(|(out, _)| out)
}

/// One typed line's latency: from the write of its Enter to its next
/// prompt.
#[derive(Clone, Debug)]
pub struct LineTime {
    /// The transcript's file name.
    pub transcript: String,
    /// The line as typed.
    pub line: String,
    /// The time.
    pub took: Duration,
}

/// [`run_board`], also timing every typed line that is not interrupted
/// and not refused for a board limit (none when pasted).
pub fn run_board_timed<T: HostTransport + ?Sized>(
    t: &mut T,
    tr: &Transcript,
    paste: bool,
    step: Duration,
) -> Result<(String, Vec<LineTime>), String> {
    let mut times = Vec::new();
    new_session(t, step)?;
    // The capture starts at the new session's prompt.
    let mut got: Vec<u8> = b"> ".to_vec();
    let send = |t: &mut T, k: &Key| -> Result<(), String> {
        let bytes: Vec<u8> = match k {
            Key::Line(l) => {
                let mut b = l.clone().into_bytes();
                b.push(b'\r');
                b
            }
            Key::CtrlCPrompt | Key::CtrlCJob => vec![3],
            Key::CtrlD => vec![4],
        };
        t.write_all(&bytes).map_err(|e| format!("write: {e}"))
    };
    if paste {
        let mut all = Vec::new();
        for k in &tr.keys {
            if let Key::Line(l) = k {
                all.extend_from_slice(l.as_bytes());
                all.push(b'\r');
            } else {
                return Err(String::from("a transcript with control keys cannot be pasted"));
            }
        }
        t.write_all(&all).map_err(|e| format!("write: {e}"))?;
        let want = tr.keys.len() + 1;
        read_until(t, &mut got, step * want as u32, &|s| prompts(s) >= want)?;
    } else {
        let mut want = 1;
        for (i, k) in tr.keys.iter().enumerate() {
            send(t, k)?;
            if tr.keys.get(i + 1) == Some(&Key::CtrlCJob) {
                // The input runs until the Ctrl-C: wait for its echo, and
                // a little for the job to get going.
                let echoed = prompts(&normalise(&got));
                read_until(t, &mut got, step, &|s| {
                    prompts(s) == echoed && s.ends_with('\n')
                })?;
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            want += 1;
            let t0 = Instant::now();
            let from = got.len();
            read_until(t, &mut got, step, &|s| prompts(s) >= want)?;
            // After a limit error the board holds its prompt back until the
            // link has been quiet for `PASTE_QUIET_US` (it discards the
            // rest of a paste): that wait is not the line's latency.
            let limit = String::from_utf8_lossy(&got[from..]).contains(" too long: ");
            if let (Key::Line(l), false) = (k, limit) {
                times.push(LineTime {
                    transcript: tr.name.clone(),
                    line: l.clone(),
                    took: t0.elapsed(),
                });
            }
        }
    }
    let mut out = normalise(&got);
    if out.ends_with("> ") {
        out.truncate(out.len() - 2);
    }
    Ok((out, times))
}

/// A short line diff for reports: the first differing line, with a little
/// context (`-` expected, `+` got).
pub fn diff(expected: &str, got: &str) -> String {
    let e: Vec<&str> = expected.split('\n').collect();
    let g: Vec<&str> = got.split('\n').collect();
    let first = e.iter().zip(&g).position(|(a, b)| a != b).unwrap_or(e.len().min(g.len()));
    let mut out = String::new();
    let from = first.saturating_sub(2);
    for l in &e[from..first.min(e.len())] {
        out.push_str("  ");
        out.push_str(l);
        out.push('\n');
    }
    for l in e.iter().skip(first).take(4) {
        out.push_str("- ");
        out.push_str(&format!("{l:?}"));
        out.push('\n');
    }
    for l in g.iter().skip(first).take(4) {
        out.push_str("+ ");
        out.push_str(&format!("{l:?}"));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn requirement_tags_select_by_device() {
        let t = Transcript::parse(
            "d.txt",
            "# targets: board\n# requires: chip rp2350, max-depth 20\n# requires: gc-free 1000\n> 1\n1\n",
        );
        assert_eq!(t.requires.len(), 3);
        let pico = Device {
            chip: Some("rp2040".into()),
            gc_free: Some(80_000),
            max_depth: Some(20),
            led: Some(true),
        };
        assert_eq!(
            t.unmet(&pico).as_deref(),
            Some("needs chip rp2350, this board is rp2040")
        );
        let pico2 = Device {
            chip: Some("rp2350".into()),
            gc_free: Some(265_000),
            max_depth: Some(32),
            led: Some(true),
        };
        assert_eq!(
            t.unmet(&pico2).as_deref(),
            Some("needs max-depth 20, this board has 32")
        );
        let small = Device {
            chip: None,
            gc_free: Some(999),
            max_depth: Some(20),
            led: None,
        };
        assert_eq!(
            t.unmet(&small).as_deref(),
            Some("needs gc-free 1000, this board has 999")
        );
        // Unknown properties meet everything; a bad tag never does.
        assert_eq!(t.unmet(&Device::default()), None);
        let bad = Transcript::parse("b.txt", "# requires: colour red\n> 1\n1\n");
        assert!(bad.unmet(&Device::default()).unwrap().starts_with("unknown requirement"));
        // One of several chips (the Picos, whose LED is GPIO 25).
        let either = Transcript::parse("e.txt", "# requires: chip rp2350|rp2040\n> 1\n1\n");
        assert_eq!(either.unmet(&pico), None);
        assert_eq!(either.unmet(&pico2), None);
        let c6 = Device {
            chip: Some("esp32c6".into()),
            ..Device::default()
        };
        assert_eq!(
            either.unmet(&c6).as_deref(),
            Some("needs chip rp2350|rp2040, this board is esp32c6")
        );
        // `led`: a key alone; only a board known to have no LED pin (the
        // Nesso N1) lacks it.
        let led = Transcript::parse("l.txt", "# requires: chip rp2040, led\n> 1\n1\n");
        assert_eq!(led.unmet(&pico), None);
        assert_eq!(led.unmet(&Device::default()), None);
        let no_led = Device {
            chip: Some("rp2040".into()),
            led: Some(false),
            ..Device::default()
        };
        assert_eq!(led.unmet(&no_led).as_deref(), Some("needs led, this board has no LED pin"));
        let bad = Transcript::parse("m.txt", "# requires: led 25\n> 1\n1\n");
        assert_eq!(bad.unmet(&pico).as_deref(), Some("bad requirement 'led 25'"));
    }

    #[test]
    fn parses_header_keys_and_body() {
        let t = Transcript::parse(
            "x.txt",
            "# A test.\n# targets: board\n> say 1\n1\n> sub f {\n*   2 }\n&f\n> ^C\n> loop {}\n^C\nInterrupted\n> ^D\n[new session]\n",
        );
        assert_eq!(t.targets, ["board"]);
        assert!(t.expected.starts_with("> say 1\n"));
        assert_eq!(
            t.keys,
            [
                Key::Line("say 1".into()),
                Key::Line("sub f {".into()),
                Key::Line("  2 }".into()),
                Key::CtrlCPrompt,
                Key::Line("loop {}".into()),
                Key::CtrlCJob,
                Key::CtrlD,
            ]
        );
        assert_eq!(t.stdin(), "say 1\nsub f {\n  2 }\nloop {}\n");
        assert_eq!(prompts(&t.expected), 6);
        let d = Transcript::parse("y.txt", "# no targets\n> 1\n1\n");
        assert!(d.applies_to("host") && d.applies_to("board") && !d.applies_to("tethered"));
        assert!(d.installed.is_none() && d.fits_installed(None) && d.fits_installed(Some("a")));
    }

    #[test]
    fn installed_header_selects_boards() {
        let none = Transcript::parse("n.txt", "# installed: none\n# targets: board\n> :run\n");
        assert!(none.fits_installed(None) && !none.fits_installed(Some("blink.raku")));
        let blink = Transcript::parse("b.txt", "# installed: blink.raku\n> :run\n");
        assert!(blink.fits_installed(Some("blink.raku")));
        assert!(!blink.fits_installed(None) && !blink.fits_installed(Some("other.raku")));
        let info = [
            (String::from("board"), String::from("pico2")),
            (String::from("installed"), String::from("none")),
        ];
        assert_eq!(installed_program(&info), None);
        let info = [(String::from("installed"), String::from("blink.raku"))];
        assert_eq!(installed_program(&info).as_deref(), Some("blink.raku"));
    }
}
