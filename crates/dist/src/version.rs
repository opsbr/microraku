//! Distribution versions and version specs (ADR 0013, "Index, filtering,
//! versions").
//!
//! A [`Version`] is what a MicroRaku distribution declares: numeric parts
//! separated by `.` (`1`, `0.2.0`, `1.10`). Comparison pads the shorter one
//! with zeros, so `1.2` equals `1.2.0` (Rakudo's `cmp` says `Same`), but the
//! text is kept as written: identities print `1.2.0`, never a normalised
//! form, because the zef ecosystem keys uploads by the exact string.
//!
//! A [`VersionSpec`] is what a dependency or a `use ...:ver<>` asks for:
//! parts that are numbers or `*`, an optional trailing `+`, or a lone `*`.
//! It has two matchers:
//!
//! * [`VersionSpec::accepts_rakudo`]: Rakudo's `Version.ACCEPTS`, a prefix
//!   match (`1.2` accepts `1.2.3`); used for `use Foo:ver<...>`.
//! * [`VersionSpec::accepts_zef`]: zef's dependency matcher, which pads the
//!   shorter of spec and candidate with zeros first (`1.2` does not accept
//!   `1.2.3`, and `1.*` does not accept `1.2.3`, because the spec becomes
//!   `1.*.0`); used for META6.json `depends`.
//!
//! Both are checked against `t/pkg/versions.tsv`, a table generated with
//! Rakudo 2026.09 (`tools/pkg-versions-table.raku`).

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};

/// Longest version text accepted.
const MAX_TEXT: usize = 64;
/// Most parts accepted.
const MAX_PARTS: usize = 16;
/// Most digits in one part (keeps every part within `u64`).
const MAX_DIGITS: usize = 18;

/// A numeric distribution version (`N(.N)*`), with its text as written.
#[derive(Clone, Debug)]
pub struct Version {
    parts: Vec<u64>,
    text: String,
}

impl Version {
    /// Parses a distribution version: numeric parts separated by `.`, no
    /// leading zeros (`01`), no `v` prefix, no letters, `*` or `+`.
    pub fn parse(s: &str) -> Result<Version, String> {
        let bad = |why: &str| Err(format!("invalid version '{}': {why}", printable(s)));
        if s.is_empty() {
            return bad("empty");
        }
        if s.len() > MAX_TEXT {
            return bad("too long");
        }
        let mut parts = Vec::new();
        for p in s.split('.') {
            if p.is_empty() {
                return bad("empty part");
            }
            if !p.bytes().all(|b| b.is_ascii_digit()) {
                return bad("parts must be numbers (MicroRaku packages use N.N.N versions)");
            }
            if p.len() > 1 && p.starts_with('0') {
                return bad("a part has a leading zero");
            }
            if p.len() > MAX_DIGITS {
                return bad("a part is too large");
            }
            parts.push(
                p.parse::<u64>()
                    .map_err(|_| format!("invalid version '{s}'"))?,
            );
        }
        if parts.len() > MAX_PARTS {
            return bad("too many parts");
        }
        Ok(Version {
            parts,
            text: s.to_string(),
        })
    }

    /// The parts as written (`1.2.0` has three).
    pub fn parts(&self) -> &[u64] {
        &self.parts
    }

    /// The version as written.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Part `i`, zero beyond the written parts.
    fn part(&self, i: usize) -> u64 {
        self.parts.get(i).copied().unwrap_or(0)
    }

    /// The parts without trailing zeros (what equality compares).
    fn significant(&self) -> &[u64] {
        let mut n = self.parts.len();
        while n > 0 && self.parts[n - 1] == 0 {
            n -= 1;
        }
        &self.parts[..n]
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.significant() == other.significant()
    }
}

impl Eq for Version {}

impl Hash for Version {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.significant().hash(state);
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        let n = self.parts.len().max(other.parts.len());
        for i in 0..n {
            match self.part(i).cmp(&other.part(i)) {
                Ordering::Equal => {}
                o => return o,
            }
        }
        Ordering::Equal
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// One part of a [`VersionSpec`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpecPart {
    /// A number.
    Num(u64),
    /// `*`: any value.
    Any,
}

/// A version spec: `1.2`, `1.2+`, `1.2.*`, `*`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionSpec {
    parts: Vec<SpecPart>,
    plus: bool,
    text: String,
}

impl VersionSpec {
    /// Parses a spec: parts that are numbers or `*` separated by `.`, an
    /// optional trailing `+`; or a lone `*`. Leading zeros are accepted
    /// (`1.02` is `1.2`, as in Rakudo). Letters, a `v` prefix and Rakudo's
    /// `-` suffix are errors.
    pub fn parse(s: &str) -> Result<VersionSpec, String> {
        let bad = |why: &str| Err(format!("invalid version spec '{}': {why}", printable(s)));
        if s.is_empty() {
            return bad("empty");
        }
        if s.len() > MAX_TEXT {
            return bad("too long");
        }
        let (body, plus) = match s.strip_suffix('+') {
            Some(b) => (b, true),
            None => (s, false),
        };
        if body.is_empty() {
            return bad("nothing before '+'");
        }
        let mut parts = Vec::new();
        for p in body.split('.') {
            if p == "*" {
                parts.push(SpecPart::Any);
                continue;
            }
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return bad("parts must be numbers or '*'");
            }
            let digits = p.trim_start_matches('0');
            if digits.len() > MAX_DIGITS {
                return bad("a part is too large");
            }
            parts.push(SpecPart::Num(digits.parse::<u64>().unwrap_or(0)));
        }
        if parts.len() > MAX_PARTS {
            return bad("too many parts");
        }
        Ok(VersionSpec {
            parts,
            plus,
            text: s.to_string(),
        })
    }

    /// The spec as written.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The parts.
    pub fn parts(&self) -> &[SpecPart] {
        &self.parts
    }

    /// Whether the spec ends in `+` ("this or newer").
    pub fn plus(&self) -> bool {
        self.plus
    }

    /// Whether this is the lone `*` (anything).
    pub fn is_any(&self) -> bool {
        self.parts == [SpecPart::Any] && !self.plus
    }

    /// Whether a `*` occurs as a part of a longer spec (`1.*`, `1.2.*+`).
    pub fn has_inner_wildcard(&self) -> bool {
        !self.is_any() && self.parts.contains(&SpecPart::Any)
    }

    /// Rakudo's `Version.ACCEPTS` for numeric versions: each spec part is
    /// compared with the candidate's part (zero when the candidate is
    /// shorter, `*` matches anything); the first difference decides, true
    /// only with `+` and a greater candidate part; parts beyond the spec
    /// do not matter. `use Foo:ver<1.2>` accepts 1.2.3.
    pub fn accepts_rakudo(&self, v: &Version) -> bool {
        self.accepts_parts(&self.parts, v)
    }

    /// zef's dependency matcher: a lone `*` accepts anything; otherwise the
    /// shorter of spec and candidate is padded with zeros, then Rakudo's
    /// matcher runs. `1.2` accepts 1.2 and 1.2.0 but not 1.2.3; `1.*`
    /// does not accept 1.2.3 (the padded spec is `1.*.0`).
    pub fn accepts_zef(&self, v: &Version) -> bool {
        if self.text == "*" {
            return true;
        }
        if v.parts.len() > self.parts.len() {
            let mut padded = self.parts.clone();
            padded.resize(v.parts.len(), SpecPart::Num(0));
            self.accepts_parts(&padded, v)
        } else {
            // A shorter candidate is padded by `Version::part`.
            self.accepts_parts(&self.parts, v)
        }
    }

    fn accepts_parts(&self, parts: &[SpecPart], v: &Version) -> bool {
        for (i, p) in parts.iter().enumerate() {
            let SpecPart::Num(n) = *p else { continue };
            let c = v.part(i);
            if c != n {
                return self.plus && c > n;
            }
        }
        true
    }
}

impl fmt::Display for VersionSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// `s` for an error message: at most 80 characters, control characters
/// replaced, so a hostile string cannot garble a terminal.
pub(crate) fn printable(s: &str) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i == 80 {
            out.push_str("...");
            break;
        }
        out.push(if c.is_control() { '?' } else { c });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn parses_numeric_versions_only() {
        assert_eq!(v("1.2.3").parts(), &[1, 2, 3]);
        assert_eq!(v("0").parts(), &[0]);
        assert_eq!(v("1.10").as_str(), "1.10");
        for bad in [
            "",
            "v1.2",
            "1.2.3-beta",
            "1..2",
            ".1",
            "1.",
            "1.2*",
            "1.2+",
            "01.2",
            "1.02",
            "6.c",
            "1 .2",
            "１.２",
            "1234567890123456789",
        ] {
            assert!(Version::parse(bad).is_err(), "{bad} should be rejected");
        }
        assert!(Version::parse("1.".repeat(17).trim_end_matches('.')).is_err());
    }

    #[test]
    fn equality_ignores_trailing_zeros_and_keeps_text() {
        assert_eq!(v("1.2"), v("1.2.0"));
        assert_eq!(v("1.2.0").to_string(), "1.2.0");
        assert!(v("1.10") > v("1.9"));
        assert!(v("0.9.9") < v("1"));
        let mut set = std::collections::HashSet::new();
        set.insert(v("1.0"));
        assert!(set.contains(&v("1")));
    }

    #[test]
    fn spec_parsing() {
        let s = VersionSpec::parse("1.2.*+").unwrap();
        assert!(s.plus() && s.has_inner_wildcard());
        assert!(VersionSpec::parse("*").unwrap().is_any());
        assert!(!VersionSpec::parse("*").unwrap().has_inner_wildcard());
        assert!(VersionSpec::parse("1.02")
            .unwrap()
            .accepts_rakudo(&v("1.2")));
        for bad in ["", "+", "v1", "1.2-", "1.2.+", "1..2", "a.b", "1.2++"] {
            assert!(VersionSpec::parse(bad).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn matches_the_rakudo_generated_table() {
        let table = include_str!("../../../t/pkg/versions.tsv");
        let mut rows = 0;
        for line in table.lines() {
            if line.starts_with('#') || line.is_empty() {
                continue;
            }
            let f: Vec<&str> = line.split('\t').collect();
            if f[0] == "cmp" {
                let want = match f[3] {
                    "Less" => Ordering::Less,
                    "Same" => Ordering::Equal,
                    "More" => Ordering::Greater,
                    o => panic!("bad order {o}"),
                };
                assert_eq!(v(f[1]).cmp(&v(f[2])), want, "{line}");
                assert_eq!(v(f[1]) == v(f[2]), want == Ordering::Equal, "{line}");
            } else {
                let spec = VersionSpec::parse(f[1]).unwrap();
                let cand = v(f[0]);
                assert_eq!(spec.accepts_rakudo(&cand), f[2] == "True", "rakudo: {line}");
                assert_eq!(spec.accepts_zef(&cand), f[3] == "True", "zef: {line}");
            }
            rows += 1;
        }
        assert!(rows > 600, "the table has {rows} rows");
    }

    #[test]
    fn documented_quirks() {
        let s = |t: &str| VersionSpec::parse(t).unwrap();
        // zef pads the spec: 1.* is 1.*.0 against 1.2.3.
        assert!(!s("1.*").accepts_zef(&v("1.2.3")));
        assert!(s("1.*").accepts_rakudo(&v("1.2.3")));
        assert!(!s("1.2").accepts_zef(&v("1.2.3")));
        assert!(s("1.2").accepts_zef(&v("1.2.0")));
        assert!(s("1.2+").accepts_zef(&v("2.0")));
    }
}
