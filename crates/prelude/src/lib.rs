//! `prelude`: microraku builtins written in Raku, embedded as text.
//!
//! Every builtin that calls a closure (`map`, `grep`, `first`, `sort` with
//! a comparator, `reduce`, ...) lives here, plus the slow paths natives hand
//! over to when they meet user code (an object with its own `gist`), the
//! metaoperator helpers, Supplies and `react`/`whenever`, and the `Board`,
//! `GC` and `Test` modules.
//!
//! The host compiles these files at start-up (`port-host`; with
//! `MICRORAKU_PRELUDE_DIR` set it reads them from disk so editing the prelude
//! needs no Rust rebuild). For a board they are compiled on the host into a
//! bytecode image (`microraku --compile-prelude`) and placed in flash.
#![no_std]

/// One prelude source file.
pub struct Source {
    /// File name (relative to `crates/prelude/raku/`).
    pub name: &'static str,
    /// Raku source text.
    pub text: &'static str,
}

/// The prelude sources, in load order: each may use what earlier ones
/// export.
pub const SOURCES: &[Source] = &[
    Source {
        name: "core.raku",
        text: include_str!("../raku/core.raku"),
    },
    Source {
        name: "Board.raku",
        text: include_str!("../raku/Board.raku"),
    },
    Source {
        name: "GC.raku",
        text: include_str!("../raku/GC.raku"),
    },
    Source {
        name: "Test.raku",
        text: include_str!("../raku/Test.raku"),
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_are_embedded_in_load_order() {
        assert_eq!(SOURCES[0].name, "core.raku");
        assert!(SOURCES.iter().all(|s| !s.text.is_empty()));
        // The Board and Test modules are compiled after the core they use.
        let t = SOURCES.iter().position(|s| s.name == "Test.raku");
        assert_eq!(t, Some(SOURCES.len() - 1));
        assert!(SOURCES[t.unwrap()].text.contains("unit module Test;"));
        let b = SOURCES.iter().position(|s| s.name == "Board.raku");
        assert!(b.is_some_and(|b| b > 0));
        assert!(SOURCES[b.unwrap()].text.contains("unit module Board;"));
        let g = SOURCES.iter().position(|s| s.name == "GC.raku");
        assert!(g.is_some_and(|g| g > 0));
        assert!(SOURCES[g.unwrap()].text.contains("unit module GC;"));
    }
}
