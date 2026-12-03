//! The project: its root, its `META6.json` (the manifest), its
//! `microraku.lock` and its `.microraku/` cache (ADR 0013, "Project
//! files").
//!
//! `pkg` reads and writes only `depends` and the `microraku` object of the
//! manifest; it keeps every other key, the key order and number spellings,
//! and rewrites the file with two-space indentation and a final newline,
//! atomically.

use std::fs::File;
use std::path::{Path, PathBuf};

use dist::{rules, Lock, CACHE_DIR, DISTS_DIR, MANIFEST_FILE};

use crate::deps::{parse_dep_string, parse_depends, Dep, DepSpec};
use crate::json::{self, Value};

/// Largest META6.json read.
const MAX_MANIFEST: u64 = 1024 * 1024;

/// A project's META6.json.
#[derive(Clone, Debug)]
pub struct Manifest {
    /// Its path.
    pub path: PathBuf,
    /// Its contents (an object).
    pub value: Value,
}

/// Reads a JSON file of at most `limit` bytes.
pub fn read_json(path: &Path, limit: u64) -> Result<Value, String> {
    use std::io::Read;
    let f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    f.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() as u64 > limit {
        return Err(format!("{}: larger than {limit} bytes", path.display()));
    }
    json::parse_bytes(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

impl Manifest {
    /// Reads `root/META6.json`, if it exists.
    pub fn read(root: &Path) -> Result<Option<Manifest>, String> {
        let path = root.join(MANIFEST_FILE);
        if !path.exists() {
            return Ok(None);
        }
        let value = read_json(&path, MAX_MANIFEST)?;
        if !matches!(value, Value::Object(_)) {
            return Err(format!("{}: not a JSON object", path.display()));
        }
        Ok(Some(Manifest { path, value }))
    }

    /// A minimal application manifest for a new project in `root`.
    pub fn new_minimal(root: &Path, self_version: &str) -> Manifest {
        let name = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "app".into());
        Manifest {
            path: root.join(MANIFEST_FILE),
            value: Value::Object(vec![
                ("name".into(), json::string(&name)),
                ("version".into(), json::string("0.0.1")),
                ("description".into(), json::string("")),
                ("provides".into(), Value::Object(vec![])),
                ("depends".into(), Value::Array(vec![])),
                (
                    "microraku".into(),
                    Value::Object(vec![("min-version".into(), json::string(self_version))]),
                ),
            ]),
        }
    }

    /// The project's dependencies (built-ins included).
    pub fn depends(&self) -> Result<Vec<Dep>, String> {
        parse_depends("META6.json", self.value.get("depends"))
    }

    /// The MicroRaku dependencies.
    pub fn package_depends(&self) -> Result<Vec<DepSpec>, String> {
        Ok(self
            .depends()?
            .into_iter()
            .filter_map(|d| match d {
                Dep::Pkg(s) => Some(s),
                Dep::Builtin(_) => None,
            })
            .collect())
    }

    /// `microraku.trust`: the auths the project trusts besides the
    /// official one.
    pub fn trust(&self) -> Result<Vec<String>, String> {
        let Some(t) = self.value.get("microraku").and_then(|m| m.get("trust")) else {
            return Ok(Vec::new());
        };
        let Some(items) = t.as_array() else {
            return Err("META6.json: microraku.trust must be an array of auths".into());
        };
        items
            .iter()
            .map(|v| {
                let a = v
                    .as_str()
                    .ok_or("META6.json: microraku.trust must be an array of auths")?;
                rules::check_auth(a).map_err(|e| format!("META6.json: microraku.trust: {e}"))?;
                Ok(a.to_string())
            })
            .collect()
    }

    /// Adds `auth` to `microraku.trust` (creating it); false if present.
    pub fn add_trust(&mut self, auth: &str) -> bool {
        let Value::Object(members) = &mut self.value else {
            return false;
        };
        if !members.iter().any(|(k, _)| k == "microraku") {
            members.push(("microraku".into(), Value::Object(vec![])));
        }
        let m = self.value.get_mut("microraku").expect("just added");
        if !matches!(m, Value::Object(_)) {
            *m = Value::Object(vec![]);
        }
        if m.get("trust").is_none() {
            m.set("trust", Value::Array(vec![]));
        }
        let Some(Value::Array(list)) = m.get_mut("trust") else {
            return false;
        };
        if list.iter().any(|v| v.as_str() == Some(auth)) {
            return false;
        }
        list.push(json::string(auth));
        true
    }

    /// The `depends` array to edit: the top-level array, or
    /// `runtime.requires` of the hash form (created as needed).
    fn depends_list(&mut self) -> Result<&mut Vec<Value>, String> {
        if self
            .value
            .get("depends")
            .is_none_or(|d| matches!(d, Value::Null))
        {
            self.value.set("depends", Value::Array(vec![]));
        }
        let d = self.value.get_mut("depends").expect("set above");
        if matches!(d, Value::Object(_)) {
            if d.get("runtime").is_none() {
                d.set("runtime", Value::Object(vec![]));
            }
            let r = d.get_mut("runtime").expect("set above");
            if r.get("requires").is_none() {
                r.set("requires", Value::Array(vec![]));
            }
            return match r.get_mut("requires") {
                Some(Value::Array(a)) => Ok(a),
                _ => Err("META6.json: depends.runtime.requires is not an array".into()),
            };
        }
        match d {
            Value::Array(a) => Ok(a),
            _ => Err("META6.json: depends is not an array".into()),
        }
    }

    /// The name a depends entry is for, if it is a string or spec object.
    fn entry_name(v: &Value) -> Option<String> {
        match v {
            Value::String(s) => dist::identity::split_adverbs(s).ok().map(|(n, _)| n),
            Value::Object(_) => v.get("name").and_then(Value::as_str).map(str::to_string),
            _ => None,
        }
    }

    /// Sets the dependency on `name` to `entry` (replacing the existing
    /// one in place, or appending).
    pub fn set_dependency(&mut self, name: &str, entry: &str) -> Result<(), String> {
        parse_dep_string("META6.json", entry)?;
        let list = self.depends_list()?;
        match list
            .iter_mut()
            .find(|v| Self::entry_name(v).as_deref() == Some(name))
        {
            Some(v) => *v = json::string(entry),
            None => list.push(json::string(entry)),
        }
        Ok(())
    }

    /// Removes the dependency on `name`; false if there was none.
    pub fn remove_dependency(&mut self, name: &str) -> Result<bool, String> {
        let list = self.depends_list()?;
        let before = list.len();
        list.retain(|v| Self::entry_name(v).as_deref() != Some(name));
        Ok(list.len() != before)
    }

    /// Writes the manifest back (atomically).
    pub fn write(&self) -> Result<(), String> {
        dist::lock::write_atomic(&self.path, json::to_pretty(&self.value).as_bytes())
            .map_err(|e| format!("{}: {e}", self.path.display()))
    }
}

/// The project's `.microraku/` directory, held with an exclusive lock
/// while a command changes it.
pub struct CacheDir {
    /// `root/.microraku`.
    pub dir: PathBuf,
    _lock: File,
}

/// The tag that tells backup tools the directory is a cache
/// (<https://bford.info/cachedir/>).
const CACHEDIR_TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by microraku pkg.\n# For information about cache directory tags see https://bford.info/cachedir/\n";

impl CacheDir {
    /// Creates `root/.microraku/` (ignoring itself in git, tagged as a
    /// cache) and takes its lock, waiting for another `pkg` to finish.
    ///
    /// The directory may come from a cloned repository, so nothing in it
    /// is trusted: `.microraku`, its `tmp/` and its `dists/` must be real
    /// directories owned by the user (a committed symbolic link would make
    /// `pkg` write and delete files outside the project), and the files
    /// `pkg` creates in it are never written through a link.
    pub fn open(root: &Path) -> Result<CacheDir, String> {
        let dir = root.join(CACHE_DIR);
        for d in [dir.clone(), dir.join(TMP_DIR), dir.join(DISTS_DIR)] {
            real_dir(&d)?;
        }
        for (name, text) in [(".gitignore", "*\n"), ("CACHEDIR.TAG", CACHEDIR_TAG)] {
            let p = dir.join(name);
            // create_new never follows a link (not even a dangling one).
            match File::options().write(true).create_new(true).open(&p) {
                Ok(mut f) => {
                    use std::io::Write;
                    f.write_all(text.as_bytes())
                        .map_err(|e| format!("{}: {e}", p.display()))?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("{}: {e}", p.display())),
            }
        }
        let lock_path = dir.join(".lock");
        if std::fs::symlink_metadata(&lock_path).is_ok_and(|m| !m.is_file()) {
            return Err(format!(
                "{} is not a regular file (a link?); remove it",
                lock_path.display()
            ));
        }
        let f = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .map_err(|e| format!("{}: {e}", lock_path.display()))?;
        f.lock()
            .map_err(|e| format!("{}: {e}", lock_path.display()))?;
        Ok(CacheDir { dir, _lock: f })
    }

    /// Removes leftovers of interrupted commands in `tmp/`: only entries
    /// named the way [`temp_path`](crate::index::temp_path) names them.
    pub fn clean_tmp(&self) {
        if let Ok(rd) = std::fs::read_dir(self.dir.join(TMP_DIR)) {
            for e in rd.flatten() {
                if is_temp_name(&e.file_name().to_string_lossy()) {
                    crate::extract::remove_tree(&e.path());
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }
}

/// `.microraku/tmp`.
const TMP_DIR: &str = "tmp";

/// True for a name [`temp_path`](crate::index::temp_path) makes:
/// `.<tag>-<pid>-<hex>-<n>`.
fn is_temp_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix('.') else {
        return false;
    };
    let parts: Vec<&str> = rest.split('-').collect();
    let all = |s: &str, f: fn(&u8) -> bool| !s.is_empty() && s.as_bytes().iter().all(f);
    parts.len() == 4
        && all(parts[0], u8::is_ascii_lowercase)
        && all(parts[1], u8::is_ascii_digit)
        && all(parts[2], u8::is_ascii_hexdigit)
        && all(parts[3], u8::is_ascii_digit)
}

/// Makes `d` (its parent exists) unless it is there, then checks that it
/// is a real directory, not a symbolic link, owned by the current user.
fn real_dir(d: &Path) -> Result<(), String> {
    match std::fs::create_dir(d) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("{}: {e}", d.display())),
    }
    let m = std::fs::symlink_metadata(d).map_err(|e| format!("{}: {e}", d.display()))?;
    if m.file_type().is_symlink() {
        return Err(format!(
            "{} is a symbolic link: microraku pkg keeps its files in a real directory; remove the link",
            d.display()
        ));
    }
    if !m.is_dir() {
        return Err(format!("{} is not a directory; remove it", d.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // The effective uid without libc: the owner of our own process
        // directory (without /proc the check is skipped).
        if let Ok(me) = std::fs::metadata("/proc/self").map(|p| p.uid()) {
            if m.uid() != me {
                return Err(format!(
                    "{} belongs to another user; remove it",
                    d.display()
                ));
            }
        }
    }
    Ok(())
}

/// Reads the lock of `root`, if any.
pub fn read_lock(root: &Path) -> Result<Option<Lock>, String> {
    Lock::read(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(text: &str) -> Manifest {
        Manifest {
            path: PathBuf::from("META6.json"),
            value: json::parse(text).unwrap(),
        }
    }

    #[test]
    fn edits_keep_everything_else() {
        let mut m =
            manifest(r#"{"name":"app","api":1.0,"depends":["Board","MicroRaku::A"],"x":{"y":[]}}"#);
        m.set_dependency("MicroRaku::A", "MicroRaku::A:ver<1.0+>:auth<zef:microraku>")
            .unwrap();
        m.set_dependency("MicroRaku::B", "MicroRaku::B:ver<2+>")
            .unwrap();
        assert!(m.add_trust("zef:alice"));
        assert!(!m.add_trust("zef:alice"));
        assert_eq!(
            json::to_compact(&m.value),
            r#"{"name":"app","api":1.0,"depends":["Board","MicroRaku::A:ver<1.0+>:auth<zef:microraku>","MicroRaku::B:ver<2+>"],"x":{"y":[]},"microraku":{"trust":["zef:alice"]}}"#
        );
        assert!(m.remove_dependency("MicroRaku::A").unwrap());
        assert!(!m.remove_dependency("MicroRaku::A").unwrap());
        assert_eq!(m.trust().unwrap(), ["zef:alice"]);
        assert_eq!(m.package_depends().unwrap().len(), 1);
    }

    #[test]
    fn hash_form_depends() {
        let mut m = manifest(r#"{"depends":{"test":{"requires":["Test"]}}}"#);
        m.set_dependency("MicroRaku::A", "MicroRaku::A").unwrap();
        assert_eq!(
            json::to_compact(&m.value),
            r#"{"depends":{"test":{"requires":["Test"]},"runtime":{"requires":["MicroRaku::A"]}}}"#
        );
    }

    #[test]
    fn temp_names() {
        let t = crate::index::temp_path(Path::new("x"), "old");
        assert!(is_temp_name(&t.file_name().unwrap().to_string_lossy()));
        for bad in ["keep", ".old", ".old-1-2", "precious.txt", ".Old-1-a-2", ".old-1-a-2-3"] {
            assert!(!is_temp_name(bad), "{bad}");
        }
    }

    #[test]
    fn bad_trust() {
        let m = manifest(r#"{"microraku":{"trust":"zef:x"}}"#);
        assert!(m.trust().is_err());
        let m = manifest(r#"{"microraku":{"trust":["github:x"]}}"#);
        assert!(m.trust().is_err());
    }
}
