//! Measure the parser's stack use on deeply nested input.
//!
//! For each pathological input below, binary-search the smallest thread
//! stack on which `parse` returns (normally with "Nesting too deep") instead
//! of overflowing, and print it with the per-level cost. Each probe runs in
//! a child process, because a stack overflow aborts the process.
//!
//! `cargo run --release -p parser --example stack [MAX_DEPTH]`

use std::process::{Command, ExitCode, Stdio};

/// `(name, prefix, repeated unit, suffix)`; the unit is repeated 5000 times.
const CASES: &[(&str, &str, &str, &str)] = &[
    ("parens", "", "(", ""),
    ("blocks", "", "{", ""),
    ("pointy", "", "-> { ", ""),
    ("call args", "", "f(", ""),
    ("listop args", "", "f ", "1"),
    ("prefix", "", "-", "1"),
    ("string block", "", "\"{", ""),
    ("string subscript", "", "\"$x[", ""),
    ("array", "", "[", ""),
    ("hash subscript", "$h", "{", ""),
    ("if blocks", "", "if 1 { ", ""),
    ("sub signature", "sub f(", "[", ""),
    ("callable sig", "sub f(", "&c:(", ""),
    ("where chain", "sub f($x ", "where $x ", ""),
    ("method args", "$x", ".f(", ""),
    ("string call", "", "\"$x.f(", ""),
    ("regex alt group", "/", "[a|b||c&&d&e ", ""),
    ("named alias", "sub f(", ":a(", ""),
    ("type params", "my ", "Array[", ""),
    ("regex group", "/", "[", ""),
    ("regex capture", "/", "(", ""),
    ("regex named", "m/", "$<a>=", " b/"),
    ("regex alias", "/<", "a=", "b>/"),
    ("left assoc", "1", " + 1", ""),
    ("method chain", "$x", ".a", ""),
    ("postfix index", "$x", "[0]", ""),
    ("modifiers", "say 1", " if 1", ""),
    ("ternary", "", "1 ?? 2 !! ", "3"),
    ("assign chain", "", "$x = ", "1"),
    ("do prefix", "", "do ", "1"),
    ("pair chain", "", "a => ", "1"),
    ("reduce", "", "[+] ", "1"),
    ("colonpair", "", ":a(", ""),
    ("topic subscript", "", ".[", ""),
    ("nested index", "", "$x[", ""),
    ("regex lookahead", "/", "<before ", ""),
];

const REPEAT: usize = 5000;

fn source(i: usize) -> String {
    let (_, pre, unit, post) = CASES[i];
    let mut s = String::from(pre);
    for _ in 0..REPEAT {
        s.push_str(unit);
    }
    s.push_str(post);
    s
}

fn options(max_depth: Option<u32>) -> parser::ParseOptions {
    let mut o = parser::ParseOptions::default();
    if let Some(d) = max_depth {
        o.max_depth = d;
    }
    o
}

/// Child mode: parse case `i` on a thread with `stack` bytes; print the
/// error (if any) and exit 0. A stack overflow kills the process instead.
fn probe(i: usize, stack: usize, max_depth: Option<u32>) -> ExitCode {
    let src = source(i);
    let opts = options(max_depth);
    let r = std::thread::Builder::new()
        .stack_size(stack)
        .spawn(move || {
            let mut ctx = parser::ParseContext::with_options(opts);
            match ctx.parse(&src) {
                Ok(u) => {
                    // the tree must also be droppable on this stack
                    drop(u);
                    String::from("ok")
                }
                Err(e) => e.render(),
            }
        })
        .unwrap()
        .join();
    match r {
        Ok(msg) => {
            println!("{msg}");
            ExitCode::SUCCESS
        }
        Err(_) => ExitCode::FAILURE,
    }
}

fn runs(exe: &str, i: usize, stack: usize, max_depth: Option<u32>) -> Option<String> {
    let mut c = Command::new(exe);
    c.arg("--probe").arg(i.to_string()).arg(stack.to_string());
    if let Some(d) = max_depth {
        c.arg(d.to_string());
    }
    let out = c.stderr(Stdio::null()).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--probe") {
        let i = args[2].parse().unwrap();
        let stack = args[3].parse().unwrap();
        let depth = args.get(4).map(|d| d.parse().unwrap());
        return probe(i, stack, depth);
    }
    let max_depth: Option<u32> = args.get(1).map(|d| d.parse().expect("MAX_DEPTH"));
    let depth = max_depth.unwrap_or(parser::ParseOptions::default().max_depth);
    let exe = &args[0];
    println!("max_depth = {depth}");
    println!(
        "{:<18} {:>9} {:>11}  result",
        "case", "stack", "bytes/level"
    );
    let mut worst = 0;
    for (i, case) in CASES.iter().enumerate() {
        let (mut lo, mut hi) = (4096usize, 64 << 20);
        let Some(mut msg) = runs(exe, i, hi, max_depth) else {
            println!("{:<18} overflows even with {} bytes", case.0, hi);
            continue;
        };
        while hi - lo > 512 {
            let mid = (lo + hi) / 2;
            match runs(exe, i, mid, max_depth) {
                Some(m) => {
                    hi = mid;
                    msg = m;
                }
                None => lo = mid,
            }
        }
        worst = worst.max(hi);
        println!(
            "{:<18} {:>9} {:>11}  {}",
            case.0,
            hi,
            hi / depth as usize,
            msg.chars().take(40).collect::<String>()
        );
    }
    println!("worst: {worst} bytes");
    ExitCode::SUCCESS
}
