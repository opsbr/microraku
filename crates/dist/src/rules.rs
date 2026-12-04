//! The shape rules for names, auths, registry paths and `provides` that the
//! index filter (`pkg`), `pkg check` and the lock reader share (ADR 0013,
//! "Index, filtering, versions", with the phase-2 changes).
//!
//! Every function returns `Err` with a short reason that callers prefix
//! with what they were checking.

use crate::version::printable;

/// The prefix every MicroRaku distribution and module name has.
pub const MICRORAKU_PREFIX: &str = "MicroRaku::";
/// Modules built into MicroRaku (the prelude's); never fetched.
pub const BUILTIN_MODULES: &[&str] = &["Test", "Board", "GC"];
/// File extensions a module file may have, in Rakudo's search order.
pub const MODULE_EXTENSIONS: &[&str] = &[".rakumod", ".pm6", ".pm"];

const MAX_NAME: usize = 256;
const MAX_AUTH: usize = 128;
const MAX_PATH: usize = 512;
const MAX_PROVIDES_PATH: usize = 256;
/// Most modules one distribution may provide.
pub const MAX_PROVIDES: usize = 256;

/// One identifier of a long name: `[A-Za-z_][A-Za-z0-9_]*`, with `-` or
/// `'` allowed between word characters when a letter or `_` follows
/// (Raku's identifiers, ASCII only).
fn is_identifier(s: &str) -> bool {
    let b = s.as_bytes();
    if b.is_empty() || !(b[0].is_ascii_alphabetic() || b[0] == b'_') {
        return false;
    }
    let mut i = 1;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_alphanumeric() || c == b'_' {
            i += 1;
        } else if (c == b'-' || c == b'\'')
            && i + 1 < b.len()
            && (b[i + 1].is_ascii_alphabetic() || b[i + 1] == b'_')
        {
            i += 2;
        } else {
            return false;
        }
    }
    true
}

/// A module or distribution name: identifiers joined by `::`.
pub fn is_module_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_NAME && s.split("::").all(is_identifier)
}

/// A `MicroRaku::` name with at least one part after the prefix.
pub fn is_microraku_name(s: &str) -> bool {
    s.strip_prefix(MICRORAKU_PREFIX)
        .is_some_and(|rest| !rest.is_empty())
        && is_module_name(s)
}

/// `Test`, `Board` or `GC`.
pub fn is_builtin_module(s: &str) -> bool {
    BUILTIN_MODULES.contains(&s)
}

/// `zef:` followed by `[A-Za-z0-9._-]+`.
pub fn check_auth(s: &str) -> Result<(), String> {
    let Some(user) = s.strip_prefix("zef:") else {
        return Err(format!(
            "auth '{}' is not of the form zef:NAME",
            printable(s)
        ));
    };
    if user.is_empty()
        || s.len() > MAX_AUTH
        || !user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(format!(
            "auth '{}' is not of the form zef:NAME",
            printable(s)
        ));
    }
    Ok(())
}

fn is_path_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')
}

fn is_lower_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// 40 lowercase hex digits.
pub fn is_sha1_hex(s: &str) -> bool {
    is_lower_hex(s, 40)
}

/// 64 lowercase hex digits.
pub fn is_sha256_hex(s: &str) -> bool {
    is_lower_hex(s, 64)
}

/// A registry `path`: `/`-separated components of `[A-Za-z0-9_.-]`, none
/// `.` or `..`, at least two, the last `<40 hex>.tar.gz` (the tarball's
/// SHA-1, its content address).
pub fn check_dist_path(p: &str) -> Result<(), String> {
    let bad = || {
        Err(format!(
            "registry path '{}' is not of the form X/YZ/.../<sha1>.tar.gz",
            printable(p)
        ))
    };
    if p.is_empty() || p.len() > MAX_PATH {
        return bad();
    }
    let comps: Vec<&str> = p.split('/').collect();
    if comps.len() < 2 {
        return bad();
    }
    for c in &comps {
        if c.is_empty() || *c == "." || *c == ".." || !c.bytes().all(is_path_char) {
            return bad();
        }
    }
    match comps.last().and_then(|f| f.strip_suffix(".tar.gz")) {
        Some(sha) if is_sha1_hex(sha) => Ok(()),
        _ => bad(),
    }
}

/// The SHA-1 a registry path names (its basename without `.tar.gz`).
/// Only meaningful for a path that passed [`check_dist_path`].
pub fn path_sha1(p: &str) -> &str {
    let base = p.rsplit('/').next().unwrap_or(p);
    base.strip_suffix(".tar.gz").unwrap_or(base)
}

/// Device names Windows reserves in every directory, with any extension.
const WINDOWS_RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// A `provides` path: relative, `/`-separated, components of
/// `[A-Za-z0-9_.-]` (none empty, `.`, `..`, starting with `-`, ending with
/// `.`, or a Windows device name), ending in `.rakumod`, `.pm6` or `.pm`.
pub fn check_provides_path(p: &str) -> Result<(), String> {
    let bad = |why: &str| Err(format!("provides path '{}' {why}", printable(p)));
    if p.is_empty() || p.len() > MAX_PROVIDES_PATH {
        return bad("is empty or too long");
    }
    if !p.bytes().all(|b| is_path_char(b) || b == b'/') {
        return bad("may contain only A-Z a-z 0-9 _ . - and /");
    }
    if p.starts_with('/') {
        return bad("is absolute");
    }
    for c in p.split('/') {
        if c.is_empty() || c == "." || c == ".." {
            return bad("has an empty, '.' or '..' component");
        }
        if c.starts_with('-') || c.ends_with('.') {
            return bad("has a component starting with '-' or ending with '.'");
        }
        let stem = c.split('.').next().unwrap_or(c).to_ascii_lowercase();
        if WINDOWS_RESERVED.contains(&stem.as_str()) {
            return bad("uses a name Windows reserves");
        }
    }
    if !MODULE_EXTENSIONS.iter().any(|e| p.ends_with(e)) {
        return bad("does not end in .rakumod, .pm6 or .pm");
    }
    Ok(())
}

/// A distribution's `provides` (module name → path, in any order):
/// non-empty, at most [`MAX_PROVIDES`] modules, every module a `MicroRaku::`
/// name that is the distribution's name or starts with it plus `::` (so a
/// module name belongs to the distribution named after it), every path
/// valid, no two modules with the same name, and no two paths equal when
/// case is ignored (they would collide on macOS and Windows).
pub fn check_provides(dist_name: &str, provides: &[(String, String)]) -> Result<(), String> {
    if provides.is_empty() {
        return Err("provides is empty".into());
    }
    if provides.len() > MAX_PROVIDES {
        return Err(format!("provides has more than {MAX_PROVIDES} modules"));
    }
    let own = format!("{dist_name}::");
    let mut modules = std::collections::HashSet::new();
    let mut folded = std::collections::HashSet::new();
    for (m, p) in provides {
        if !is_microraku_name(m) || is_builtin_module(m) {
            return Err(format!(
                "provides module '{}' is not a MicroRaku:: name",
                printable(m)
            ));
        }
        if m != dist_name && !m.starts_with(&own) {
            return Err(format!(
                "provides module {m} is outside the distribution's namespace ({dist_name} or {dist_name}::...)"
            ));
        }
        check_provides_path(p)?;
        if !modules.insert(m.as_str()) {
            return Err(format!("provides lists {m} twice"));
        }
        if !folded.insert(p.to_ascii_lowercase()) {
            return Err(format!(
                "provides path {p} collides with another one when case is ignored"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for ok in [
            "Foo",
            "MicroRaku::Led",
            "MicroRaku::Timing::Ticks",
            "A::b-c",
            "X::it's",
            "_x",
        ] {
            assert!(is_module_name(ok), "{ok}");
        }
        for bad in [
            "",
            "Foo::",
            "::Foo",
            "Foo:::Bar",
            "Foo::-x",
            "Foo-",
            "1x",
            "Foo Bar",
            "Fö",
        ] {
            assert!(!is_module_name(bad), "{bad}");
        }
        assert!(is_microraku_name("MicroRaku::Led"));
        assert!(!is_microraku_name("MicroRaku"));
        assert!(!is_microraku_name("MicroRaku::"));
        assert!(!is_microraku_name("Microraku::Led"));
    }

    #[test]
    fn auths() {
        assert!(check_auth("zef:microraku").is_ok());
        assert!(check_auth("zef:amano.kenji").is_ok());
        for bad in ["", "zef:", "github:x", "zef:a b", "zef:a/b", "zef:<x>"] {
            assert!(check_auth(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn dist_paths() {
        let sha = "0123456789abcdef0123456789abcdef01234567";
        assert!(check_dist_path(&format!("M/IC/MICRORAKU_LED/{sha}.tar.gz")).is_ok());
        assert!(check_dist_path(&format!("A/CM/{sha}.tar.gz")).is_ok());
        assert_eq!(path_sha1(&format!("A/CM/{sha}.tar.gz")), sha);
        for bad in [
            format!("{sha}.tar.gz"),
            format!("/A/CM/{sha}.tar.gz"),
            format!("A/../{sha}.tar.gz"),
            format!("A/./{sha}.tar.gz"),
            format!("A//{sha}.tar.gz"),
            format!("A/CM/{}.tar.gz", sha.to_uppercase()),
            format!("A/CM/{sha}.tgz"),
            format!("A:B/CM/{sha}.tar.gz"),
            format!("A\\B/{sha}.tar.gz"),
        ] {
            assert!(check_dist_path(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn provides_paths() {
        for ok in [
            "lib/MicroRaku/Led.rakumod",
            "lib/X.pm6",
            "lib/X.pm",
            "Led.rakumod",
        ] {
            assert!(check_provides_path(ok).is_ok(), "{ok}");
        }
        for bad in [
            "/lib/X.rakumod",
            "lib/../X.rakumod",
            "lib/./X.rakumod",
            "lib//X.rakumod",
            "lib\\X.rakumod",
            "C:/X.rakumod",
            "lib/X.raku",
            "lib/X.rakumod/",
            "lib/con.rakumod",
            "lib/Aux/X.rakumod",
            "lib/-x/X.rakumod",
            "lib/x./X.rakumod",
            "lib/X Y.rakumod",
            "lib/*.rakumod",
            "lib/X\0.rakumod",
        ] {
            assert!(check_provides_path(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn provides_tables() {
        let p = |v: &[(&str, &str)]| -> Vec<(String, String)> {
            v.iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect()
        };
        let d = "MicroRaku::Timing";
        assert!(check_provides(
            d,
            &p(&[
                ("MicroRaku::Timing", "lib/T.rakumod"),
                ("MicroRaku::Timing::Ticks", "lib/T/Ticks.rakumod")
            ])
        )
        .is_ok());
        assert!(check_provides(d, &[]).is_err());
        assert!(check_provides(d, &p(&[("MicroRaku::Other", "lib/O.rakumod")])).is_err());
        assert!(check_provides(d, &p(&[("MicroRaku::TimingX", "lib/O.rakumod")])).is_err());
        assert!(check_provides(d, &p(&[("Test", "lib/Test.rakumod")])).is_err());
        assert!(check_provides(
            d,
            &p(&[
                ("MicroRaku::Timing", "lib/a.rakumod"),
                ("MicroRaku::Timing::A", "lib/A.rakumod")
            ])
        )
        .is_err());
    }
}
