//! Lists of test ids: `flaky-tests.txt` and `known-divergences.txt`.
//!
//! One entry per line; a comment starts with `#` at the beginning of a line
//! or after whitespace (so `spec:t/spec/a.raku#3` is an id, not a comment).
//!
//! Test ids have the form `<suite>:<file>`, `<suite>:<file>#<description>`
//! or `<suite>:<file>#<n>`, for example `spec:t/spec/timer.raku#fires once`,
//! `spec:t/spec/basic.raku#3`, `roast:S02-types/array.t#12`,
//! `difftest:t/diff/hash.raku`, `unit:gc:heap::tests::grows`. A test in a
//! TAP file has both a description id and a number id; listing the
//! description is preferred because numbers shift when a test is added above
//! it. An entry matches an id when it is equal to it, when it names the file
//! and the id is a test in that file (`spec:t/spec/a.raku` covers
//! `spec:t/spec/a.raku#3`), or when it ends in `*` and is a prefix of the id.
//! The `<suite>:` part of an entry may be omitted.

use std::io;
use std::path::Path;

/// A parsed id list.
#[derive(Clone, Debug, Default)]
pub struct IdList {
    entries: Vec<String>,
}

impl IdList {
    /// Parses the list text.
    pub fn parse(text: &str) -> IdList {
        let entries = text
            .lines()
            .filter_map(|line| {
                let id = strip_comment(line).trim();
                (!id.is_empty()).then(|| id.to_string())
            })
            .collect();
        IdList { entries }
    }

    /// Loads a list file; a missing file is an empty list.
    pub fn load(path: &Path) -> io::Result<IdList> {
        Ok(crate::util::read_optional(path)?
            .map(|t| IdList::parse(&t))
            .unwrap_or_default())
    }

    /// The entries in file order.
    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    /// True if any entry matches the test id `<suite>:<id>`.
    pub fn matches(&self, suite: &str, id: &str) -> bool {
        let full = format!("{suite}:{id}");
        self.entries
            .iter()
            .any(|e| entry_matches(e, &full) || entry_matches(e, id))
    }
}

fn entry_matches(entry: &str, id: &str) -> bool {
    if let Some(prefix) = entry.strip_suffix('*') {
        return id.starts_with(prefix);
    }
    id == entry
        || id
            .strip_prefix(entry)
            .is_some_and(|rest| rest.starts_with('#'))
}

fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
            return &line[..i];
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "# Tests whose failure never blocks the gate.
spec:t/spec/timer.raku#3   # races the virtual clock
spec:t/spec/whole.raku
t/diff/no-suite.raku       # suite omitted
unit:gc:*                  # wildcard
";

    #[test]
    fn parses_entries_and_comments() {
        let l = IdList::parse(LIST);
        assert_eq!(
            l.entries(),
            [
                "spec:t/spec/timer.raku#3",
                "spec:t/spec/whole.raku",
                "t/diff/no-suite.raku",
                "unit:gc:*"
            ]
        );
    }

    #[test]
    fn matching_rules() {
        let l = IdList::parse(LIST);
        assert!(l.matches("spec", "t/spec/timer.raku#3"));
        assert!(!l.matches("spec", "t/spec/timer.raku#4"));
        assert!(!l.matches("spec", "t/spec/timer.raku"));
        assert!(l.matches("spec", "t/spec/whole.raku"));
        assert!(l.matches("spec", "t/spec/whole.raku#9"));
        assert!(!l.matches("spec", "t/spec/whole.raku.bak"));
        assert!(!l.matches("roast", "t/spec/whole.raku"));
        assert!(l.matches("difftest", "t/diff/no-suite.raku"));
        assert!(l.matches("unit", "gc:heap::tests::grows"));
        assert!(!l.matches("unit", "vm-core:x"));
    }

    #[test]
    fn description_ids() {
        let l = IdList::parse("spec:t/spec/timer.raku#fires once after 500ms  # races\n");
        assert_eq!(
            l.entries(),
            ["spec:t/spec/timer.raku#fires once after 500ms"]
        );
        assert!(l.matches("spec", "t/spec/timer.raku#fires once after 500ms"));
        assert!(!l.matches("spec", "t/spec/timer.raku#fires once"));
        assert!(!l.matches("spec", "t/spec/timer.raku"));
    }

    #[test]
    fn empty_and_missing() {
        assert!(IdList::parse("").entries().is_empty());
        let l = IdList::load(Path::new("/nonexistent/flaky-tests.txt")).unwrap();
        assert!(!l.matches("spec", "x"));
    }
}
