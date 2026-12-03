//! The `pkg` commands against the generated fixture registry
//! (`t/pkg/src`), through the library with the real transport in offline
//! mode (local paths only: no curl, no network).

use std::path::{Path, PathBuf};

use dist::Lock;
use pkg::commands::{self, AddOptions, Ctx, SearchOptions, UpdateOptions};
use pkg::fetch::Transport;
use pkg::fixture::{build_registry, Built};
use pkg::json::{self, Value};
use pkg::settings::Settings;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct World {
    dir: PathBuf,
    app: PathBuf,
    settings: Settings,
    built: Vec<Built>,
}

struct Run {
    ok: Result<(), String>,
    out: String,
    err: String,
}

impl World {
    fn new(name: &str) -> World {
        let dir = std::env::temp_dir().join(format!("pkg-cmd-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let reg = dir.join("registry");
        let built = build_registry(&repo().join("t/pkg/src"), &reg).unwrap();
        let app = dir.join("app");
        std::fs::create_dir_all(&app).unwrap();
        // A `.git` stops the project-root walk at the app.
        std::fs::write(app.join(".git"), "").unwrap();
        let mut settings = Settings::for_tests(&dir);
        settings.index = Some(reg.join("index.json").to_string_lossy().into_owned());
        settings.mirror = reg.to_string_lossy().into_owned();
        World {
            dir,
            app,
            settings,
            built,
        }
    }

    fn run(&self, f: impl FnOnce(&mut Ctx) -> Result<(), String>) -> Run {
        let fetcher = Transport::new(true);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut ctx = Ctx {
            settings: &self.settings,
            fetcher: &fetcher,
            cwd: self.app.clone(),
            out: &mut out,
            err: &mut err,
        };
        let ok = f(&mut ctx);
        Run {
            ok,
            out: String::from_utf8(out).unwrap(),
            err: String::from_utf8(err).unwrap(),
        }
    }

    fn add(&self, specs: &[&str], trust: &[&str]) -> Run {
        let specs: Vec<String> = specs.iter().map(|s| s.to_string()).collect();
        let opts = AddOptions {
            trust: trust.iter().map(|s| s.to_string()).collect(),
            ..AddOptions::default()
        };
        self.run(|c| commands::add(c, &specs, &opts))
    }

    fn lock(&self) -> Lock {
        Lock::read(&self.app).unwrap().expect("a lock")
    }

    fn manifest(&self) -> Value {
        json::parse(&std::fs::read_to_string(self.app.join("META6.json")).unwrap()).unwrap()
    }

    fn identities(&self) -> Vec<String> {
        self.lock().packages.iter().map(|p| p.identity()).collect()
    }

    fn tarball(&self, source: &str) -> PathBuf {
        let b = self.built.iter().find(|b| b.source == source).unwrap();
        b.path
            .split('/')
            .fold(self.dir.join("registry"), |p, c| p.join(c))
    }

    /// Rewrites the index, keeping the entries `keep` accepts.
    fn filter_index(&self, keep: impl Fn(&Value) -> bool) {
        let path = PathBuf::from(self.settings.index.as_ref().unwrap());
        let v = json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let kept: Vec<Value> = v
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| keep(e))
            .cloned()
            .collect();
        std::fs::write(&path, json::to_compact(&Value::Array(kept))).unwrap();
    }
}

impl Drop for World {
    fn drop(&mut self) {
        pkg::extract::remove_tree(&self.dir);
    }
}

fn dist_of(e: &Value) -> &str {
    e.get("dist").and_then(Value::as_str).unwrap_or("")
}

const BLINKY: &str = "MicroRaku::Blinky:ver<0.2.0>:auth<zef:microraku>";
const TIMING: &str = "MicroRaku::Timing:ver<1.0.1>:auth<zef:microraku>:api<1>";

#[test]
fn add_creates_a_project_resolves_and_installs() {
    let w = World::new("add");
    let r = w.add(&["MicroRaku::Blinky"], &[]);
    r.ok.unwrap();
    assert!(r.err.contains("Created"), "{}", r.err);
    assert_eq!(w.identities(), [BLINKY, TIMING]);
    let lock = w.lock();
    assert_eq!(lock.packages[0].depends, [TIMING]);
    let m = w.manifest();
    assert_eq!(
        json::to_compact(m.get("depends").unwrap()),
        r#"["MicroRaku::Blinky:ver<0.2.0+>:auth<zef:microraku>"]"#
    );
    assert_eq!(m.get("name").and_then(Value::as_str), Some("app"));
    for p in &lock.packages {
        p.verify_installed(&w.app).unwrap();
        let b = w
            .built
            .iter()
            .find(|b| b.identity == p.identity().replace(":api<1>", ""))
            .unwrap();
        assert_eq!(p.sha256, b.sha256);
        assert_eq!(p.sha1, b.sha1);
    }
    // The module files are where the compiler looks for them.
    let (t, path) = lock.find_module("MicroRaku::Timing::Ticks").unwrap();
    assert!(t.dir(&w.app).join(path).is_file());
    assert_eq!(
        std::fs::read_to_string(w.app.join(".microraku/.gitignore")).unwrap(),
        "*\n"
    );
    assert!(w.app.join(".microraku/CACHEDIR.TAG").is_file());
    // The lock is canonical text.
    assert_eq!(
        std::fs::read_to_string(w.app.join("microraku.lock")).unwrap(),
        lock.to_text()
    );
    // Adding with explicit adverbs keeps them.
    let r = w.add(&["MicroRaku::Timing::Ticks:ver<1.0+>"], &[]);
    r.ok.unwrap();
    let deps = json::to_compact(w.manifest().get("depends").unwrap());
    assert!(
        deps.contains("\"MicroRaku::Timing::Ticks:ver<1.0+>\""),
        "{deps}"
    );
    assert_eq!(w.identities(), [BLINKY, TIMING]);
}

#[test]
fn install_from_the_lock_alone() {
    let w = World::new("install");
    w.add(&["MicroRaku::Blinky"], &[]).ok.unwrap();
    std::fs::remove_dir_all(w.app.join(".microraku")).unwrap();
    // The index is not needed with a good lock.
    let mut w2 = World::new("install2");
    std::fs::copy(w.app.join("META6.json"), w2.app.join("META6.json")).unwrap();
    std::fs::copy(w.app.join("microraku.lock"), w2.app.join("microraku.lock")).unwrap();
    w2.settings.index = Some("/nonexistent/index.json".into());
    let r = w2.run(|c| commands::install(c, true));
    r.ok.unwrap();
    assert!(r.err.contains("2 installed now"), "{}", r.err);
    for p in &w2.lock().packages {
        p.verify_installed(&w2.app).unwrap();
    }
    // A damaged file is restored.
    let lp = w2.lock().packages[0].clone();
    std::fs::write(
        lp.dir(&w2.app).join("lib/MicroRaku/Blinky.rakumod"),
        "say 'pwned'",
    )
    .unwrap();
    assert!(lp.verify_installed(&w2.app).is_err());
    w2.run(|c| commands::install(c, true)).ok.unwrap();
    lp.verify_installed(&w2.app).unwrap();
}

#[test]
fn frozen_install_needs_a_current_lock() {
    let w = World::new("frozen");
    std::fs::copy(
        repo().join("t/pkg/app/META6.json"),
        w.app.join("META6.json"),
    )
    .unwrap();
    let r = w.run(|c| commands::install(c, true));
    assert!(r.ok.unwrap_err().contains("--frozen"));
    assert!(!w.app.join("microraku.lock").exists());
    w.run(|c| commands::install(c, false)).ok.unwrap();
    assert_eq!(w.identities(), [BLINKY, TIMING]);
    // Change depends: the lock is stale.
    let text = std::fs::read_to_string(w.app.join("META6.json"))
        .unwrap()
        .replace("0.2+", "0.3+");
    std::fs::write(w.app.join("META6.json"), text).unwrap();
    let e = w.run(|c| commands::install(c, true)).ok.unwrap_err();
    assert!(
        e.contains("out of date") && e.contains("MicroRaku::Blinky:ver<0.3+>"),
        "{e}"
    );
}

#[test]
fn a_tampered_lock_or_tarball_is_refused() {
    let w = World::new("tamper");
    w.add(&["MicroRaku::Blinky"], &[]).ok.unwrap();
    let good = std::fs::read_to_string(w.app.join("microraku.lock")).unwrap();
    std::fs::remove_dir_all(w.app.join(".microraku")).unwrap();

    // Another sha256 in the lock: the download does not match it.
    let lock = w.lock();
    let bad = good.replace(&lock.packages[0].sha256, &"0".repeat(64));
    std::fs::write(w.app.join("microraku.lock"), &bad).unwrap();
    let e = w.run(|c| commands::install(c, false)).ok.unwrap_err();
    assert!(e.contains("does not match microraku.lock"), "{e}");
    assert_eq!(
        std::fs::read_to_string(w.app.join("microraku.lock")).unwrap(),
        bad
    );

    // An auth the project does not trust, edited into the lock.
    let evil = good
        .replace("auth = \"zef:microraku\"", "auth = \"zef:mallory\"")
        .replace("auth<zef:microraku>", "auth<zef:mallory>");
    std::fs::write(w.app.join("microraku.lock"), &evil).unwrap();
    let e = w.run(|c| commands::install(c, false)).ok.unwrap_err();
    assert!(e.contains("does not trust zef:mallory"), "{e}");

    // A tarball changed on the mirror: its content address no longer fits.
    std::fs::write(w.app.join("microraku.lock"), &good).unwrap();
    let tgz = w.tarball("MicroRaku-Timing-1.0.1");
    let mut bytes = std::fs::read(&tgz).unwrap();
    let n = bytes.len();
    bytes[n / 2] ^= 1;
    std::fs::write(&tgz, &bytes).unwrap();
    let e = w.run(|c| commands::install(c, false)).ok.unwrap_err();
    assert!(e.contains("does not match its content address"), "{e}");

    // A tarball gone from the mirror.
    std::fs::remove_file(&tgz).unwrap();
    let e = w.run(|c| commands::install(c, false)).ok.unwrap_err();
    assert!(e.contains("removed from the registry"), "{e}");
}

#[test]
fn locked_versions_stay_until_update() {
    let w = World::new("update");
    w.filter_index(|e| dist_of(e) != "MicroRaku::Blinky:ver<0.2.0>:auth<zef:microraku>");
    w.add(&["MicroRaku::Blinky"], &[]).ok.unwrap();
    assert_eq!(
        w.identities()[0],
        "MicroRaku::Blinky:ver<0.1.0>:auth<zef:microraku>"
    );
    let deps = json::to_compact(w.manifest().get("depends").unwrap());
    assert_eq!(
        deps,
        r#"["MicroRaku::Blinky:ver<0.1.0+>:auth<zef:microraku>"]"#
    );
    // 0.2.0 is published.
    build_registry(&repo().join("t/pkg/src"), &w.dir.join("registry")).unwrap();
    w.run(|c| commands::install(c, false)).ok.unwrap();
    assert_eq!(
        w.identities()[0],
        "MicroRaku::Blinky:ver<0.1.0>:auth<zef:microraku>"
    );
    let before = std::fs::read_to_string(w.app.join("microraku.lock")).unwrap();
    let r = w.run(|c| {
        commands::update(
            c,
            &[],
            &UpdateOptions {
                dry_run: true,
                ..UpdateOptions::default()
            },
        )
    });
    r.ok.unwrap();
    assert_eq!(r.out, "MicroRaku::Blinky 0.1.0 -> 0.2.0 (zef:microraku)\n");
    assert_eq!(
        std::fs::read_to_string(w.app.join("microraku.lock")).unwrap(),
        before
    );
    let r =
        w.run(|c| commands::update(c, &["MicroRaku::Blinky".into()], &UpdateOptions::default()));
    r.ok.unwrap();
    assert!(
        r.err.contains("Updated MicroRaku::Blinky 0.1.0 -> 0.2.0"),
        "{}",
        r.err
    );
    assert_eq!(w.identities(), [BLINKY, TIMING]);
    let e = w
        .run(|c| commands::update(c, &["MicroRaku::Nope".into()], &UpdateOptions::default()))
        .ok
        .unwrap_err();
    assert!(e.contains("not in microraku.lock"), "{e}");
}

#[test]
fn trust_is_needed_for_other_auths() {
    let w = World::new("trust");
    w.filter_index(|e| {
        !dist_of(e).starts_with("MicroRaku::Blinky:") || dist_of(e).contains("mallory")
    });
    let r = w.add(&["MicroRaku::Blinky"], &[]);
    let e = r.ok.unwrap_err();
    assert!(e.contains("no trusted distribution matches (zef:mallory has 9.9.9; trusted: zef:microraku); rerun with --trust zef:mallory"), "{e}");
    // A failed add changes nothing (it created no META6.json either).
    assert!(!w.app.join("META6.json").exists() && !w.app.join("microraku.lock").exists());
    assert!(e.contains("(required by pkg add)"), "{e}");
    assert!(!w.app.join(".microraku").exists(), "a failed first add leaves no cache");
    w.add(&["MicroRaku::Blinky"], &["zef:mallory"]).ok.unwrap();
    assert_eq!(
        w.identities(),
        ["MicroRaku::Blinky:ver<9.9.9>:auth<zef:mallory>"]
    );
    let m = w.manifest();
    assert_eq!(
        json::to_compact(m.get("microraku").unwrap().get("trust").unwrap()),
        r#"["zef:mallory"]"#
    );
    let r = w.run(commands::list);
    assert_eq!(r.out, "MicroRaku::Blinky 9.9.9 (zef:mallory, trusted)\n");
}

#[test]
fn a_newer_microraku_is_needed() {
    let w = World::new("future");
    let e = w.add(&["MicroRaku::Future"], &[]).ok.unwrap_err();
    assert_eq!(e, "MicroRaku::Future:ver<1.0.0>:auth<zef:microraku> needs MicroRaku 99.0.0 or newer; this is 0.1.0");
}

#[test]
fn duplicate_tarballs_are_skipped() {
    let w = World::new("dups");
    // Publish Blinky 0.2.0 a second time with another tarball.
    let path = PathBuf::from(w.settings.index.as_ref().unwrap());
    let v = json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let mut items = v.as_array().unwrap().to_vec();
    let mut dup = items
        .iter()
        .find(|e| dist_of(e) == "MicroRaku::Blinky:ver<0.2.0>:auth<zef:microraku>")
        .unwrap()
        .clone();
    dup.set(
        "path",
        json::string("M/IC/MICRORAKU_BLINKY/ffffffffffffffffffffffffffffffffffffffff.tar.gz"),
    );
    items.push(dup);
    std::fs::write(&path, json::to_compact(&Value::Array(items))).unwrap();
    let r = w.add(&["MicroRaku::Blinky"], &[]);
    r.ok.unwrap();
    assert!(r.err.contains("2 different tarballs"), "{}", r.err);
    assert_eq!(
        w.identities()[0],
        "MicroRaku::Blinky:ver<0.1.0>:auth<zef:microraku>"
    );
    let r = w.run(|c| {
        commands::search(
            c,
            Some("blinky"),
            &SearchOptions {
                all: false,
                verbose: true,
            },
        )
    });
    assert!(r.out.contains("not installable: MicroRaku::Blinky:ver<0.2.0>:auth<zef:microraku>: the registry lists 2 different tarballs"), "{}", r.out);
}

#[test]
fn remove_list_and_prune() {
    let w = World::new("remove");
    w.add(&["MicroRaku::Blinky"], &[]).ok.unwrap();
    let r = w.run(commands::list);
    assert_eq!(
        r.out,
        "MicroRaku::Blinky 0.2.0 (zef:microraku, official)\n  MicroRaku::Timing 1.0.1 api 1 (zef:microraku, official)\n"
    );
    let dirs: Vec<PathBuf> = w.lock().packages.iter().map(|p| p.dir(&w.app)).collect();
    w.run(|c| commands::remove(c, &["MicroRaku::Blinky".into()]))
        .ok
        .unwrap();
    assert_eq!(w.identities(), Vec::<String>::new());
    assert_eq!(json::to_compact(w.manifest().get("depends").unwrap()), "[]");
    assert!(
        dirs.iter().all(|d| d.is_dir()),
        "remove keeps the files until prune"
    );
    let e = w
        .run(|c| commands::remove(c, &["MicroRaku::Blinky".into()]))
        .ok
        .unwrap_err();
    assert!(e.contains("not in META6.json depends"), "{e}");
    w.run(commands::prune).ok.unwrap();
    assert!(dirs.iter().all(|d| !d.exists()));
}

#[test]
fn search_filters_by_trust_and_term() {
    let w = World::new("search");
    let r = w.run(|c| commands::search(c, None, &SearchOptions::default()));
    r.ok.unwrap();
    assert_eq!(
        r.out,
        "MicroRaku::Blinky 0.2.0  zef:microraku (official)  Blink patterns for an LED (a fixture package for the tests)\n\
         MicroRaku::Future 1.0.0  zef:microraku (official)  Needs a MicroRaku from the future (a fixture package)\n\
         MicroRaku::Timing 1.0.1  zef:microraku (official)  Pauses and tick conversions (a fixture package for the tests)\n"
    );
    assert!(r.err.contains("1 more from untrusted auths"), "{}", r.err);
    let r = w.run(|c| {
        commands::search(
            c,
            Some("LED"),
            &SearchOptions {
                all: true,
                verbose: false,
            },
        )
    });
    assert!(
        r.out
            .contains("MicroRaku::Blinky 9.9.9  zef:mallory (untrusted)"),
        "{}",
        r.out
    );
    assert!(!r.out.contains("Timing"));
    let r = w.run(|c| commands::search(c, Some("time"), &SearchOptions::default()));
    assert!(
        r.out.starts_with("MicroRaku::Timing 1.0.1"),
        "tags match: {}",
        r.out
    );
    let r = w.run(|c| {
        commands::search(
            c,
            None,
            &SearchOptions {
                all: false,
                verbose: true,
            },
        )
    });
    for want in [
        "not installable: MicroRaku::Vee:ver<v0.0.1>:auth<zef:microraku> (zef:microraku): invalid version",
        "not installable: MicroRaku::Marrow:ver<0.0.2>:auth<zef:microraku> (zef:microraku): provides path '/lib/MicroRaku/Marrow.rakumod' is absolute",
        "not installable: MicroRaku::Json:ver<1.0.0>:auth<zef:microraku> (zef:microraku): MicroRaku::Json depends on JSON::Fast, which is not a MicroRaku distribution",
    ] {
        assert!(r.out.contains(want), "missing {want} in\n{}", r.out);
    }
    assert!(!r.out.contains("Plain") && !r.out.contains("Browser"));
}

#[test]
fn add_flags_and_errors() {
    let w = World::new("flags");
    let opts = AddOptions {
        ver: Some("1.0+".into()),
        auth: Some("zef:microraku".into()),
        ..AddOptions::default()
    };
    w.run(|c| commands::add(c, &["MicroRaku::Timing".into()], &opts))
        .ok
        .unwrap();
    let deps = json::to_compact(w.manifest().get("depends").unwrap());
    assert_eq!(
        deps,
        r#"["MicroRaku::Timing:ver<1.0+>:auth<zef:microraku>"]"#
    );
    let e = w.add(&["Test"], &[]).ok.unwrap_err();
    assert!(e.contains("built into MicroRaku"), "{e}");
    let e = w.add(&["JSON::Fast"], &[]).ok.unwrap_err();
    assert!(e.contains("not a MicroRaku distribution"), "{e}");
    let e = w.add(&["MicroRaku::Nope"], &[]).ok.unwrap_err();
    assert!(
        e.contains("no MicroRaku distribution is or provides MicroRaku::Nope"),
        "{e}"
    );
    let e = w.add(&["MicroRaku::Timing:ver<1.*>"], &[]).ok.unwrap_err();
    assert!(e.contains("has a '*' part"), "{e}");
}

/// A cloned project may commit `.microraku` or its subdirectories as
/// symbolic links: no command may follow them (they would make `pkg`
/// delete or write files outside the project).
#[cfg(unix)]
#[test]
fn committed_symlinks_in_the_cache_are_refused() {
    use std::os::unix::fs::symlink;
    let w = World::new("symlinks");
    w.add(&["MicroRaku::Blinky"], &[]).ok.unwrap();
    let lock = std::fs::read(w.app.join("microraku.lock")).unwrap();
    let manifest = std::fs::read(w.app.join("META6.json")).unwrap();
    let victim = w.dir.join("victim");
    let precious = |v: &Path| {
        for sub in ["tmp/keep", "dists/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"] {
            std::fs::create_dir_all(v.join(sub)).unwrap();
            std::fs::write(v.join(sub).join("precious.txt"), "important").unwrap();
        }
        std::fs::write(v.join("precious.txt"), "important").unwrap();
    };
    let untouched = |v: &Path| {
        let mut names: Vec<String> = Vec::new();
        let mut stack = vec![v.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                names.push(e.path().strip_prefix(v).unwrap().display().to_string());
                if e.path().is_dir() {
                    stack.push(e.path());
                }
            }
        }
        names.sort();
        names
    };
    for (link, target) in [
        (".microraku", "../victim"),
        (".microraku/tmp", "../../victim"),
        (".microraku/dists", "../../victim"),
        (".microraku/.gitignore", "../../victim/precious.txt"),
        (".microraku/.lock", "../../victim/new.txt"),
    ] {
        let _ = std::fs::remove_dir_all(&victim);
        precious(&victim);
        let before = untouched(&victim);
        pkg::extract::remove_tree(&w.app.join(".microraku"));
        if link != ".microraku" {
            std::fs::create_dir(w.app.join(".microraku")).unwrap();
        }
        symlink(target, w.app.join(link)).unwrap();
        for cmd in ["install", "prune", "add", "update"] {
            if link == ".microraku/.gitignore" && (cmd == "add" || cmd == "update") {
                continue;
            }
            let r = w.run(|c| match cmd {
                "install" => commands::install(c, false),
                "prune" => commands::prune(c),
                "add" => commands::add(c, &["MicroRaku::Timing".into()], &AddOptions::default()),
                _ => commands::update(c, &[], &UpdateOptions::default()),
            });
            // A linked .gitignore is left alone (pkg only creates it).
            if link != ".microraku/.gitignore" {
                let e = r.ok.expect_err(&format!("{cmd} with {link} -> {target}"));
                assert!(e.contains(link.rsplit('/').next().unwrap()), "{cmd} {link}: {e}");
            }
            assert_eq!(untouched(&victim), before, "{cmd} with {link} changed the target");
            assert_eq!(
                std::fs::read_to_string(victim.join("precious.txt")).unwrap(),
                "important"
            );
            assert_eq!(std::fs::read(w.app.join("microraku.lock")).unwrap(), lock);
            assert_eq!(std::fs::read(w.app.join("META6.json")).unwrap(), manifest);
        }
    }
    // A real directory works again, and clean_tmp leaves foreign names.
    pkg::extract::remove_tree(&w.app.join(".microraku"));
    std::fs::create_dir_all(w.app.join(".microraku/tmp/keep")).unwrap();
    w.run(|c| commands::install(c, false)).ok.unwrap();
    assert!(w.app.join(".microraku/tmp/keep").is_dir());
}

/// Registry text never reaches the terminal with its control characters.
#[test]
fn search_output_has_no_terminal_controls() {
    let w = World::new("esc");
    let path = PathBuf::from(w.settings.index.as_ref().unwrap());
    let text = std::fs::read_to_string(&path).unwrap().replace(
        "Blink patterns for an LED",
        "nice \\u001b]52;c;cm0gLXJmIH4K\\u0007\\u001b[2K\\rfake line\\u001b[8m\\u202e",
    );
    std::fs::write(&path, text).unwrap();
    let r = w.run(|c| {
        commands::search(
            c,
            None,
            &SearchOptions {
                all: true,
                verbose: true,
            },
        )
    });
    r.ok.unwrap();
    assert!(r.out.contains("nice ?]52;c;"), "{}", r.out);
    for s in [&r.out, &r.err] {
        assert!(
            !s.chars().any(|c| (c.is_control() && c != '\n') || c == '\u{202e}'),
            "{s:?}"
        );
    }
}
