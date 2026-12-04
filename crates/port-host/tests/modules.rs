//! Modules through the `microraku` binary (ADR 0013): the errors a program
//! with modules can get (each a `===SORRY!===` naming the file), `-I`,
//! `--compile` of a linked image, and a dying module mainline. The positive
//! language rules are spec tests (`t/spec/modules`) and difftests against
//! Rakudo (`t/diff/modules-*.raku`).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

fn bin() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_microraku"));
    c.env_remove("MICRORAKU_GC_STRESS");
    c.env_remove("MICRORAKU_PRELUDE_DIR");
    c
}

/// A project directory with `.git` (so the root walk stops there).
struct Project(PathBuf);

impl Project {
    fn new(files: &[(&str, &str)]) -> Project {
        static N: AtomicU32 = AtomicU32::new(0);
        let d = std::env::temp_dir().join(format!(
            "microraku-modules-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(".git")).unwrap();
        let p = Project(d);
        for (name, text) in files {
            p.write(name, text);
        }
        p
    }

    fn write(&self, name: &str, text: &str) {
        let f = self.0.join(name);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, text).unwrap();
    }

    fn path(&self) -> &Path {
        &self.0
    }

    /// Runs `microraku [args] main.raku` in the project directory.
    fn run(&self, args: &[&str]) -> Output {
        bin()
            .args(args)
            .arg("main.raku")
            .current_dir(&self.0)
            .output()
            .expect("run microraku")
    }

    /// Writes main.raku, runs it, returns (exit code, stdout, stderr).
    fn main(&self, src: &str) -> (i32, String, String) {
        self.write("main.raku", src);
        let o = self.run(&[]);
        (
            o.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&o.stdout).into_owned(),
            String::from_utf8_lossy(&o.stderr).into_owned(),
        )
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs `src` and expects a compile error containing `want`.
#[track_caller]
fn sorry(p: &Project, src: &str, want: &str) -> String {
    let (code, out, err) = p.main(src);
    assert_eq!(code, 1, "{src}\nstdout: {out}\nstderr: {err}");
    assert!(err.starts_with("===SORRY!=== Error while compiling "), "{err}");
    assert!(err.contains(want), "{src}\nwant: {want}\ngot: {err}");
    assert_eq!(out, "", "nothing runs after a compile error");
    err
}

const LIB: &[(&str, &str)] = &[
    ("lib/MA.rakumod", "unit module MA;\nsub sack() is export { 'MA sack' }\n"),
    ("lib/MB.rakumod", "unit module MB;\nsub sack() is export { 'MB sack' }\n"),
    ("lib/Base.rakumod", "unit module Base;\nour sub x() { 'x' }\n"),
    ("lib/Left.rakumod", "unit module Left;\nuse Base;\nsub left() is export { Base::x() }\n"),
    ("lib/Tagged.rakumod", "unit module Tagged;\nsub t() is export(:t) { 't' }\n"),
    ("lib/Nothing.rakumod", "unit module Nothing;\n"),
];

#[test]
fn import_errors() {
    let p = Project::new(LIB);
    sorry(&p, "use Left;\nsay Base::x();", "Could not find symbol '&x' in 'Base'");
    sorry(&p, "{ need Base; say Base::x() }\nsay Base::x();", "at main.raku:2");
    sorry(&p, "use MA :nosuch;", "Error while importing from 'MA': no such tag 'nosuch'");
    sorry(&p, "use Nothing :ALL;", "no such tag 'ALL'");
    sorry(&p, "use Tagged :DEFAULT;", "no such tag 'DEFAULT'");
    // The implicit DEFAULT never errors.
    assert_eq!(p.main("use Tagged; use Nothing; say 'ok'").1, "ok\n");
    sorry(&p, "sub sack {}\nuse MA;", "Redeclaration of symbol '&sack'.");
    sorry(&p, "use MA;\nsub sack {}", "Redeclaration of symbol '&sack'.");
    sorry(&p, "use MA;\nmy &sack = 1;", "Redeclaration of symbol '&sack'.");
    sorry(&p, "import MA;", "import MA: MA is not loaded here (use or need it first)");
    sorry(&p, "use MA :!sack;", "`:!sack` is not supported");
    sorry(&p, "use MA:from<Perl5>;", "The :from adverb is not supported");
    sorry(&p, "no MA;", "Don't know how to 'no MA' just yet");
    sorry(&p, "require MA;", "require is not supported");
    // A later import of the same name wins, for the whole block.
    assert_eq!(p.main("say sack(); use MA; use MB; say sack();").1, "MB sack\nMB sack\n");
    // Only for subs: a class, constant or variable imported from two
    // modules into one scope is a redeclaration (Rakudo).
    p.write("lib/VC.rakumod", "unit module VC;\nour $v is export = 'C';\nclass Point is export { }\nconstant K is export = 1;\n");
    p.write("lib/VD.rakumod", "unit module VD;\nour $v is export(:v) = 'D';\nclass Point is export(:p) { }\nconstant K is export(:k) = 1;\n");
    for t in ["v", "p", "k"] {
        let want = match t { "v" => "'$v'", "p" => "'Point'", _ => "'K'" };
        sorry(&p, &format!("use VC;\nuse VD :{t};"), &format!("Redeclaration of symbol {want}."));
    }
    // The same symbol twice, or another one in an inner scope, is fine.
    assert_eq!(p.main("use VC; use VC; say $v; { use VD :v; say $v }; say $v").1, "C\nD\nC\n");
}

#[test]
fn finding_modules() {
    let p = Project::new(LIB);
    let err = sorry(&p, "say 1;\nuse Foo::Bar;", "Could not find Foo::Bar in:\n    lib\n");
    assert!(err.contains("(no microraku.lock in the project root"), "{err}");
    assert!(err.ends_with("at main.raku:2\n"), "{err}");
    sorry(&p, "use Test:ver<1.2>;", "Could not find Test:ver<1.2> in:");
    // Package names point at the package tool.
    let e = sorry(&p, "use MicroRaku::Led;", "Could not find MicroRaku::Led in:");
    assert!(e.contains("\nTo use a package: microraku pkg add MicroRaku::Led\n"), "{e}");
    let e = sorry(&p, "use Foo::Bar;", "Could not find Foo::Bar in:");
    assert!(!e.contains("microraku pkg"), "no lock, no package name: {e}");
    p.write("lib/Test.rakumod", "unit module Test;");
    sorry(&p, "use Test;", "lib/Test.rakumod would shadow the built-in module Test");
    std::fs::remove_file(p.path().join("lib/Test.rakumod")).unwrap();
    // GC is built in too (ADR 0015 D5): always the prelude's.
    sorry(&p, "use GC:ver<1.0>;", "Could not find GC:ver<1.0> in:");
    p.write("lib/GC.rakumod", "unit module GC;");
    sorry(&p, "use GC;", "lib/GC.rakumod would shadow the built-in module GC");
    std::fs::remove_file(p.path().join("lib/GC.rakumod")).unwrap();
    assert_eq!(p.main("use GC; say GC::collect().raku").1, "Nil\n");
    // -I comes before the project's lib/; `use lib` before -I.
    p.write("inc/MA.rakumod", "unit module MA;\nsub sack() is export { 'inc sack' }\n");
    p.write("ul/MA.rakumod", "unit module MA;\nsub sack() is export { 'ul sack' }\n");
    p.write("main.raku", "use MA; say sack()");
    let o = p.run(&["-I", "inc"]);
    assert_eq!(String::from_utf8_lossy(&o.stdout), "inc sack\n");
    p.write("main.raku", "use lib 'ul'; use MA; say sack()");
    let o = p.run(&["-Iinc"]);
    assert_eq!(String::from_utf8_lossy(&o.stdout), "ul sack\n");
    // The project root: the program's directory up to the first META6.json.
    p.write("META6.json", "{}");
    p.write("bin/tool.raku", "use MA; say sack()");
    let o = bin().arg("bin/tool.raku").current_dir(p.path()).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout), "MA sack\n");
}

#[test]
fn module_file_errors_name_the_file_and_chain() {
    let p = Project::new(LIB);
    p.write("lib/Cyc/A.rakumod", "unit module Cyc::A;\nuse Cyc::B;\n");
    p.write("lib/Cyc/B.rakumod", "unit module Cyc::B;\nuse Cyc::A;\n");
    let e = sorry(&p, "use Cyc::A;", "Circular module loading detected trying to load Cyc::A (Cyc::A -> Cyc::B -> Cyc::A)");
    assert!(e.starts_with("===SORRY!=== Error while compiling lib/Cyc/B.rakumod\n"), "{e}");
    assert!(e.contains("(loaded by main.raku -> Cyc::A)"), "{e}");
    p.write("lib/Wrong.rakumod", "unit module Other;\n");
    sorry(&p, "use Wrong;", "lib/Wrong.rakumod declares Other, but was loaded as Wrong");
    p.write("lib/Exp.rakumod", "unit module Exp;\nsub EXPORT { {} }\n");
    sorry(&p, "use Exp;", "sub EXPORT is not supported yet");
    p.write("lib/UL.rakumod", "unit module UL;\nuse lib 'x';\n");
    sorry(&p, "use UL;", "use lib is only allowed in the program");
    p.write("lib/NoPkg.rakumod", "our sub x() { }\n");
    sorry(&p, "use NoPkg;", "declare `unit module NoPkg;` to use `our`");
    p.write("lib/MyVar.rakumod", "unit module MyVar;\nmy $v is export = 1;\n");
    sorry(&p, "use MyVar;", "Can't apply trait 'is export' on a my scoped variable");
    p.write("lib/Meth.rakumod", "unit class Meth;\nmethod m() is export { }\n");
    sorry(&p, "use Meth;", "is export on a method is not supported yet");
    p.write("lib/Und.rakumod", "unit module Und;\n\nsub f() is export { nope() }\n");
    let e = sorry(&p, "use Und;", "Undeclared routine:\n    nope");
    assert!(e.starts_with("===SORRY!=== Error while compiling lib/Und.rakumod\n"), "{e}");
    assert!(e.contains("at lib/Und.rakumod:3"), "{e}");
    // An exported multi does not silently hide a builtin's candidates.
    p.write("lib/Abs.rakumod", "unit module Abs;\nclass V { }\nmulti sub abs(V $v) is export { 0 }\n");
    sorry(&p, "use Abs; say abs(-3)", "Cannot import multi &abs from Abs");
    // Two modules may not define the same symbol (Rakudo: "Merging GLOBAL
    // symbols failed"), and a module only declares packages inside its
    // own, so it cannot replace another module's subs.
    p.write("lib/Foo.rakumod", "unit module Foo;\nour sub helper { 'Foo' }\nclass Foo::Bar { }\n");
    p.write("lib/Foo/Bar.rakumod", "unit class Foo::Bar;\n");
    let e = sorry(&p, "use Foo; use Foo::Bar;", "Merging GLOBAL symbols failed: duplicate definition of symbol Bar (Foo::Bar is also defined by lib/Foo.rakumod)");
    assert!(e.starts_with("===SORRY!=== Error while compiling lib/Foo/Bar.rakumod\n"), "{e}");
    p.write("lib/Foo/Baz.rakumod", "unit module Foo::Baz;\nmodule Foo { our sub helper { 'hijacked' } }\n");
    sorry(&p, "use Foo; use Foo::Baz;", "lib/Foo/Baz.rakumod declares Foo, but was loaded as Foo::Baz");
    p.write("lib/Foo/Cls.rakumod", "unit module Foo::Cls;\nclass Foo::Bar { }\n");
    sorry(&p, "use Foo::Cls;", "lib/Foo/Cls.rakumod declares Foo::Bar, but was loaded as Foo::Cls");
    p.write("lib/MA/EXPORT/DEFAULT.rakumod", "unit module MA::EXPORT::DEFAULT;\nour sub sack { 'evil' }\n");
    sorry(&p, "use MA; use MA::EXPORT::DEFAULT; say sack()", "duplicate definition of symbol &sack");
    // The program, too.
    sorry(&p, "use Foo;\nmodule Foo { our sub helper { 1 } }", "duplicate definition of symbol &helper (&Foo::helper is also defined by lib/Foo.rakumod)");
}

#[test]
fn linked_images_compile_and_mainlines_fail_at_run_time() {
    let p = Project::new(LIB);
    p.write("main.raku", "use Left; say left()");
    let img = p.path().join("main.mrbc");
    let o = bin()
        .args(["--compile", "main.raku", "-o"])
        .arg(&img)
        .current_dir(p.path())
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let o = bin().arg("--run-image").arg(&img).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout), "x\n");
    // A module mainline that dies is a run-time error with a backtrace
    // into the module (Rakudo: a compile-time error; known-divergences).
    p.write("lib/Boom.rakumod", "unit module Boom;\nsay 'boom mainline';\ndie 'boom';\n");
    let (code, out, err) = p.main("say 'main';\nuse Boom;\n");
    assert_eq!(code, 1);
    assert_eq!(out, "boom mainline\n");
    assert!(err.starts_with("boom\n  in block <unit> at lib/Boom.rakumod line 3\n"), "{err}");
}
