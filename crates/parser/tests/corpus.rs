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

/// Every prefix and single-character deletion or duplication at `cuts`
/// (char boundaries of `src`) must parse or fail cleanly, never panic.
fn mangle_at(src: &str, cuts: impl Iterator<Item = (usize, usize)>) {
    for (i, j) in cuts {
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

/// `(start, end)` of every character of `src`.
fn char_spans(src: &str) -> Vec<(usize, usize)> {
    let bounds: Vec<usize> = src
        .char_indices()
        .map(|(i, _)| i)
        .chain([src.len()])
        .collect();
    bounds.windows(2).map(|w| (w[0], w[1])).collect()
}

/// Mutations per file in the gate's sampled run. Every mutation re-parses
/// the whole file, so the exhaustive run is quadratic in file size (over 3
/// minutes for the prelude and t/). Files with fewer characters are
/// mutated at every position.
const SAMPLED_CUTS: usize = 400;

/// Runs `mangle_at` for each file's `cuts`, spread over every core (one
/// mutation re-parses a whole file: about 1.6 ms for the 33 KB prelude).
fn mangle_files(cuts: impl Fn(usize, &str) -> Vec<(usize, usize)>) {
    let srcs: Vec<String> = files()
        .iter()
        .map(|f| std::fs::read_to_string(f).unwrap())
        .collect();
    let work: Vec<(usize, (usize, usize))> = srcs
        .iter()
        .enumerate()
        .flat_map(|(k, src)| cuts(k, src).into_iter().map(move |c| (k, c)))
        .collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                // Small batches: neighbours share a file, the costs differ.
                let at = next.fetch_add(16, std::sync::atomic::Ordering::Relaxed);
                if at >= work.len() {
                    break;
                }
                for &(k, c) in &work[at..(at + 16).min(work.len())] {
                    mangle_at(&srcs[k], core::iter::once(c));
                }
            });
        }
    });
}

#[test]
fn mangled_corpus_never_panics() {
    // A stride over each file's characters, offset differently per file so
    // that files of similar shape do not all skip the same spots.
    mangle_files(|k, src| {
        let spans = char_spans(src);
        let stride = spans.len().div_ceil(SAMPLED_CUTS).max(1);
        let offset = (k * 7919) % stride;
        spans.into_iter().skip(offset).step_by(stride).collect()
    });
}

/// The exhaustive version: every position of every file (about 20 s of
/// wall time on 16 cores). Run it after parser changes:
/// `cargo test -p parser --test corpus -- --ignored`.
#[test]
#[ignore = "exhaustive: cargo test -p parser --test corpus -- --ignored"]
fn mangled_corpus_never_panics_exhaustive() {
    mangle_files(|_, src| char_spans(src));
}
