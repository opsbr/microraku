//! `microraku.lock`: the resolved packages of a project (ADR 0013,
//! "microraku.lock").
//!
//! A strict TOML subset written only by `microraku pkg`
//! ([`Lock::to_text`] is the canonical writer). The reader accepts exactly:
//! `#` comments, blank lines, `version = 1`, `key = "string"`,
//! `key = ["string", ...]` on one line, `[[package]]`,
//! `[package.provides]` with quoted keys; strings are TOML basic strings
//! with the escapes `\\ \" \n \t \uXXXX`. Unknown keys, duplicate keys and
//! a `version` other than 1 are errors.
//!
//! The lock is input from the repository, so the reader also validates
//! every value before anyone joins it into a path: names, versions, auths,
//! registry paths and hashes have their exact shapes, `sha1` is the path's
//! basename, `provides` follows [`crate::rules::check_provides`], module
//! and distribution names are unique, and every `depends` identity names a
//! locked package. Trust (which auths may appear) is the package
//! manager's check, not the reader's.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::identity::Identity;
use crate::rules;
use crate::version::{printable, Version};
use crate::{CACHE_DIR, DISTS_DIR, FILES_MANIFEST, LOCK_FILE, MANIFEST_FILE};

/// The lock format this reader understands.
pub const LOCK_VERSION: u32 = 1;
/// Largest lock file read.
const MAX_LOCK_BYTES: u64 = 4 * 1024 * 1024;
/// Largest installed file verified (and stored) by the package manager.
pub const MAX_MODULE_BYTES: u64 = 1024 * 1024;

/// One locked distribution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockedPackage {
    /// The distribution name (`MicroRaku::Blinky`).
    pub name: String,
    /// Its version, text as published.
    pub version: Version,
    /// Its auth (`zef:microraku`).
    pub auth: String,
    /// Its api, when the distribution sets one.
    pub api: Option<Version>,
    /// The registry path of its tarball.
    pub path: String,
    /// The tarball's SHA-1 (= the basename of `path`).
    pub sha1: String,
    /// The tarball's SHA-256; also the name of its directory under
    /// `.microraku/dists/`.
    pub sha256: String,
    /// `microraku.min-version` of the distribution.
    pub min_version: Version,
    /// Canonical identities of the locked packages it depends on, sorted.
    pub depends: Vec<String>,
    /// Module name → path inside the distribution, sorted by module.
    pub provides: Vec<(String, String)>,
}

impl LockedPackage {
    /// The canonical identity: `Name:ver<V>:auth<A>` plus `:api<X>` when set.
    pub fn identity(&self) -> String {
        Identity {
            name: self.name.clone(),
            ver: Some(self.version.to_string()),
            auth: Some(self.auth.clone()),
            api: self.api.as_ref().map(|a| a.to_string()),
        }
        .to_string()
    }

    /// `root/.microraku/dists/<sha256>`: where the package is installed.
    pub fn dir(&self, root: &Path) -> PathBuf {
        root.join(CACHE_DIR).join(DISTS_DIR).join(&self.sha256)
    }

    /// The path of `module` inside the package, if it provides it.
    pub fn module_path(&self, module: &str) -> Option<&str> {
        self.provides
            .iter()
            .find(|(m, _)| m == module)
            .map(|(_, p)| p.as_str())
    }

    /// Checks that the package is installed under `root` and unchanged:
    /// the directory's file list (written when the package was stored)
    /// names `META6.json` and every `provides` file, each a regular file
    /// whose SHA-256 matches. The compiler may call this before reading
    /// package files; `pkg install` calls it to repair a damaged cache.
    pub fn verify_installed(&self, root: &Path) -> Result<(), String> {
        let dir = self.dir(root);
        let what = format!("{} {}", self.name, self.version);
        if !dir.is_dir() {
            return Err(format!(
                "{what} is in microraku.lock but not installed: run `microraku pkg install`"
            ));
        }
        // pkg keeps `.microraku`, `dists/` and each dist in real
        // directories; a link there came from somewhere else.
        let cache = root.join(CACHE_DIR);
        for d in [cache.clone(), cache.join(DISTS_DIR), dir.clone()] {
            if !std::fs::symlink_metadata(&d).is_ok_and(|m| m.is_dir()) {
                return Err(format!(
                    "{what}: {} is a symbolic link, not a directory; remove it and run `microraku pkg install`",
                    d.display()
                ));
            }
        }
        verify_files(&dir, &self.provides).map_err(|why| {
            format!(
                "{what} in {}: {why}; run `microraku pkg install` to restore it",
                dir.display()
            )
        })
    }
}

/// Checks an installed distribution directory against its file list
/// ([`FILES_MANIFEST`]): `META6.json` and every `provides` path are listed,
/// reachable without following a link, regular files of at most
/// [`MAX_MODULE_BYTES`], and have the listed SHA-256. Returns the reason
/// when not.
pub fn verify_files(dir: &Path, provides: &[(String, String)]) -> Result<(), String> {
    let list = read_limited(&dir.join(FILES_MANIFEST), 64 * 1024)
        .map_err(|e| format!("cannot read its file list ({e})"))?;
    let mut listed: HashMap<&str, &str> = HashMap::new();
    for line in list.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        match line.split_once("  ") {
            Some((hash, path)) if rules::is_sha256_hex(hash) => {
                listed.insert(path, hash);
            }
            _ => return Err("its file list is malformed".into()),
        }
    }
    let mut wanted: Vec<&str> = vec![MANIFEST_FILE];
    wanted.extend(provides.iter().map(|(_, p)| p.as_str()));
    for rel in wanted {
        let Some(hash) = listed.get(rel) else {
            return Err(format!("{rel} is not in its file list"));
        };
        let file = regular_file_under(dir, rel)?;
        match crate::sha::file_digests(&file) {
            Ok((_, sha256, _)) if sha256 == *hash => {}
            Ok(_) => return Err(format!("{rel} was changed")),
            Err(e) => return Err(format!("cannot read {rel} ({e})")),
        }
    }
    Ok(())
}

/// `dir/rel` (a `/`-separated relative path), checked component by
/// component without following links: every directory a real directory,
/// the last a regular file of at most [`MAX_MODULE_BYTES`].
pub fn regular_file_under(dir: &Path, rel: &str) -> Result<PathBuf, String> {
    let mut cur = dir.to_path_buf();
    let comps: Vec<&str> = rel.split('/').collect();
    for (i, c) in comps.iter().enumerate() {
        if c.is_empty() || *c == "." || *c == ".." {
            return Err(format!("{rel} is not a plain relative path"));
        }
        cur.push(c);
        let last = i + 1 == comps.len();
        match std::fs::symlink_metadata(&cur) {
            Err(_) => return Err(format!("{rel} is missing")),
            Ok(m) if m.file_type().is_symlink() => {
                return Err(format!("{rel} goes through a symbolic link"))
            }
            Ok(m) if !last && !m.is_dir() => return Err(format!("{rel} is missing")),
            Ok(m) if last && !m.file_type().is_file() => {
                return Err(format!("{rel} is not a regular file"))
            }
            Ok(m) if last && m.len() > MAX_MODULE_BYTES => {
                return Err(format!("{rel} is larger than {MAX_MODULE_BYTES} bytes"))
            }
            Ok(_) => {}
        }
    }
    Ok(cur)
}

/// A parsed `microraku.lock`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lock {
    /// The locked packages (sorted by name when written).
    pub packages: Vec<LockedPackage>,
}

fn read_limited(path: &Path, limit: u64) -> std::io::Result<String> {
    use std::io::Read;
    let f = std::fs::File::open(path)?;
    let mut s = String::new();
    f.take(limit + 1).read_to_string(&mut s)?;
    if s.len() as u64 > limit {
        return Err(std::io::Error::other(format!("larger than {limit} bytes")));
    }
    Ok(s)
}

/// A value on the right of `=`.
enum Val {
    Int(u64),
    Str(String),
    List(Vec<String>),
}

/// Parses a TOML basic string starting at `s[0] == '"'`; returns the value
/// and the rest after the closing quote.
fn parse_string(s: &str) -> Result<(String, &str), String> {
    let mut out = String::new();
    let mut chars = s[1..].char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Ok((out, &s[1 + i + 1..])),
            '\\' => match chars.next().map(|(_, c)| c) {
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('u') => {
                    let mut code = 0u32;
                    for _ in 0..4 {
                        let d = chars
                            .next()
                            .and_then(|(_, c)| c.to_digit(16))
                            .ok_or("bad \\u escape")?;
                        code = code * 16 + d;
                    }
                    out.push(char::from_u32(code).ok_or("bad \\u escape")?);
                }
                _ => return Err("unknown escape in a string".into()),
            },
            c if c.is_control() => return Err("control character in a string".into()),
            c => out.push(c),
        }
    }
    Err("unterminated string".into())
}

/// Skips spaces and tabs, then accepts the end of line or a `#` comment.
fn expect_end(rest: &str) -> Result<(), String> {
    let r = rest.trim_start_matches([' ', '\t']);
    if r.is_empty() || r.starts_with('#') {
        Ok(())
    } else {
        Err(format!("unexpected text '{}'", printable(r)))
    }
}

fn parse_value(s: &str) -> Result<Val, String> {
    let s = s.trim_start_matches([' ', '\t']);
    if s.starts_with('"') {
        let (v, rest) = parse_string(s)?;
        expect_end(rest)?;
        return Ok(Val::Str(v));
    }
    if let Some(mut r) = s.strip_prefix('[') {
        let mut items = Vec::new();
        loop {
            r = r.trim_start_matches([' ', '\t']);
            if let Some(rest) = r.strip_prefix(']') {
                expect_end(rest)?;
                return Ok(Val::List(items));
            }
            if !r.starts_with('"') {
                return Err("expected a string in the list".into());
            }
            let (v, rest) = parse_string(r)?;
            items.push(v);
            r = rest.trim_start_matches([' ', '\t']);
            if let Some(rest) = r.strip_prefix(',') {
                r = rest;
            } else if !r.starts_with(']') {
                return Err("expected ',' or ']' in the list".into());
            }
        }
    }
    let digits: &str = s.split([' ', '\t', '#']).next().unwrap_or("");
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) && digits.len() < 10 {
        expect_end(&s[digits.len()..])?;
        return Ok(Val::Int(digits.parse().unwrap_or(0)));
    }
    Err("expected a string, a list of strings or a number".into())
}

/// The fields of a `[[package]]` being read.
#[derive(Default)]
struct Partial {
    line: usize,
    fields: HashMap<&'static str, Val>,
    provides: Vec<(String, String)>,
    seen_provides: bool,
}

const PACKAGE_KEYS: &[&str] = &[
    "name",
    "version",
    "auth",
    "api",
    "path",
    "sha1",
    "sha256",
    "min-version",
    "depends",
];

impl Lock {
    /// Reads `root/microraku.lock`; `Ok(None)` when it does not exist.
    pub fn read(root: &Path) -> Result<Option<Lock>, String> {
        let path = root.join(LOCK_FILE);
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", path.display())),
            Ok(_) => {}
        }
        let text =
            read_limited(&path, MAX_LOCK_BYTES).map_err(|e| format!("{}: {e}", path.display()))?;
        Lock::parse(&text)
            .map(Some)
            .map_err(|e| format!("{}{e}", path.display()))
    }

    /// Parses and validates lock text. Errors start with `:LINE: ` (or
    /// `: ` for errors about the whole file) so callers can prefix a path.
    pub fn parse(text: &str) -> Result<Lock, String> {
        let mut version: Option<u64> = None;
        let mut partials: Vec<Partial> = Vec::new();
        // 0 = top level, 1 = [[package]], 2 = [package.provides]
        let mut state = 0;
        for (i, raw) in text.lines().enumerate() {
            let n = i + 1;
            let err = |e: String| format!(":{n}: {e}");
            let line = raw.trim_matches([' ', '\t', '\r']);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') {
                let header = line.split('#').next().unwrap_or("").trim_end();
                match header {
                    "[[package]]" => {
                        if version.is_none() {
                            return Err(err("`version = 1` must come first".into()));
                        }
                        partials.push(Partial {
                            line: n,
                            ..Partial::default()
                        });
                        state = 1;
                    }
                    "[package.provides]" => {
                        let Some(p) = partials.last_mut() else {
                            return Err(err("[package.provides] before any [[package]]".into()));
                        };
                        if p.seen_provides {
                            return Err(err("duplicate [package.provides]".into()));
                        }
                        p.seen_provides = true;
                        state = 2;
                    }
                    _ => return Err(err(format!("unknown table {}", printable(header)))),
                }
                continue;
            }
            if state == 2 {
                if !line.starts_with('"') {
                    return Err(err("provides keys must be quoted module names".into()));
                }
                let (key, rest) = parse_string(line).map_err(err)?;
                let rest = rest.trim_start_matches([' ', '\t']);
                let Some(rest) = rest.strip_prefix('=') else {
                    return Err(err("expected '='".into()));
                };
                let Val::Str(v) = parse_value(rest).map_err(err)? else {
                    return Err(err(format!("provides {key} must be a string")));
                };
                let p = partials.last_mut().expect("state 2 has a package");
                if p.provides.iter().any(|(k, _)| *k == key) {
                    return Err(err(format!("duplicate key \"{}\"", printable(&key))));
                }
                p.provides.push((key, v));
                continue;
            }
            let Some((key, rest)) = line.split_once('=') else {
                return Err(err("expected key = value".into()));
            };
            let key = key.trim_end_matches([' ', '\t']);
            let val = parse_value(rest).map_err(err)?;
            if state == 0 {
                if key != "version" {
                    return Err(err(format!("unknown key `{}`", printable(key))));
                }
                if version.is_some() {
                    return Err(err("duplicate key `version`".into()));
                }
                let Val::Int(v) = val else {
                    return Err(err("version must be a number".into()));
                };
                if v != LOCK_VERSION as u64 {
                    return Err(err(format!(
                        "lock format version {v} is not {LOCK_VERSION}: this MicroRaku cannot read it (upgrade microraku, or delete the lock and run `microraku pkg install`)"
                    )));
                }
                version = Some(v);
                continue;
            }
            let Some(k) = PACKAGE_KEYS.iter().find(|k| **k == key) else {
                return Err(err(format!(
                    "unknown key `{}` in [[package]]",
                    printable(key)
                )));
            };
            let p = partials.last_mut().expect("state 1 has a package");
            if p.fields.insert(k, val).is_some() {
                return Err(err(format!("duplicate key `{k}`")));
            }
        }
        if version.is_none() {
            return Err(": missing `version = 1`".into());
        }
        let mut packages = Vec::new();
        for p in partials {
            let n = p.line;
            packages.push(finish_package(p).map_err(|e| format!(":{n}: {e}"))?);
        }
        let lock = Lock { packages };
        lock.validate().map_err(|e| format!(": {e}"))?;
        Ok(lock)
    }

    /// Cross-package rules: unique names, sha256s and module names; every
    /// `depends` identity is a locked package.
    pub fn validate(&self) -> Result<(), String> {
        let mut names = HashSet::new();
        let mut shas = HashSet::new();
        let mut modules: HashMap<&str, &str> = HashMap::new();
        let ids: HashSet<String> = self.packages.iter().map(|p| p.identity()).collect();
        for p in &self.packages {
            if !names.insert(p.name.as_str()) {
                return Err(format!("{} is locked twice", p.name));
            }
            if !shas.insert(p.sha256.as_str()) {
                return Err(format!(
                    "{}: sha256 {} is used by another package",
                    p.name, p.sha256
                ));
            }
            for (m, _) in &p.provides {
                if let Some(other) = modules.insert(m, &p.name) {
                    return Err(format!(
                        "module {m} is provided by both {other} and {}",
                        p.name
                    ));
                }
            }
            for d in &p.depends {
                if !ids.contains(d) {
                    return Err(format!("{} depends on {d}, which is not locked", p.name));
                }
            }
        }
        Ok(())
    }

    /// The locked package named `name`.
    pub fn get(&self, name: &str) -> Option<&LockedPackage> {
        self.packages.iter().find(|p| p.name == name)
    }

    /// The locked package providing `module`, with the module's path.
    pub fn find_module(&self, module: &str) -> Option<(&LockedPackage, &str)> {
        self.packages
            .iter()
            .find_map(|p| p.module_path(module).map(|path| (p, path)))
    }

    /// The canonical text (packages sorted by name, keys in the order of
    /// ADR 0013, `depends` and `provides` sorted).
    pub fn to_text(&self) -> String {
        let mut pkgs: Vec<&LockedPackage> = self.packages.iter().collect();
        pkgs.sort_by(|a, b| a.name.cmp(&b.name));
        let mut s = String::from(
            "# microraku.lock: written by `microraku pkg`. Commit it; do not edit it.\nversion = 1\n",
        );
        for p in pkgs {
            s.push_str("\n[[package]]\n");
            let _ = writeln!(s, "name = {}", quote(&p.name));
            let _ = writeln!(s, "version = {}", quote(p.version.as_str()));
            let _ = writeln!(s, "auth = {}", quote(&p.auth));
            if let Some(api) = &p.api {
                let _ = writeln!(s, "api = {}", quote(api.as_str()));
            }
            let _ = writeln!(s, "path = {}", quote(&p.path));
            let _ = writeln!(s, "sha1 = {}", quote(&p.sha1));
            let _ = writeln!(s, "sha256 = {}", quote(&p.sha256));
            let _ = writeln!(s, "min-version = {}", quote(p.min_version.as_str()));
            let mut deps: Vec<&String> = p.depends.iter().collect();
            deps.sort();
            let deps: Vec<String> = deps.iter().map(|d| quote(d)).collect();
            let _ = writeln!(s, "depends = [{}]", deps.join(", "));
            s.push_str("\n[package.provides]\n");
            let mut prov: Vec<&(String, String)> = p.provides.iter().collect();
            prov.sort();
            for (m, path) in prov {
                let _ = writeln!(s, "{} = {}", quote(m), quote(path));
            }
        }
        s
    }

    /// Writes `root/microraku.lock` atomically (a temporary file in the
    /// same directory, flushed, then renamed over the old one).
    pub fn write(&self, root: &Path) -> std::io::Result<()> {
        write_atomic(&root.join(LOCK_FILE), self.to_text().as_bytes())
    }
}

/// Writes `path` atomically: `path.tmp-<pid>` is written and synced, then
/// renamed over `path`.
pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".tmp-{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let result = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// A TOML basic string.
fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn finish_package(mut p: Partial) -> Result<LockedPackage, String> {
    let mut take_str = |k: &'static str| -> Result<Option<String>, String> {
        match p.fields.remove(k) {
            None => Ok(None),
            Some(Val::Str(s)) => Ok(Some(s)),
            Some(_) => Err(format!("`{k}` must be a string")),
        }
    };
    let need = |v: Option<String>, k: &str| v.ok_or_else(|| format!("[[package]] has no `{k}`"));
    let name = need(take_str("name")?, "name")?;
    let version = need(take_str("version")?, "version")?;
    let auth = need(take_str("auth")?, "auth")?;
    let api = take_str("api")?;
    let path = need(take_str("path")?, "path")?;
    let sha1 = need(take_str("sha1")?, "sha1")?;
    let sha256 = need(take_str("sha256")?, "sha256")?;
    let min_version = need(take_str("min-version")?, "min-version")?;
    let depends = match p.fields.remove("depends") {
        Some(Val::List(l)) => l,
        Some(_) => return Err("`depends` must be a list of strings".into()),
        None => return Err("[[package]] has no `depends`".into()),
    };
    if !p.seen_provides {
        return Err(format!("{name} has no [package.provides]"));
    }
    if !rules::is_microraku_name(&name) {
        return Err(format!(
            "name '{}' is not a MicroRaku:: distribution name",
            printable(&name)
        ));
    }
    let ctx = |e: String| format!("{name}: {e}");
    let version = Version::parse(&version).map_err(ctx)?;
    rules::check_auth(&auth).map_err(ctx)?;
    let api = api.map(|a| Version::parse(&a)).transpose().map_err(ctx)?;
    rules::check_dist_path(&path).map_err(ctx)?;
    if !rules::is_sha1_hex(&sha1) {
        return Err(ctx("sha1 is not 40 lowercase hex digits".into()));
    }
    if sha1 != rules::path_sha1(&path) {
        return Err(ctx("sha1 does not match the basename of path".into()));
    }
    if !rules::is_sha256_hex(&sha256) {
        return Err(ctx("sha256 is not 64 lowercase hex digits".into()));
    }
    let min_version = Version::parse(&min_version).map_err(ctx)?;
    for d in &depends {
        let id = Identity::parse(d).map_err(ctx)?;
        if id.ver.is_none() || id.auth.is_none() || id.to_string() != *d {
            return Err(ctx(format!(
                "depends entry '{}' is not a canonical identity",
                printable(d)
            )));
        }
    }
    rules::check_provides(&name, &p.provides).map_err(ctx)?;
    Ok(LockedPackage {
        name,
        version,
        auth,
        api,
        path,
        sha1,
        sha256,
        min_version,
        depends,
        provides: p.provides,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = include_str!("../../../t/pkg/lock/example.lock");

    #[test]
    fn example_round_trips() {
        let lock = Lock::parse(EXAMPLE).unwrap();
        assert_eq!(lock.packages.len(), 2);
        let b = lock.get("MicroRaku::Blinky").unwrap();
        assert_eq!(
            b.identity(),
            "MicroRaku::Blinky:ver<0.2.0>:auth<zef:microraku>"
        );
        assert_eq!(
            b.depends,
            ["MicroRaku::Timing:ver<1.0.1>:auth<zef:microraku>:api<1>"]
        );
        let t = lock.get("MicroRaku::Timing").unwrap();
        assert_eq!(t.api.as_ref().map(|a| a.as_str()), Some("1"));
        let (p, path) = lock.find_module("MicroRaku::Timing::Ticks").unwrap();
        assert_eq!(
            (p.name.as_str(), path),
            ("MicroRaku::Timing", "lib/MicroRaku/Timing/Ticks.rakumod")
        );
        assert_eq!(
            b.dir(Path::new("/p")),
            Path::new("/p/.microraku/dists").join(&b.sha256)
        );
        assert_eq!(lock.to_text(), EXAMPLE);
        assert_eq!(Lock::parse(&lock.to_text()).unwrap(), lock);
    }

    /// The example with one line replaced (or a line appended).
    fn variant(find: &str, replace: &str) -> String {
        assert!(EXAMPLE.contains(find), "{find}");
        EXAMPLE.replacen(find, replace, 1)
    }

    #[test]
    fn reader_errors() {
        let cases: Vec<(String, &str)> = vec![
            (
                variant("version = 1", "version = 2"),
                "lock format version 2",
            ),
            (
                variant("version = 1\n", ""),
                "`version = 1` must come first",
            ),
            (
                variant(
                    "auth = \"zef:microraku\"",
                    "auth = \"zef:microraku\"\nauth = \"zef:x\"",
                ),
                "duplicate key `auth`",
            ),
            (
                variant("auth = \"zef:microraku\"", "owner = \"x\""),
                "unknown key `owner`",
            ),
            (
                variant("[package.provides]", "[package.files]"),
                "unknown table",
            ),
            (
                variant("version = \"0.2.0\"", "version = 0.2"),
                "expected a string",
            ),
            (
                variant("version = \"0.2.0\"", "version = \"0.2.0"),
                "unterminated string",
            ),
            (
                variant("version = \"0.2.0\"", "version = \"0.2.0\" x"),
                "unexpected text",
            ),
            (
                variant("version = \"0.2.0\"", "version = \"v0.2.0\""),
                "invalid version",
            ),
            (
                variant("auth = \"zef:microraku\"", "auth = \"github:x\""),
                "not of the form zef:NAME",
            ),
            (
                variant("name = \"MicroRaku::Blinky\"", "name = \"JSON::Fast\""),
                "not a MicroRaku::",
            ),
            (
                variant("sha256 = \"2b4f", "sha256 = \"../../"),
                "64 lowercase hex",
            ),
            (
                variant("sha1 = \"7b60", "sha1 = \"7b61"),
                "basename of path",
            ),
            (variant("path = \"M/IC", "path = \"../IC"), "registry path"),
            (
                variant(
                    "lib/MicroRaku/Blinky.rakumod",
                    "../../../etc/passwd.rakumod",
                ),
                "provides path",
            ),
            (
                variant("\"MicroRaku::Blinky\" = ", "\"MicroRaku::Other\" = "),
                "outside the distribution's namespace",
            ),
            (
                variant(
                    "depends = [\"MicroRaku::Timing:ver<1.0.1>:auth<zef:microraku>:api<1>\"]",
                    "depends = [\"MicroRaku::Timing:ver<9>:auth<zef:microraku>\"]",
                ),
                "which is not locked",
            ),
            (
                variant(
                    "depends = [\"MicroRaku::Timing:ver<1.0.1>:auth<zef:microraku>:api<1>\"]",
                    "depends = [\"MicroRaku::Timing\"]",
                ),
                "not a canonical identity",
            ),
            (
                variant(
                    "depends = [\"MicroRaku::Timing:ver<1.0.1>:auth<zef:microraku>:api<1>\"]",
                    "",
                ),
                "has no `depends`",
            ),
            (
                variant("min-version = \"0.1.0\"", "min-version = \"\\q\""),
                "unknown escape",
            ),
            (
                format!("{EXAMPLE}\"MicroRaku::Timing\" = \"lib/X.rakumod\"\n"),
                "duplicate key",
            ),
            (
                variant(
                    "name = \"MicroRaku::Timing\"",
                    "name = \"MicroRaku::Blinky\"",
                ),
                "outside the distribution's namespace",
            ),
            ("".to_string(), "missing `version = 1`"),
        ];
        for (text, want) in cases {
            let e = Lock::parse(&text).expect_err(want);
            assert!(e.contains(want), "want '{want}', got '{e}'");
        }
    }

    #[test]
    fn comments_and_escapes() {
        let text = EXAMPLE.replace("version = 1", "version = 1 # format\n# note");
        assert!(Lock::parse(&text).is_ok());
        assert_eq!(quote("a\"b\\c\u{1}"), "\"a\\\"b\\\\c\\u0001\"");
        let (s, rest) = parse_string("\"\\u00e9\\t\" x").unwrap();
        assert_eq!((s.as_str(), rest), ("é\t", " x"));
    }

    #[test]
    fn verify_installed_detects_changes() {
        let lock = Lock::parse(EXAMPLE).unwrap();
        let p = lock.get("MicroRaku::Blinky").unwrap();
        let root = std::env::temp_dir().join(format!("dist-verify-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let e = p.verify_installed(&root).unwrap_err();
        assert!(e.contains("not installed"), "{e}");
        let dir = p.dir(&root);
        std::fs::create_dir_all(dir.join("lib/MicroRaku")).unwrap();
        std::fs::write(dir.join("META6.json"), "{}").unwrap();
        std::fs::write(
            dir.join("lib/MicroRaku/Blinky.rakumod"),
            "unit module MicroRaku::Blinky;",
        )
        .unwrap();
        let list = format!(
            "{}  META6.json\n{}  lib/MicroRaku/Blinky.rakumod\n",
            crate::sha::sha256_hex(b"{}"),
            crate::sha::sha256_hex(b"unit module MicroRaku::Blinky;")
        );
        std::fs::write(dir.join(FILES_MANIFEST), list).unwrap();
        p.verify_installed(&root).unwrap();
        std::fs::write(dir.join("lib/MicroRaku/Blinky.rakumod"), "evil").unwrap();
        let e = p.verify_installed(&root).unwrap_err();
        assert!(e.contains("was changed"), "{e}");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
