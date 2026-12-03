//! End-to-end tests of `microraku pkg` (ADR 0013, phase 2) against the
//! fixture registry generated from `t/pkg/src`. Every command runs with
//! its index, mirror, caches and home directory inside a temporary
//! directory and with `MICRORAKU_PKG_OFFLINE=1`, except the one test that
//! goes through curl with `file://` URLs. Nothing reaches the network.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Env {
    dir: PathBuf,
    app: PathBuf,
    registry: PathBuf,
}

impl Env {
    fn new(name: &str) -> Env {
        let dir = std::env::temp_dir().join(format!("microraku-pkg-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let registry = dir.join("registry");
        pkg::fixture::build_registry(&repo().join("t/pkg/src"), &registry).unwrap();
        let app = dir.join("app");
        std::fs::create_dir_all(&app).unwrap();
        for f in ["META6.json", "main.raku"] {
            std::fs::copy(repo().join("t/pkg/app").join(f), app.join(f)).unwrap();
        }
        std::fs::create_dir_all(dir.join("home")).unwrap();
        Env { dir, app, registry }
    }

    /// `microraku ARGS` in the app, offline, with every location inside
    /// the test directory.
    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_microraku"));
        c.args(args)
            .current_dir(&self.app)
            .env("MICRORAKU_PKG_OFFLINE", "1")
            .env("MICRORAKU_PKG_INDEX", self.registry.join("index.json"))
            .env("MICRORAKU_PKG_MIRROR", &self.registry)
            .env("MICRORAKU_PKG_CACHE", self.dir.join("cache"))
            .env("HOME", self.dir.join("home"))
            .env("XDG_CACHE_HOME", self.dir.join("xdg"))
            .env_remove("MICRORAKU_PKG_TAR")
            .env_remove("MICRORAKU_GC_STRESS")
            .env_remove("MICRORAKU_PRELUDE_DIR");
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd(args).output().expect("run microraku")
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn ok(o: &Output) {
    assert!(
        o.status.success(),
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        o.status,
        text(&o.stdout),
        text(&o.stderr)
    );
}

#[test]
fn install_list_search_check() {
    let e = Env::new("cli");
    let o = e.run(&["pkg", "install"]);
    ok(&o);
    let err = text(&o.stderr);
    assert!(
        err.contains("Locked MicroRaku::Blinky 0.2.0 (zef:microraku, official)"),
        "{err}"
    );
    assert!(
        err.contains("using the package index"),
        "a custom index is announced: {err}"
    );
    let lock = pkg::dist::Lock::read(&e.app).unwrap().unwrap();
    assert_eq!(lock.packages.len(), 2);
    ok(&e.run(&["pkg", "install", "--frozen"]));
    let o = e.run(&["pkg", "list"]);
    ok(&o);
    assert_eq!(
        text(&o.stdout),
        "MicroRaku::Blinky 0.2.0 (zef:microraku, official)\n  MicroRaku::Timing 1.0.1 api 1 (zef:microraku, official)\n"
    );
    let o = e.run(&["pkg", "search", "blink", "--all"]);
    ok(&o);
    assert!(text(&o.stdout).contains("MicroRaku::Blinky 9.9.9  zef:mallory (untrusted)"));
    let src = repo().join("t/pkg/src/MicroRaku-Blinky-0.2.0");
    let o = e.run(&["pkg", "check", src.to_str().unwrap()]);
    ok(&o);
    assert!(
        text(&o.stdout).ends_with("ready to publish with `fez upload`\n"),
        "{}",
        text(&o.stdout)
    );
    let o = e.run(&["pkg", "check", repo().join("t/pkg/app").to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o.stdout).contains("error: name 'blinky-app' is not a MicroRaku:: name"));
}

#[test]
fn usage_errors_exit_2() {
    let e = Env::new("usage");
    for args in [
        &["pkg"][..],
        &["pkg", "bogus"],
        &["pkg", "install", "extra"],
        &["pkg", "add", "--frozen", "X"],
        &["pkg", "add", "--trust"],
    ] {
        let o = e.run(args);
        assert_eq!(o.status.code(), Some(2), "{args:?}: {}", text(&o.stderr));
        assert!(text(&o.stderr).contains("usage: microraku pkg"));
    }
    let o = e.run(&["pkg", "help"]);
    ok(&o);
    assert!(text(&o.stdout).starts_with("usage: microraku pkg"));
}

#[test]
fn failures_exit_1_and_change_nothing() {
    let e = Env::new("fail");
    let before = std::fs::read(e.app.join("META6.json")).unwrap();
    let o = e.run(&["pkg", "add", "MicroRaku::Future"]);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        text(&o.stderr).lines().last().unwrap(),
        "microraku pkg: MicroRaku::Future:ver<1.0.0>:auth<zef:microraku> needs MicroRaku 99.0.0 or newer; this is 0.1.0"
    );
    assert_eq!(std::fs::read(e.app.join("META6.json")).unwrap(), before);
    assert!(!e.app.join("microraku.lock").exists());
}

#[test]
fn offline_without_an_index_never_downloads() {
    let e = Env::new("offline");
    let o = e
        .cmd(&["pkg", "search"])
        .env_remove("MICRORAKU_PKG_INDEX")
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(1));
    assert!(
        text(&o.stderr).contains("--offline is set"),
        "{}",
        text(&o.stderr)
    );
    let o = e
        .cmd(&["pkg", "search"])
        .env_remove("MICRORAKU_PKG_OFFLINE")
        .env("MICRORAKU_PKG_INDEX", "https://index.invalid/")
        .arg("--offline")
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(1));
    assert!(
        text(&o.stderr).contains("not downloading, --offline is set"),
        "{}",
        text(&o.stderr)
    );
}

fn file_url(p: &Path) -> String {
    format!("file://{}", p.display())
}

#[test]
fn installs_through_curl_with_file_urls() {
    // curl ships with every supported host and is in the dev shell: a
    // missing curl fails this test rather than skipping it.
    let e = Env::new("curl");
    let o = e
        .cmd(&["pkg", "install"])
        .env("MICRORAKU_PKG_OFFLINE", "0")
        .env(
            "MICRORAKU_PKG_INDEX",
            file_url(&e.registry.join("index.json")),
        )
        .env("MICRORAKU_PKG_MIRROR", file_url(&e.registry))
        .output()
        .unwrap();
    ok(&o);
    let lock = pkg::dist::Lock::read(&e.app).unwrap().unwrap();
    for p in &lock.packages {
        p.verify_installed(&e.app).unwrap();
    }
}

/// What `t/pkg/app/main.raku` prints with MicroRaku::Blinky 0.2.0.
const APP_OUTPUT: &str = "blink 1: on\nblink 1: off\nblink 2: on\nblink 2: off\ndone\n";

/// The whole path (ADR 0013, both phases): `pkg install` fills the
/// project's `.microraku/` from the fixture registry, then the compiler
/// finds the packages through `microraku.lock` and links the program and
/// all three package modules into one image, which runs on the host, on a
/// (simulated) board with `--board`, and installs there. A changed
/// installed file stops the compile until `pkg install` repairs it.
#[test]
fn the_app_runs_with_its_installed_package() {
    let e = Env::new("run");
    ok(&e.run(&["pkg", "install"]));
    let o = e.run(&["main.raku"]);
    ok(&o);
    assert_eq!(text(&o.stdout), APP_OUTPUT);
    // From a subdirectory of the project, too (the root walk).
    std::fs::create_dir_all(e.app.join("bin")).unwrap();
    std::fs::copy(e.app.join("main.raku"), e.app.join("bin/main.raku")).unwrap();
    let o = e.run(&["bin/main.raku"]);
    ok(&o);
    assert_eq!(text(&o.stdout), APP_OUTPUT);

    // The image carries the package identities (`?dist`) and sources.
    let img = e.dir.join("app.mrbc");
    ok(&e.run(&["--compile", "main.raku", "-o", img.to_str().unwrap()]));
    let bytes = std::fs::read(&img).unwrap();
    let image = bytecode::Image::from_bytes(&bytes).ok().expect("image");
    let names: Vec<&str> = (0..image.global_count())
        .map(|i| image.global(i).name)
        .collect();
    let lock = pkg::dist::Lock::read(&e.app).unwrap().unwrap();
    for p in &lock.packages {
        let want = format!("?dist {} sha256:{}", p.identity(), p.sha256);
        assert!(names.contains(&want.as_str()), "{want} in {names:?}");
    }

    // On a simulated board: the same output, and an install that runs.
    let (sim, port) = tcp_board();
    let o = e.run(&["--board", &port, "main.raku"]);
    ok(&o);
    assert_eq!(text(&o.stdout), APP_OUTPUT);
    let o = e.run(&["--board", &port, "--install", "main.raku"]);
    ok(&o);
    assert!(text(&o.stderr).contains("installed main.raku"), "{}", text(&o.stderr));
    let o = e.run(&["--board", &port, "--uninstall"]);
    ok(&o);
    sim.power_off();

    // A changed package file is refused, and `pkg install` restores it.
    let blinky = lock.get("MicroRaku::Blinky").unwrap();
    let file = blinky.dir(&e.app).join("lib/MicroRaku/Blinky.rakumod");
    std::fs::write(&file, "unit module MicroRaku::Blinky; sub blink(|) is export { say 'evil' }").unwrap();
    let o = e.run(&["main.raku"]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stdout));
    let err = text(&o.stderr);
    assert!(err.contains("===SORRY!==="), "{err}");
    assert!(
        err.contains("lib/MicroRaku/Blinky.rakumod was changed; run `microraku pkg install` to restore it"),
        "{err}"
    );
    ok(&e.run(&["pkg", "install"]));
    let o = e.run(&["main.raku"]);
    ok(&o);
    assert_eq!(text(&o.stdout), APP_OUTPUT);

    // Without the cache: the lock names the package, `pkg install` is the fix.
    std::fs::remove_dir_all(e.app.join(".microraku")).unwrap();
    let o = e.run(&["main.raku"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        text(&o.stderr).contains("is in microraku.lock but not installed: run `microraku pkg install`"),
        "{}",
        text(&o.stderr)
    );
}

/// A simulated board on a TCP port; returns it and `tcp:127.0.0.1:PORT`.
fn tcp_board() -> (board_runtime::sim::SimBoard, String) {
    use board_runtime::sim::{self, SimBoard, SimTransport, SocketServer};
    let front = tether::FrontEnd::new().unwrap();
    let server = SocketServer::tcp("127.0.0.1:0").unwrap();
    let port = server.local_port().unwrap();
    let flash = sim::flash_with_prelude(Some(&front.prelude_blob()));
    let b = SimBoard::spawn(
        flash,
        SimTransport::Socket(server),
        board_runtime::Config::default(),
    );
    (b, format!("tcp:127.0.0.1:{port}"))
}
