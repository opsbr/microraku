//! Print the S-expression dump of a Raku file (or of `-e` code).
//!
//! `cargo run -p parser --features dump --example dump -- FILE`
//! `cargo run -p parser --features dump --example dump -- -e 'say 1 + 2'`

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let src = match args.as_slice() {
        [flag, code] if flag == "-e" => code.clone(),
        [file] => match std::fs::read_to_string(file) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{file}: {e}");
                return ExitCode::FAILURE;
            }
        },
        _ => {
            eprintln!("usage: dump FILE | dump -e CODE");
            return ExitCode::FAILURE;
        }
    };
    match parser::parse(&src) {
        Ok(u) => {
            println!("{}", parser::dump::dump_unit(&u));
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!(
                "{}{}",
                e.render(),
                if e.is_incomplete() {
                    " (incomplete)"
                } else {
                    ""
                }
            );
            ExitCode::FAILURE
        }
    }
}
