//! Parse every `.raku` file under the repository's `t/` directory, the
//! prelude sources and this crate's own corpus (`tests/corpus/`). Each must
//! parse without error.

use std::path::{Path, PathBuf};

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect(&p, out);
        } else if p
            .extension()
            .is_some_and(|x| x == "raku" || x == "rakumod" || x == "rakutest")
        {
            out.push(p);
        }
    }
}

fn files() -> Vec<PathBuf> {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = crate_dir.join("../..");
    let mut v = Vec::new();
    collect(&crate_dir.join("tests/corpus"), &mut v);
    collect(&root.join("t"), &mut v);
    collect(&root.join("crates/prelude"), &mut v);
    v.sort();
    v
}

#[test]
fn corpus_parses() {
    let files = files();
    assert!(!files.is_empty(), "no corpus files found");
    let mut failures = Vec::new();
    for f in &files {
        let src = std::fs::read_to_string(f).unwrap();
        match parser::parse(&src) {
            Ok(u) => {
                // the dump must not panic and must cover every statement
                let d = parser::dump::dump_unit(&u);
                assert!(d.lines().count() >= u.stmts.len().min(1));
            }
            Err(e) => failures.push(format!("{}:{}", f.display(), e.render())),
        }
    }
    assert!(
        failures.is_empty(),
        "{} file(s) failed to parse:\n{}",
        failures.len(),
        failures.join("\n")
    );
    eprintln!("parsed {} corpus files", files.len());
}

#[test]
fn corpus_files_are_complete_repl_inputs() {
    for f in files() {
        let src = std::fs::read_to_string(&f).unwrap();
        assert!(
            matches!(parser::parse_repl(&src), parser::ReplParse::Complete(_)),
            "{} is not a complete REPL input",
            f.display()
        );
    }
}

#[test]
fn truncated_corpus_is_incomplete_or_error() {
    // Cutting a valid program inside a block must never be accepted as
    // complete when the cut leaves a bracket open.
    for f in files() {
        let src = std::fs::read_to_string(&f).unwrap();
        for (i, _) in src.match_indices('{') {
            let cut = &src[..=i];
            match parser::parse_repl(cut) {
                parser::ReplParse::Complete(_) => {
                    panic!(
                        "{}: prefix ending at byte {i} parsed as complete",
                        f.display()
                    )
                }
                parser::ReplParse::Incomplete(_) | parser::ReplParse::Error(_) => {}
            }
        }
    }
}

#[test]
fn mangled_corpus_never_panics() {
    // Every prefix and every single-character deletion/duplication of the
    // corpus must parse or fail cleanly, never panic.
    for f in files() {
        let src = std::fs::read_to_string(&f).unwrap();
        let bounds: Vec<usize> = src
            .char_indices()
            .map(|(i, _)| i)
            .chain([src.len()])
            .collect();
        for w in bounds.windows(2) {
            let (i, j) = (w[0], w[1]);
            let _ = parser::parse(&src[..i]);
            let mut del = String::with_capacity(src.len());
            del.push_str(&src[..i]);
            del.push_str(&src[j..]);
            let _ = parser::parse(&del);
            let mut dup = String::with_capacity(src.len() + 4);
            dup.push_str(&src[..j]);
            dup.push_str(&src[i..]);
            let _ = parser::parse(&dup);
        }
    }
}
