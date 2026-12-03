//! `microraku --board`: the CLI against the real board runtime on a
//! simulated board listening on a TCP or Unix socket (as QEMU's
//! `-serial tcp` would). Every program of `t/qemu`, `t/spec` and
//! `examples` that needs no event script must print exactly what it prints
//! on the host, and exit with the same status.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use board_runtime::sim::{self, SimBoard, SimTransport, SocketServer};
use board_runtime::Config;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn bin() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_microraku"));
    c.env_remove("MICRORAKU_GC_STRESS");
    c.env_remove("MICRORAKU_PRELUDE_DIR");
    c.env_remove("MICRORAKU_RUST_HEAP_LIMIT");
    c.current_dir(root());
    c
}

fn run(args: &[&str]) -> Output {
    bin().args(args).output().expect("run microraku")
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// A simulated board on a TCP port; returns it and `tcp:127.0.0.1:PORT`.
fn tcp_board() -> (SimBoard, String) {
    let front = tether::FrontEnd::new().unwrap();
    let server = SocketServer::tcp("127.0.0.1:0").unwrap();
    let port = server.local_port().unwrap();
    let flash = sim::flash_with_prelude(Some(&front.prelude_blob()));
    let b = SimBoard::spawn(flash, SimTransport::Socket(server), Config::default());
    (b, format!("tcp:127.0.0.1:{port}"))
}

/// Programs that run on a board without host-only arguments.
fn programs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    for dir in ["t/qemu", "t/spec", "examples"] {
        let mut files: Vec<PathBuf> = std::fs::read_dir(root().join(dir))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "raku"))
            .filter(|p| !p.with_extension("events").exists())
            .filter(|p| {
                !std::fs::read_to_string(p)
                    .unwrap()
                    .contains("# microraku-args:")
            })
            .collect();
        files.sort();
        v.extend(files);
    }
    v
}

#[test]
fn every_program_prints_on_the_board_what_it_prints_on_the_host() {
    let (sim, port) = tcp_board();
    let mut failures = Vec::new();
    let progs = programs();
    assert!(progs.len() > 40, "found the programs");
    for p in &progs {
        let rel = p
            .strip_prefix(root())
            .unwrap_or(p)
            .to_string_lossy()
            .into_owned();
        let rel = rel.trim_start_matches("../").to_string();
        let host = run(&[p.to_str().unwrap()]);
        let board = run(&["--board", &port, p.to_str().unwrap()]);
        if host.stdout != board.stdout || host.status.code() != board.status.code() {
            failures.push(format!(
                "{rel}: exit host {:?} board {:?}\n--- host stdout\n{}\n--- board stdout\n{}\n--- board stderr\n{}",
                host.status.code(),
                board.status.code(),
                text(&host.stdout),
                text(&board.stdout),
                text(&board.stderr)
            ));
        }
    }
    sim.power_off();
    assert!(
        failures.is_empty(),
        "{} of {} differ:\n{}",
        failures.len(),
        progs.len(),
        failures.join("\n")
    );
}

#[test]
fn install_info_uninstall_and_errors() {
    let (sim, port) = tcp_board();
    let o = run(&["--board", &port, "--install", "examples/blink.raku"]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    assert!(
        text(&o.stderr).contains("installed blink.raku"),
        "{}",
        text(&o.stderr)
    );
    let o = run(&["--board", &port, "--info"]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let info = text(&o.stdout);
    assert!(
        info.contains("installed ") && info.contains("blink.raku"),
        "{info}"
    );
    assert!(info.contains("board ") && info.contains("sim"), "{info}");
    let o = run(&["--board", &port, "--uninstall"]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let o = run(&["--board", &port, "--info"]);
    assert!(text(&o.stdout).contains("none"), "{}", text(&o.stdout));
    // -e works too; compile errors never reach the board.
    let o = run(&["--board", &port, "-e", "say 6 * 7"]);
    assert_eq!(text(&o.stdout), "42\n");
    let o = run(&["--board", &port, "-e", "say ("]);
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o.stderr).contains("SORRY"), "{}", text(&o.stderr));
    // Host-only options are refused with a reason.
    let o = run(&[
        "--board",
        &port,
        "--events",
        "x.events",
        "examples/blink.raku",
    ]);
    assert_eq!(o.status.code(), Some(2));
    assert!(text(&o.stderr).contains("--events is not supported with --board"));
    let o = run(&["--install", "examples/blink.raku"]);
    assert_eq!(o.status.code(), Some(2));
    sim.power_off();
    // Nobody listening.
    let o = run(&["--board", "tcp:127.0.0.1:1", "-e", "say 1"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(
        text(&o.stderr).contains("cannot connect"),
        "{}",
        text(&o.stderr)
    );
    let o = run(&["--board", "/dev/no-such-board", "-e", "say 1"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(
        text(&o.stderr).contains("does not exist"),
        "{}",
        text(&o.stderr)
    );
}

#[test]
fn tethered_repl_over_a_unix_socket() {
    let front = tether::FrontEnd::new().unwrap();
    let dir = std::env::temp_dir().join(format!("microraku-board-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("board.sock");
    let _ = std::fs::remove_file(&path);
    let server = SocketServer::unix(&path).unwrap();
    let flash = sim::flash_with_prelude(Some(&front.prelude_blob()));
    let sim = SimBoard::spawn(flash, SimTransport::Socket(server), Config::default());
    let input = "my @xs = 1, 2, 3;\nsub sq($n) {\n  $n * $n\n}\n@xs.map(&sq).sum\nsay 'ok';\n";
    let port = format!("unix:{}", path.display());
    let mut child = bin()
        .args(["--board", &port])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let o = child.wait_with_output().unwrap();
    // The host REPL prints the same for the same input.
    let mut host = bin()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    host.stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let h = host.wait_with_output().unwrap();
    assert_eq!(
        text(&o.stdout),
        text(&h.stdout),
        "stderr: {}",
        text(&o.stderr)
    );
    assert!(o.status.success());
    sim.power_off();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prelude_blob_matches_what_the_board_expects() {
    let out = std::env::temp_dir().join(format!("microraku-prelude-{}.mrpl", std::process::id()));
    let o = run(&["--compile-prelude", "--blob", "-o", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let blob = std::fs::read(&out).unwrap();
    let front = tether::FrontEnd::new().unwrap();
    assert_eq!(blob, front.prelude_blob());
    let p = port_common::prelude::PreludeBlob::parse(&blob).unwrap();
    assert_eq!(p.build_id, front.build_id());
    // The blob's images are the plain `--compile-prelude` bundle.
    let bundle =
        std::env::temp_dir().join(format!("microraku-prelude-{}.mrbc", std::process::id()));
    let o = run(&["--compile-prelude", "-o", bundle.to_str().unwrap()]);
    assert!(o.status.success());
    let plain = std::fs::read(&bundle).unwrap();
    let joined: Vec<u8> = p.images().flat_map(|i| i.unwrap().to_vec()).collect();
    assert_eq!(joined, plain);
    let _ = std::fs::remove_file(out);
    let _ = std::fs::remove_file(bundle);
}

/// The blob's name table (ADR 0014 D3) covers every name the prelude
/// defines, at the slots the board's VM gives them: after the prelude a
/// board's VM holds no global name in RAM, and its names are those of a VM
/// that copied them all.
#[test]
fn prelude_name_table_covers_the_prelude() {
    use vm_core::{NameTable, Vm, VmConfig};
    let blob = tether::FrontEnd::new().unwrap().prelude_blob();
    let blob: &'static [u8] = Box::leak(blob.into_boxed_slice());
    let p = port_common::prelude::PreludeBlob::parse(blob).unwrap();
    let table = NameTable::from_bytes(p.names().expect("a name table")).unwrap();
    assert!(table.len() > 50, "{}", table.len());
    let boot = |tables: bool| {
        let mut vm = Vm::new(VmConfig {
            builtin_names: tables.then_some(builtins::NAMES),
            ..VmConfig::default()
        });
        builtins::install(&mut vm);
        if tables {
            assert!(vm.add_name_table(table));
        }
        for img in p.images() {
            vm.load_image(img.unwrap())
                .ok()
                .expect("prelude image loads");
        }
        vm
    };
    let (flash, ram) = (boot(true), boot(false));
    assert_eq!(flash.ram_global_names(), 0);
    let names: Vec<(&str, Option<usize>)> = flash
        .global_names()
        .map(|n| (n, flash.global_slot(n)))
        .collect();
    let want: Vec<(&str, Option<usize>)> = ram
        .global_names()
        .map(|n| (n, ram.global_slot(n)))
        .collect();
    assert_eq!(names, want);
    assert!(ram.ram_global_names() > 300);
}
