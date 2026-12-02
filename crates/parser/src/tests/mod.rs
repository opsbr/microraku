//! Unit tests. Most compare the S-expression dump of a parse
//! ([`crate::dump`]) with the expected form.

use alloc::string::String;
use alloc::vec::Vec;

use crate::dump::dump_unit;
use crate::{parse, parse_repl, ReplParse};

mod context;
mod decl;
mod errors;
mod expr;
mod limits;
mod quote;
mod regex;
mod stmt;
mod ws;

/// Parse `src` and return its dump, panicking with the error on failure.
pub(crate) fn d(src: &str) -> String {
    match parse(src) {
        Ok(u) => dump_unit(&u),
        Err(e) => panic!("parse failed for {:?}: {}", src, e.render()),
    }
}

/// Assert that `src` dumps to `expected`.
#[track_caller]
pub(crate) fn check(src: &str, expected: &str) {
    let got = d(src);
    assert_eq!(got, expected, "\n  source: {:?}", src);
}

/// Check every `(source, expected dump)` pair, reporting all mismatches.
#[track_caller]
pub(crate) fn check_all(cases: &[(&str, &str)]) {
    let mut failures = Vec::new();
    for (src, want) in cases {
        let got = match parse(src) {
            Ok(u) => dump_unit(&u),
            Err(e) => {
                let mut s = String::from("ERROR ");
                s.push_str(&e.render());
                s
            }
        };
        if got != *want {
            failures.push(std::format!(
                "  source:   {src:?}\n  expected: {want}\n  got:      {got}"
            ));
        }
    }
    if !failures.is_empty() {
        panic!(
            "{} of {} cases failed:\n{}",
            failures.len(),
            cases.len(),
            failures.join("\n\n")
        );
    }
}

/// Assert that `src` fails to parse with a rendered error containing `msg`.
#[track_caller]
pub(crate) fn err(src: &str, msg: &str) -> String {
    match parse(src) {
        Ok(u) => panic!("expected error for {:?}, got {}", src, dump_unit(&u)),
        Err(e) => {
            let r = e.render();
            assert!(
                r.to_lowercase().contains(&msg.to_lowercase()),
                "error for {:?} was {:?}, expected it to contain {:?}",
                src,
                r,
                msg
            );
            r
        }
    }
}

/// REPL classification: `Some(true)` complete, `Some(false)` incomplete,
/// `None` syntax error.
pub(crate) fn repl(src: &str) -> Option<bool> {
    match parse_repl(src) {
        ReplParse::Complete(_) => Some(true),
        ReplParse::Incomplete(_) => Some(false),
        ReplParse::Error(_) => None,
    }
}
