//! Extraction safety against hostile tarballs (ADR 0013, "Fetching and
//! extracting"), with the real `tar` (and `bsdtar` too when it is on
//! PATH). Each archive is built in the test; nothing touches the network.

use std::path::{Path, PathBuf};
use std::time::Duration;

use dist::sha::sha1_hex;
use dist::Version;
use pkg::deps::Dep;
use pkg::extract::{install_tarball, verify_tarball, Expect};
use pkg::fixture::{gzip_stored, tar, TarEntry};
use pkg::settings::{Limits, Settings};

const META: &str = r#"{"name":"MicroRaku::T","version":"1.0.0","auth":"zef:microraku","provides":{"MicroRaku::T":"lib/MicroRaku/T.rakumod"},"depends":["Board"],"microraku":{"min-version":"0.1.0"}}"#;
const MODULE: &[u8] = b"unit module MicroRaku::T;\nsub t is export { 42 }\n";

struct Case {
    dir: PathBuf,
}

impl Case {
    fn new(name: &str) -> Case {
        let dir = std::env::temp_dir().join(format!("pkg-extract-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("cache")).unwrap();
        Case { dir }
    }

    fn cache(&self) -> PathBuf {
        self.dir.join("cache")
    }

    /// Verifies and installs `tgz` with `tar_prog` and `limits`.
    fn install_with(&self, tgz: &[u8], tar_prog: &str, limits: Limits) -> Result<PathBuf, String> {
        let file = self.dir.join("x.tar.gz");
        std::fs::write(&file, tgz).unwrap();
        let mut settings = Settings::for_tests(&self.dir);
        settings.tar = tar_prog.into();
        settings.limits = limits;
        let sha256 = verify_tarball(&file, &sha1_hex(tgz), None, &settings.limits)?;
        let v = Version::parse("1.0.0").unwrap();
        let min = Version::parse("0.1.0").unwrap();
        let provides = vec![(
            "MicroRaku::T".to_string(),
            "lib/MicroRaku/T.rakumod".to_string(),
        )];
        let deps = |d: &[Dep]| {
            if d == [Dep::Builtin("Board".into())] {
                Ok(())
            } else {
                Err("depends differ".to_string())
            }
        };
        let expect = Expect {
            name: "MicroRaku::T",
            version: &v,
            auth: "zef:microraku",
            api: None,
            min_version: &min,
            provides: &provides,
            depends: &deps,
        };
        let r = install_tarball(&file, &self.cache(), &sha256, &expect, &settings);
        // Whatever happened, nothing is left in tmp/.
        let left: Vec<_> = std::fs::read_dir(self.cache().join("tmp"))
            .map(|rd| rd.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        assert!(left.is_empty(), "left behind: {left:?}");
        r
    }

    fn install(&self, entries: &[TarEntry]) -> Result<PathBuf, String> {
        self.install_with(&gzip_stored(&tar(entries), None), "tar", Limits::default())
    }

    /// Asserts an error containing `want`, and that nothing was stored or
    /// written outside the case directory.
    fn refused(&self, r: Result<PathBuf, String>, want: &str) {
        let e = r.expect_err(want);
        assert!(e.contains(want), "want '{want}', got '{e}'");
        let dists = self.cache().join("dists");
        assert!(!dists.exists() || std::fs::read_dir(&dists).unwrap().next().is_none());
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        pkg::extract::remove_tree(&self.dir);
    }
}

fn good(prefix: &str) -> Vec<TarEntry> {
    vec![
        TarEntry::file(&format!("{prefix}META6.json"), META.as_bytes()),
        TarEntry::file(&format!("{prefix}lib/MicroRaku/T.rakumod"), MODULE),
        TarEntry::file(&format!("{prefix}bin/evil.sh"), b"#!/bin/sh\nrm -rf /\n"),
        TarEntry::file(&format!("{prefix}t/01.t"), b"use Test;"),
    ]
}

fn tars() -> Vec<&'static str> {
    let mut v = vec!["tar"];
    let has_bsdtar = std::process::Command::new("bsdtar")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if has_bsdtar {
        v.push("bsdtar");
    }
    v
}

#[test]
fn stores_only_meta_and_provides_for_every_layout() {
    for prog in tars() {
        for prefix in ["dist/", "MicroRaku-T-1.0.0/", ""] {
            let c = Case::new(&format!("good-{prog}-{}", prefix.len()));
            let tgz = gzip_stored(&tar(&good(prefix)), None);
            let dir = c.install_with(&tgz, prog, Limits::default()).unwrap();
            let mut files = Vec::new();
            walk(&dir, "", &mut files);
            files.sort();
            assert_eq!(
                files,
                [".microraku-files", "META6.json", "lib/MicroRaku/T.rakumod"],
                "{prog} {prefix}"
            );
            assert_eq!(
                std::fs::read(dir.join("lib/MicroRaku/T.rakumod")).unwrap(),
                MODULE
            );
            assert!(dir.ends_with(dist::sha::sha256_hex(&tgz)));
            dist::lock::verify_files(
                &dir,
                &[("MicroRaku::T".into(), "lib/MicroRaku/T.rakumod".into())],
            )
            .unwrap();
            // Installing again keeps the existing directory.
            assert_eq!(c.install_with(&tgz, prog, Limits::default()).unwrap(), dir);
        }
    }
}

fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let r = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        if e.file_type().unwrap().is_dir() {
            walk(&e.path(), &r, out);
        } else {
            out.push(r);
        }
    }
}

#[test]
fn refuses_dot_dot_and_absolute_names() {
    let c = Case::new("dotdot");
    let mut e = good("dist/");
    e.push(TarEntry::file("dist/../../escaped.txt", b"x"));
    c.refused(c.install(&e), "'..'");
    assert!(
        !c.dir.join("escaped.txt").exists()
            && !c.dir.parent().unwrap().join("escaped.txt").exists()
    );
    let c = Case::new("absolute");
    let target = c.dir.join("abs.txt");
    let mut e = good("dist/");
    e.push(TarEntry::file(&target.to_string_lossy(), b"x"));
    c.refused(c.install(&e), "absolute name");
    assert!(!target.exists());
}

#[test]
fn refuses_links_and_special_files() {
    for prog in tars() {
        let c = Case::new(&format!("symlink-out-{prog}"));
        let mut e = good("dist/");
        e[1] = TarEntry::symlink("dist/lib/MicroRaku/T.rakumod", "/etc/passwd");
        c.refused(
            c.install_with(&gzip_stored(&tar(&e), None), prog, Limits::default()),
            "symbolic link",
        );

        let c = Case::new(&format!("symlink-in-{prog}"));
        let mut e = good("dist/");
        e.push(TarEntry::symlink(
            "dist/lib/Alias.rakumod",
            "MicroRaku/T.rakumod",
        ));
        c.refused(
            c.install_with(&gzip_stored(&tar(&e), None), prog, Limits::default()),
            "symbolic link",
        );

        let c = Case::new(&format!("symlink-dir-{prog}"));
        let e = vec![
            TarEntry::file("dist/META6.json", META.as_bytes()),
            TarEntry::file("dist/real/MicroRaku/T.rakumod", MODULE),
            TarEntry::symlink("dist/lib", "real"),
        ];
        c.refused(
            c.install_with(&gzip_stored(&tar(&e), None), prog, Limits::default()),
            "symbolic link",
        );

        // A link, then a file written through it.
        let c = Case::new(&format!("through-link-{prog}"));
        let outside = c.dir.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let e = vec![
            TarEntry::symlink("dist/out", &outside.to_string_lossy()),
            TarEntry::file("dist/out/pwned", b"x"),
            TarEntry::file("dist/META6.json", META.as_bytes()),
        ];
        let _ = c
            .install_with(&gzip_stored(&tar(&e), None), prog, Limits::default())
            .expect_err("through a link");
        assert!(
            !outside.join("pwned").exists(),
            "{prog} wrote through a symlink"
        );

        let c = Case::new(&format!("hardlink-{prog}"));
        let mut e = good("dist/");
        e.push(TarEntry::hardlink(
            "dist/lib/Copy.rakumod",
            "dist/lib/MicroRaku/T.rakumod",
        ));
        c.refused(
            c.install_with(&gzip_stored(&tar(&e), None), prog, Limits::default()),
            "hard link",
        );

        #[cfg(unix)]
        {
            let c = Case::new(&format!("fifo-{prog}"));
            let mut e = good("dist/");
            e.push(TarEntry::fifo("dist/pipe"));
            c.refused(
                c.install_with(&gzip_stored(&tar(&e), None), prog, Limits::default()),
                "special file",
            );
        }
    }
}

#[test]
fn refuses_bombs_and_big_archives() {
    let small = || Limits {
        max_unpacked: 256 * 1024,
        ..Limits::default()
    };
    let mut e = good("dist/");
    e.push(TarEntry::file("dist/zeros", &vec![0u8; 512 * 1024]));
    // An honest ISIZE over the limit: refused before tar runs.
    let c = Case::new("isize");
    c.refused(
        c.install_with(&gzip_stored(&tar(&e), None), "tar", small()),
        "unpacks to",
    );
    // A lying ISIZE: caught while (or after) unpacking.
    let c = Case::new("liar");
    // (gzip itself may notice the wrong length first.)
    let err = c
        .install_with(&gzip_stored(&tar(&e), Some(100)), "tar", small())
        .unwrap_err();
    assert!(
        err.contains("more than 262144 bytes") || err.contains("tar cannot unpack"),
        "{err}"
    );
    // Too many entries.
    let c = Case::new("entries");
    let mut many = good("dist/");
    for i in 0..30 {
        many.push(TarEntry::file(&format!("dist/f{i}"), b""));
    }
    let few = Limits {
        max_entries: 20,
        ..Limits::default()
    };
    c.refused(
        c.install_with(&gzip_stored(&tar(&many), None), "tar", few),
        "more than 20 entries",
    );
    // A name longer than the limit (a pax record).
    let c = Case::new("longname");
    let mut long = good("dist/");
    long.push(TarEntry::file(&format!("dist/{}", "n".repeat(1100)), b""));
    c.refused(c.install(&long), "longer than 1024");
    // A big tarball.
    let c = Case::new("tarball");
    let tiny = Limits {
        max_tarball: 1000,
        ..Limits::default()
    };
    c.refused(
        c.install_with(&gzip_stored(&tar(&good("dist/")), None), "tar", tiny),
        "larger than 1000",
    );
    // A big module.
    let c = Case::new("bigfile");
    let mut big = good("dist/");
    big[1] = TarEntry::file("dist/lib/MicroRaku/T.rakumod", &vec![b'#'; 1024 * 1024 + 1]);
    c.refused(c.install(&big), "larger than 1048576");
}

#[test]
fn refuses_bad_layouts_and_mismatches() {
    let c = Case::new("two-roots");
    let mut e = good("a/");
    e.push(TarEntry::file("b/META6.json", META.as_bytes()));
    c.refused(c.install(&e), "no META6.json at its root");

    let c = Case::new("nested");
    c.refused(c.install(&good("a/b/")), "no META6.json at its root");

    let c = Case::new("name");
    let mut e = good("dist/");
    e[0] = TarEntry::file(
        "dist/META6.json",
        META.replace("MicroRaku::T\",\"version", "MicroRaku::U\",\"version")
            .as_bytes(),
    );
    c.refused(c.install(&e), "says name MicroRaku::U");

    let c = Case::new("version");
    let mut e = good("dist/");
    e[0] = TarEntry::file("dist/META6.json", META.replace("1.0.0", "1.0").as_bytes());
    c.refused(c.install(&e), "says version 1.0");

    let c = Case::new("provides");
    let mut e = good("dist/");
    e[0] = TarEntry::file(
        "dist/META6.json",
        META.replace("lib/MicroRaku/T.rakumod", "../T.rakumod")
            .as_bytes(),
    );
    c.refused(c.install(&e), "provides differ");

    let c = Case::new("depends");
    let mut e = good("dist/");
    e[0] = TarEntry::file(
        "dist/META6.json",
        META.replace("[\"Board\"]", "[\"Board\",\"MicroRaku::X\"]")
            .as_bytes(),
    );
    c.refused(c.install(&e), "depends differ");

    let c = Case::new("missing-module");
    let e = vec![TarEntry::file("dist/META6.json", META.as_bytes())];
    c.refused(c.install(&e), "lib/MicroRaku/T.rakumod is missing");

    let c = Case::new("bad-json");
    let mut e = good("dist/");
    e[0] = TarEntry::file(
        "dist/META6.json",
        b"{\"name\":\"MicroRaku::T\",\"name\":\"x\"}",
    );
    c.refused(c.install(&e), "duplicate key");

    let c = Case::new("not-tar");
    let err = c
        .install_with(
            &gzip_stored(b"this is not a tar archive at all", None),
            "tar",
            Limits::default(),
        )
        .unwrap_err();
    assert!(
        err.contains("tar cannot unpack") || err.contains("no META6.json"),
        "{err}"
    );
}

#[test]
fn read_only_directories_are_cleaned_up() {
    let c = Case::new("readonly");
    let mut e = vec![TarEntry::dir("dist/")];
    let mut ro = TarEntry::dir("dist/ro/");
    ro.mode = 0o555;
    e.push(TarEntry::file("dist/ro/x", b"x"));
    e.push(ro);
    e.extend(good("dist/"));
    // Installs fine; the extraction tree (with its read-only directory) is
    // removed (Case::install_with asserts tmp/ is empty).
    c.install(&e).unwrap();
}

#[cfg(unix)]
#[test]
fn a_hanging_tar_is_killed() {
    use std::os::unix::fs::PermissionsExt;
    let c = Case::new("hang");
    let script = c.dir.join("slow-tar");
    std::fs::write(&script, "#!/bin/sh\nexec sleep 10\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let limits = Limits {
        tar_timeout: Duration::from_millis(200),
        ..Limits::default()
    };
    let t = std::time::Instant::now();
    let tgz = gzip_stored(&tar(&good("dist/")), None);
    c.refused(
        c.install_with(&tgz, &script.to_string_lossy(), limits),
        "took longer than",
    );
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_missing_tar_is_named() {
    let c = Case::new("notar");
    let tgz = gzip_stored(&tar(&good("dist/")), None);
    c.refused(
        c.install_with(&tgz, "/nonexistent/tar", Limits::default()),
        "not found on PATH",
    );
}

#[test]
fn a_colon_in_the_path_is_not_a_remote_host() {
    let c = Case::new("colon");
    let sub = c.dir.join("a:b");
    std::fs::create_dir_all(sub.join("cache")).unwrap();
    let inner = Case { dir: sub };
    let r = inner.install(&good("dist/"));
    std::mem::forget(inner);
    r.unwrap();
}
