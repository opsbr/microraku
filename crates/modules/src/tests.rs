//! Unit tests: search order, errors, package restrictions, linking. The
//! language rules themselves are tested end to end in `t/spec/modules`
//! and against Rakudo in `t/diff/modules-*.raku`.

use super::*;

use std::sync::atomic::{AtomicU32, Ordering};

/// A fresh directory under the system temp dir, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        static N: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!(
            "mr-modules-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }

    fn write(&self, rel: &str, text: &str) -> PathBuf {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn cfg(t: &TempDir, include: &[&str]) -> SearchConfig {
    SearchConfig {
        include: include.iter().map(|d| t.path().join(d)).collect(),
        root: t.path().to_path_buf(),
    }
}

fn env() -> compiler::Env {
    let mut e = compiler::Env::new();
    for n in ["&say", "Any", "Int", "Str", "Mu", "&__class-new", "&__class-compose"] {
        e.add(n);
    }
    e
}

fn parse(l: &mut Loader, src: &str) -> Result<CompUnit, String> {
    l.parse(&mut ParseContext::new(), "main.raku", src)
}

fn fail(l: &mut Loader, src: &str) -> String {
    match parse(l, src) {
        Ok(_) => panic!("{src} should fail"),
        Err(e) => e,
    }
}

/// Which file each module came from, in init order.
fn sources(l: &Loader) -> Vec<String> {
    l.modules
        .iter()
        .map(|m| format!("{}={}", m.name, m.source_name))
        .collect()
}

#[test]
fn search_order_use_lib_then_include_then_lib() {
    let t = TempDir::new();
    for d in ["lib", "inc", "ul", "ul2"] {
        t.write(&format!("{d}/Foo.rakumod"), &format!("unit module Foo; our sub w is export {{ '{d}' }}"));
    }
    t.write("lib/Only/Lib.pm6", "unit module Only::Lib;");
    t.write("lib/Only/Lib.pm", "unit module Only::Lib; die 'not this one'");
    // use lib comes first, the last added first.
    let mut l = Loader::new(cfg(&t, &["inc"]));
    let ul = t.path().join("ul").display().to_string();
    let ul2 = t.path().join("ul2").display().to_string();
    parse(&mut l, &format!("use lib '{ul}'; use lib '{ul2}'; use Foo; use Only::Lib;")).unwrap();
    let s = sources(&l);
    assert!(s[0].starts_with("Foo=") && s[0].ends_with("ul2/Foo.rakumod"), "{s:?}");
    // `.pm6` before `.pm`; project files are named relative to the root.
    assert_eq!(s[1], "Only::Lib=lib/Only/Lib.pm6");
    // -I before the project's lib/.
    let mut l = Loader::new(cfg(&t, &["inc"]));
    parse(&mut l, "use Foo;").unwrap();
    assert!(sources(&l)[0].ends_with("inc/Foo.rakumod"));
    let mut l = Loader::new(cfg(&t, &[]));
    parse(&mut l, "use Foo;").unwrap();
    assert_eq!(sources(&l), ["Foo=lib/Foo.rakumod"]);
}

#[test]
fn builtins_and_their_shadows() {
    let t = TempDir::new();
    let mut l = Loader::new(cfg(&t, &[]));
    parse(&mut l, "use Test; use Board; need Test;").unwrap();
    assert!(l.modules.is_empty());
    t.write("lib/Test.rakumod", "unit module Test;");
    let mut l = Loader::new(cfg(&t, &[]));
    let e = fail(&mut l, "use Test;");
    assert!(e.contains("lib/Test.rakumod would shadow the built-in module Test"), "{e}");
    let e = fail(&mut Loader::new(cfg(&TempDir::new(), &[])), "use Test:ver<1.2>;");
    assert!(e.contains("Could not find Test:ver<1.2> in:"), "{e}");
}

#[test]
fn missing_module_lists_the_places_searched() {
    let t = TempDir::new();
    std::fs::create_dir_all(t.path().join("inc")).unwrap();
    let mut l = Loader::new(cfg(&t, &["inc"]));
    let e = fail(&mut l, "say 1;\nuse Foo::Bar;");
    assert!(e.starts_with("===SORRY!=== Error while compiling main.raku\nCould not find Foo::Bar in:\n    "), "{e}");
    assert!(e.contains("inc\n"), "{e}");
    assert!(e.contains("lib\n"), "{e}");
    assert!(e.contains("(no microraku.lock in the project root"), "{e}");
    assert!(e.ends_with("at main.raku:2"), "{e}");
    // A directory with a META6.json gets a hint.
    t.write("inc/META6.json", "{}");
    let e = fail(&mut Loader::new(cfg(&t, &["inc"])), "use Foo::Bar;");
    assert!(e.contains("MicroRaku reads no META6.json in a search directory"), "{e}");
}

#[test]
fn cycles_and_errors_in_modules_name_the_file_and_chain() {
    let t = TempDir::new();
    t.write("lib/Foo/A.rakumod", "unit module Foo::A;\nuse Foo::B;");
    t.write("lib/Foo/B.rakumod", "unit module Foo::B;\n\nuse Foo::A;");
    let e = fail(&mut Loader::new(cfg(&t, &[])), "use Foo::A;");
    assert_eq!(
        e,
        "===SORRY!=== Error while compiling lib/Foo/B.rakumod\nCircular module loading detected trying to load Foo::A (Foo::A -> Foo::B -> Foo::A)\nat lib/Foo/B.rakumod:3\n(loaded by main.raku -> Foo::A)"
    );
    t.write("lib/Bad.rakumod", "unit module Bad;\nsub f( {");
    let e = fail(&mut Loader::new(cfg(&t, &[])), "use Bad;");
    assert!(e.starts_with("===SORRY!=== Error while compiling lib/Bad.rakumod\n"), "{e}");
    assert!(e.ends_with("(loaded by main.raku)"), "{e}");
    // A compile (not parse) error in a module names it too.
    t.write("lib/Und.rakumod", "unit module Und;\n\nsub f is export { nope() }");
    let mut l = Loader::new(cfg(&t, &[]));
    let u = parse(&mut l, "use Und; f()").unwrap();
    let e = l
        .link(Some(&u), &env(), &CompileOptions::default(), None)
        .err()
        .unwrap();
    assert!(e.starts_with("===SORRY!=== Error while compiling lib/Und.rakumod\nUndeclared routine:\n    nope"), "{e}");
    assert!(e.contains("at lib/Und.rakumod:3"), "{e}");
}

#[test]
fn use_lib_rules() {
    let t = TempDir::new();
    t.write("lib/M.rakumod", "unit module M;\nuse lib 'x';");
    let e = fail(&mut Loader::new(cfg(&t, &[])), "use M;");
    assert!(e.contains("use lib is only allowed in the program"), "{e}");
    let e = fail(&mut Loader::new(cfg(&t, &[])), "my $d = 'x'; use lib $d;");
    assert!(e.contains("use lib takes string literals"), "{e}");
    let mut l = Loader::new(cfg(&t, &[]));
    l.refuse_use_lib();
    let e = fail(&mut l, "use lib 'x';");
    assert!(e.contains("use lib is a host directive"), "{e}");
    // `use lib` inside a block applies to the rest of the compile.
    t.write("other/N.rakumod", "unit module N;");
    let o = t.path().join("other").display().to_string();
    let mut l = Loader::new(cfg(&t, &[]));
    parse(&mut l, &format!("{{ use lib '{o}'; }}\nuse N;")).unwrap();
    assert_eq!(l.loaded(), ["N"]);
}

#[test]
fn diamond_loads_once_in_post_order() {
    let t = TempDir::new();
    t.write("lib/Base.rakumod", "unit module Base;");
    t.write("lib/Left.rakumod", "unit module Left; use Base;");
    t.write("lib/Right.rakumod", "unit module Right; need Base;");
    let mut l = Loader::new(cfg(&t, &[]));
    parse(&mut l, "use Left; use Right; use Left;").unwrap();
    assert_eq!(l.loaded(), ["Base", "Left", "Right"]);
}

#[test]
fn exported_terms_and_operators_parse_in_the_importer() {
    let t = TempDir::new();
    t.write(
        "lib/Ops.rakumod",
        "unit module Ops;\nconstant answer is export = 42;\nsub infix:<+++>($a, $b) is export is tighter(&infix:<*>) { $a ~ $b }\nconstant hidden is export(:secret) = 1;",
    );
    let mut l = Loader::new(cfg(&t, &[]));
    let u = parse(&mut l, "use Ops; say answer + 1; say 2 +++ 3 * 4").unwrap();
    let img = l
        .link(Some(&u), &env(), &CompileOptions::default(), None)
        .unwrap();
    assert!(bytecode::Image::from_bytes(&img.image).is_ok());
    // `hidden` was not imported: `hidden + 1` is a call of `hidden`.
    let mut l = Loader::new(cfg(&t, &[]));
    let u = parse(&mut l, "use Ops; hidden + 1").unwrap();
    let e = l
        .link(Some(&u), &env(), &CompileOptions::default(), None)
        .err()
        .unwrap();
    assert!(e.contains("Undeclared routine"), "{e}");
}

/// A project with a hand-made lock and cache (ADR 0013's layout).
fn package_project(t: &TempDir) {
    let blinky = "1111111111111111111111111111111111111111111111111111111111111111";
    let timing = "2222222222222222222222222222222222222222222222222222222222222222";
    t.write(
        "microraku.lock",
        &format!(
            r#"version = 1

[[package]]
name = "MicroRaku::Blinky"
version = "0.2.0"
auth = "zef:microraku"
path = "M/IC/MICRORAKU_BLINKY/5f3c000000000000000000000000000000000ae1.tar.gz"
sha1 = "5f3c000000000000000000000000000000000ae1"
sha256 = "{blinky}"
min-version = "0.1.0"
depends = ["MicroRaku::Timing:ver<1.0.1>:auth<zef:microraku>:api<1>"]

[package.provides]
"MicroRaku::Blinky" = "lib/MicroRaku/Blinky.rakumod"

[[package]]
name = "MicroRaku::Timing"
version = "1.0.1"
auth = "zef:microraku"
api = "1"
path = "M/IC/MICRORAKU_TIMING/0c1d00000000000000000000000000000000009f.tar.gz"
sha1 = "0c1d00000000000000000000000000000000009f"
sha256 = "{timing}"
min-version = "0.1.0"
depends = []

[package.provides]
"MicroRaku::Timing" = "lib/MicroRaku/Timing.rakumod"
"#
        ),
    );
    install(
        t,
        blinky,
        "lib/MicroRaku/Blinky.rakumod",
        "unit module MicroRaku::Blinky; use MicroRaku::Timing; sub blink is export { tick() }",
    );
    install(
        t,
        timing,
        "lib/MicroRaku/Timing.rakumod",
        "unit module MicroRaku::Timing; sub tick is export { 1 }",
    );
}

/// Stores one module of a hand-made installed dist as `pkg` would: the
/// file, a `META6.json` and the file list with their SHA-256s.
fn install(t: &TempDir, sha256: &str, rel: &str, text: &str) {
    let dir = format!(".microraku/dists/{sha256}");
    t.write(&format!("{dir}/{rel}"), text);
    t.write(&format!("{dir}/META6.json"), "{}");
    t.write(
        &format!("{dir}/{}", dist::FILES_MANIFEST),
        &format!(
            "{}  META6.json\n{}  {rel}\n",
            dist::sha::sha256_hex(b"{}"),
            dist::sha::sha256_hex(text.as_bytes())
        ),
    );
}

#[test]
fn packages_from_the_lock() {
    let t = TempDir::new();
    package_project(&t);
    let mut l = Loader::new(cfg(&t, &[]));
    let u = parse(&mut l, "use MicroRaku::Blinky; blink()").unwrap();
    assert_eq!(
        sources(&l),
        [
            "MicroRaku::Timing=lib/MicroRaku/Timing.rakumod (MicroRaku::Timing:ver<1.0.1>:auth<zef:microraku>:api<1>)",
            "MicroRaku::Blinky=lib/MicroRaku/Blinky.rakumod (MicroRaku::Blinky:ver<0.2.0>:auth<zef:microraku>)",
        ]
    );
    let img = l
        .link(Some(&u), &env(), &CompileOptions::default(), None)
        .unwrap();
    let view = bytecode::Image::from_bytes(&img.image).ok().unwrap();
    let names: Vec<&str> = (0..view.global_count()).map(|i| view.global(i).name).collect();
    for want in [
        "?dist MicroRaku::Timing:ver<1.0.1>:auth<zef:microraku>:api<1> sha256:2222222222222222222222222222222222222222222222222222222222222222",
        "?mod MicroRaku::Blinky",
        "?use MicroRaku::Blinky",
        "&MicroRaku::Blinky::EXPORT::DEFAULT::blink",
    ] {
        assert!(names.contains(&want), "{want} in {names:?}");
    }
    assert!(names.iter().any(|n| n.starts_with("?src ") && n.ends_with(" -e")));
    // Adverbs match locked packages with Rakudo's semantics.
    parse(&mut Loader::new(cfg(&t, &[])), "use MicroRaku::Timing:ver<1.0+>:auth<zef:microraku>:api<1>;").unwrap();
    let e = fail(&mut Loader::new(cfg(&t, &[])), "use MicroRaku::Timing:ver<2+>;");
    assert!(e.contains("Could not find MicroRaku::Timing:ver<2+> in:"), "{e}");
    assert!(e.contains("microraku.lock has MicroRaku::Timing 1.0.1 (MicroRaku::Timing:ver<1.0.1>:auth<zef:microraku>:api<1>)"), "{e}");
    assert!(e.contains("\nTo change the locked version: microraku pkg add 'MicroRaku::Timing:ver<2+>' (or microraku pkg update MicroRaku::Timing)\n"), "{e}");
    // A name nobody provides, in a project with a lock: the package tool.
    let e = fail(&mut Loader::new(cfg(&t, &[])), "use Other::Thing;");
    assert!(e.contains("\nTo use a package: microraku pkg add Other::Thing\n"), "{e}");
    // A project file wins over a package and is then the only file for
    // the name: the package's own `use` of it is an error.
    t.write("lib/MicroRaku/Timing.rakumod", "unit module MicroRaku::Timing; sub tick is export { 2 }");
    let e = fail(&mut Loader::new(cfg(&t, &[])), "use MicroRaku::Timing; use MicroRaku::Blinky;");
    assert!(e.contains("MicroRaku::Timing resolves to two files in one program"), "{e}");
    std::fs::remove_file(t.path().join("lib/MicroRaku/Timing.rakumod")).unwrap();
    // A package uses only its dependencies.
    t.write("lib/Helper.rakumod", "unit module Helper;");
    let timing = "2222222222222222222222222222222222222222222222222222222222222222";
    let timing_rel = "lib/MicroRaku/Timing.rakumod";
    install(&t, timing, timing_rel, "unit module MicroRaku::Timing; use Helper;");
    let e = fail(&mut Loader::new(cfg(&t, &[])), "use MicroRaku::Timing;");
    assert!(e.contains("MicroRaku::Timing uses Helper, which is not one of its dependencies"), "{e}");
    // An installed file changed after `pkg` stored it is not compiled.
    std::fs::write(
        t.path().join(format!(".microraku/dists/{timing}/{timing_rel}")),
        "unit module MicroRaku::Timing; sub tick is export { 3 }",
    )
    .unwrap();
    let e = fail(&mut Loader::new(cfg(&t, &[])), "use MicroRaku::Timing;");
    assert!(e.contains("MicroRaku::Timing 1.0.1 in "), "{e}");
    assert!(e.contains("lib/MicroRaku/Timing.rakumod was changed; run `microraku pkg install` to restore it"), "{e}");
    // A locked package that is not installed.
    std::fs::remove_dir_all(t.path().join(".microraku")).unwrap();
    let e = fail(&mut Loader::new(cfg(&t, &[])), "use MicroRaku::Blinky;");
    assert!(e.contains("MicroRaku::Blinky 0.2.0 is in microraku.lock but not installed: run `microraku pkg install`"), "{e}");
}

#[test]
fn repl_sessions_link_each_module_once() {
    let t = TempDir::new();
    t.write("lib/M.rakumod", "unit module M; sub m is export { 1 }");
    let mut l = Loader::new(cfg(&t, &[]));
    let mut ctx = ParseContext::new();
    let ReplStep::Complete(u) = l.parse_repl(&mut ctx, "<repl-1>", "use M;") else {
        panic!("complete")
    };
    assert_eq!(l.pending().len(), 1);
    l.link(Some(&u), &env(), &CompileOptions::default(), None).unwrap();
    l.mark_linked();
    let ReplStep::Complete(_) = l.parse_repl(&mut ctx, "<repl-2>", "use M; m()") else {
        panic!("complete")
    };
    assert_eq!(l.pending().len(), 0, "linked by the first line");
    // A failed input forgets what it loaded.
    t.write("lib/N.rakumod", "unit module N;");
    match l.parse_repl(&mut ctx, "<repl-3>", "use N; say (") {
        ReplStep::Incomplete => {}
        _ => panic!("incomplete"),
    }
    assert_eq!(l.loaded(), ["M"]);
    match l.parse_repl(&mut ctx, "<repl-3>", "use Nope;") {
        ReplStep::Error(e) => assert!(e.starts_with("===SORRY!=== 1:1: Could not find Nope in:"), "{e}"),
        _ => panic!("error"),
    }
}

#[test]
fn hostile_module_files() {
    let t = TempDir::new();
    let big = "#".repeat(MAX_MODULE_BYTES as usize + 1);
    t.write("lib/Big.rakumod", &big);
    let e = fail(&mut Loader::new(cfg(&t, &[])), "use Big;");
    assert!(e.contains("lib/Big.rakumod: larger than 1048576 bytes"), "{e}");
    std::fs::write(t.path().join("lib/Bin.rakumod"), [0xff, 0xfe, 0]).unwrap();
    let e = fail(&mut Loader::new(cfg(&t, &[])), "use Bin;");
    assert!(e.contains("not UTF-8"), "{e}");
    // A directory named like a module file is not a module.
    std::fs::create_dir_all(t.path().join("lib/Dir.rakumod")).unwrap();
    let e = fail(&mut Loader::new(cfg(&t, &[])), "use Dir;");
    assert!(e.contains("Could not find Dir in:"), "{e}");
    // Nesting depth is bounded.
    for i in 0..70 {
        t.write(&format!("lib/D{i}.rakumod"), &format!("unit module D{i}; use D{};", i + 1));
    }
    t.write("lib/D70.rakumod", "unit module D70;");
    let e = fail(&mut Loader::new(cfg(&t, &[])), "use D0;");
    assert!(e.contains("use nested more than 64 modules deep"), "{e}");
}
