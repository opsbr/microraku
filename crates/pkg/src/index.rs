//! The package index: the zef ecosystem's `https://360.zef.pm/`, filtered
//! to MicroRaku distributions and cached per user (ADR 0013, "Index,
//! filtering, versions", with the phase-2 changes).
//!
//! * Filtering keeps the entries whose text mentions `MicroRaku`, whose
//!   `name` starts with `MicroRaku::` and whose `microraku.min-version` is a
//!   string. Elements are only syntax-checked while scanning (see
//!   [`crate::json::ArrayStream`]); kept ones are parsed, and an element
//!   that does not parse (a duplicate key, say) is dropped with a reason
//!   instead of failing the whole index.
//! * Validation turns each kept entry into a [`Candidate`] or a
//!   [`Rejected`] entry with the reason (`pkg search --verbose` lists
//!   them).
//! * One identity (`name:ver:auth`) published at two different registry
//!   paths is not installable unless `microraku.lock` already pins one of
//!   them ([`Candidate::other_paths`]).
//! * The cache is one file, `index/360.zef.pm.json` under the per-user
//!   cache directory: `{"schema", "url", "etag", "fetched", "entries"}`,
//!   replaced atomically. A cache with another schema (a newer filter) is
//!   refetched without `If-None-Match`.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dist::{rules, Version};

use crate::deps::{parse_depends, Dep};
use crate::fetch::{is_url, Fetched, Fetcher};
use crate::json::{self, Value};
use crate::settings::Settings;

/// The default index (what zef uses).
pub const DEFAULT_INDEX: &str = "https://360.zef.pm/";
/// The default tarball mirror: the index host.
pub const DEFAULT_MIRROR: &str = "https://360.zef.pm/";
/// The version of the cache file's format and of the filter that made its
/// entries; a cache with another value is refetched in full.
pub const CACHE_SCHEMA: u32 = 1;
/// Largest index accepted.
pub const MAX_INDEX_BYTES: u64 = 64 * 1024 * 1024;
/// Largest index element kept.
pub const MAX_ELEMENT_BYTES: usize = 4 * 1024 * 1024;
/// How long `pkg search` uses a cached index without revalidating it.
pub const SEARCH_TTL: Duration = Duration::from_secs(3600);

/// An installable MicroRaku distribution from the index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// `MicroRaku::...`
    pub name: String,
    /// Its version.
    pub version: Version,
    /// Its auth.
    pub auth: String,
    /// Its api.
    pub api: Option<Version>,
    /// Registry path of the tarball.
    pub path: String,
    /// Other registry paths the index lists for the same identity.
    pub other_paths: Vec<String>,
    /// `microraku.min-version`.
    pub min_version: Version,
    /// Its dependencies.
    pub depends: Vec<Dep>,
    /// Module → path.
    pub provides: Vec<(String, String)>,
    /// `description`, or empty.
    pub description: String,
    /// `tags` (strings only).
    pub tags: Vec<String>,
}

impl Candidate {
    /// `Name:ver<V>:auth<A>[:api<X>]`.
    pub fn identity(&self) -> String {
        dist::Identity {
            name: self.name.clone(),
            ver: Some(self.version.to_string()),
            auth: Some(self.auth.clone()),
            api: self.api.as_ref().map(|a| a.to_string()),
        }
        .to_string()
    }

    /// Whether `module` is the distribution's name or one it provides.
    pub fn matches(&self, module: &str) -> bool {
        self.name == module || self.provides.iter().any(|(m, _)| m == module)
    }
}

/// A MicroRaku entry that cannot be installed, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rejected {
    /// What the entry calls itself (`dist`, or name and version).
    pub what: String,
    /// The auth, when it has a string one.
    pub auth: Option<String>,
    /// Why.
    pub reason: String,
}

/// The MicroRaku part of an index.
#[derive(Clone, Debug, Default)]
pub struct Index {
    /// Installable entries.
    pub candidates: Vec<Candidate>,
    /// MicroRaku entries that are not installable.
    pub rejected: Vec<Rejected>,
    /// Where the index came from (for messages).
    pub source: String,
}

/// Scans an index (a JSON array) and returns the MicroRaku entries as
/// values, plus reasons for kept-looking elements that did not parse.
pub fn filter(text: &str) -> Result<(Vec<Value>, Vec<Rejected>), String> {
    let mut kept = Vec::new();
    let mut broken = Vec::new();
    for (i, item) in json::ArrayStream::new(text).enumerate() {
        let span = item.map_err(|e| format!("the index is not valid JSON: {e}"))?;
        if !span.contains("MicroRaku") {
            continue;
        }
        if span.len() > MAX_ELEMENT_BYTES {
            broken.push(Rejected {
                what: format!("index element {i}"),
                auth: None,
                reason: "larger than 4 MiB".into(),
            });
            continue;
        }
        let v = match json::parse(span) {
            Ok(v) => v,
            Err(e) => {
                if span.contains("\"MicroRaku::") {
                    broken.push(Rejected {
                        what: format!("index element {i}"),
                        auth: None,
                        reason: e,
                    });
                }
                continue;
            }
        };
        let is_ours = v
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|n| n.starts_with(rules::MICRORAKU_PREFIX));
        let has_min = v
            .get("microraku")
            .and_then(|m| m.get("min-version"))
            .and_then(Value::as_str)
            .is_some();
        if is_ours && has_min {
            // The cache file nests kept entries two levels down (an object,
            // its `entries` array); keep only what it can read back.
            if v.depth() > json::MAX_DEPTH - 2 {
                broken.push(Rejected {
                    what: format!("index element {i}"),
                    auth: None,
                    reason: "nested too deeply".into(),
                });
                continue;
            }
            kept.push(v);
        }
    }
    Ok((kept, broken))
}

fn describe(v: &Value) -> (String, Option<String>) {
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let what = s("dist").unwrap_or_else(|| {
        format!(
            "{}:ver<{}>",
            s("name").unwrap_or_else(|| "?".into()),
            s("version").unwrap_or_else(|| "?".into())
        )
    });
    (what, s("auth"))
}

/// A string member, or an error naming it.
fn req_str<'a>(v: &'a Value, key: &str) -> Result<&'a str, String> {
    match v.get(key) {
        Some(Value::String(s)) => Ok(s),
        Some(other) => Err(format!("\"{key}\" is {}, not a string", other.kind())),
        None => Err(format!("no \"{key}\"")),
    }
}

/// `api` as a version: absent or `null` is none; a number or a string
/// must be a version (`1` and `"1"` are the same).
pub fn api_of(v: &Value) -> Result<Option<Version>, String> {
    match v.get("api") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.is_empty() => Ok(None),
        Some(Value::String(s)) | Some(Value::Number(s)) => Version::parse(s).map(Some),
        Some(other) => Err(format!("\"api\" is {}", other.kind())),
    }
}

/// `provides` as (module, path) pairs, in order.
pub fn provides_of(v: &Value) -> Result<Vec<(String, String)>, String> {
    let Some(Value::Object(members)) = v.get("provides") else {
        return Err("\"provides\" is not an object".into());
    };
    members
        .iter()
        .map(|(m, p)| match p {
            Value::String(p) => Ok((m.clone(), p.clone())),
            _ => Err(format!("provides {m} is not a string")),
        })
        .collect()
}

/// `microraku.min-version`.
pub fn min_version_of(v: &Value) -> Result<Version, String> {
    let m = v
        .get("microraku")
        .ok_or("no \"microraku\" object (MicroRaku packages declare microraku.min-version)")?;
    match m.get("min-version") {
        Some(Value::String(s)) => {
            Version::parse(s).map_err(|e| format!("microraku.min-version: {e}"))
        }
        _ => Err("microraku.min-version is missing or not a string".into()),
    }
}

/// Validates one kept entry.
pub fn candidate(v: &Value) -> Result<Candidate, String> {
    let name = req_str(v, "name")?;
    if !rules::is_microraku_name(name) {
        return Err(format!("name '{name}' is not a MicroRaku:: name"));
    }
    let version = Version::parse(req_str(v, "version")?)?;
    let auth = req_str(v, "auth")?;
    rules::check_auth(auth)?;
    let api = api_of(v)?;
    let path = req_str(v, "path")?;
    rules::check_dist_path(path)?;
    let min_version = min_version_of(v)?;
    let provides = provides_of(v)?;
    rules::check_provides(name, &provides)?;
    let depends = parse_depends(name, v.get("depends"))?;
    let description = v
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let tags = v
        .get("tags")
        .and_then(Value::as_array)
        .map(|t| {
            t.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok(Candidate {
        name: name.to_string(),
        version,
        auth: auth.to_string(),
        api,
        path: path.to_string(),
        other_paths: Vec::new(),
        min_version,
        depends,
        provides,
        description,
        tags,
    })
}

/// Validates kept entries into an [`Index`]. Entries with the same
/// identity and path are merged; with different paths, the first keeps
/// the others in `other_paths`.
pub fn validate(entries: &[Value], broken: Vec<Rejected>, source: &str) -> Index {
    let mut index = Index {
        source: source.to_string(),
        rejected: broken,
        ..Index::default()
    };
    for v in entries {
        match candidate(v) {
            Ok(c) => {
                let same = index.candidates.iter_mut().find(|o| {
                    o.name == c.name && o.auth == c.auth && o.version.as_str() == c.version.as_str()
                });
                match same {
                    Some(o) if o.path == c.path => {}
                    Some(o) => {
                        if !o.other_paths.contains(&c.path) {
                            o.other_paths.push(c.path);
                        }
                    }
                    None => index.candidates.push(c),
                }
            }
            Err(reason) => {
                let (what, auth) = describe(v);
                index.rejected.push(Rejected { what, auth, reason });
            }
        }
    }
    index
}

/// Seconds since the Unix epoch.
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// How a command wants the index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refresh {
    /// Revalidate with the server (a 304 costs nothing): `add`, `update`.
    Always,
    /// Use a cache younger than this, else revalidate: `search`.
    Ttl(Duration),
}

/// The cached index file.
struct Cache {
    etag: Option<String>,
    fetched: u64,
    entries: Vec<Value>,
}

fn cache_file(dir: &Path) -> PathBuf {
    dir.join("index").join("360.zef.pm.json")
}

fn read_cache(path: &Path, url: &str) -> Option<Cache> {
    let bytes = std::fs::read(path).ok()?;
    let v = json::parse_bytes(&bytes).ok()?;
    let schema = v.get("schema")?;
    if *schema != Value::Number(CACHE_SCHEMA.to_string()) || v.get("url")?.as_str()? != url {
        return None;
    }
    let fetched = match v.get("fetched")? {
        Value::Number(n) => n.parse().ok()?,
        _ => return None,
    };
    let etag = v.get("etag").and_then(Value::as_str).map(str::to_string);
    let entries = v.get("entries")?.as_array()?.to_vec();
    Some(Cache {
        etag,
        fetched,
        entries,
    })
}

fn write_cache(path: &Path, url: &str, c: &Cache) -> Result<(), String> {
    let v = Value::Object(vec![
        ("schema".into(), Value::Number(CACHE_SCHEMA.to_string())),
        ("url".into(), json::string(url)),
        (
            "etag".into(),
            c.etag.as_deref().map(json::string).unwrap_or(Value::Null),
        ),
        ("fetched".into(), Value::Number(c.fetched.to_string())),
        ("entries".into(), Value::Array(c.entries.clone())),
    ]);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    dist::lock::write_atomic(path, json::to_compact(&v).as_bytes())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// A unique temporary path next to `near`.
pub fn temp_path(near: &Path, tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    near.join(format!(
        ".{tag}-{}-{nanos:x}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ))
}

/// Downloads `source` into a temporary file under `dir` and returns its
/// text, or `None` on a 304.
fn download(
    fetcher: &dyn Fetcher,
    source: &str,
    dir: &Path,
    etag: Option<&str>,
) -> Result<Option<(String, Option<String>)>, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let tmp = temp_path(dir, "index");
    let r = fetcher.fetch(source, &tmp, MAX_INDEX_BYTES, etag);
    let out = match r {
        Ok(Fetched::NotModified) => Ok(None),
        Ok(Fetched::Body { etag }) => std::fs::read(&tmp)
            .map_err(|e| format!("{}: {e}", tmp.display()))
            .and_then(|b| json::utf8(&b).map(|s| s.to_string()))
            .map(|t| Some((t, etag))),
        Err(e) => Err(format!("cannot fetch the package index: {}", e.message)),
    };
    let _ = std::fs::remove_file(&tmp);
    out
}

/// Loads the index for a command.
///
/// * `MICRORAKU_PKG_INDEX` (`settings.index`): read as given every time
///   (a path, or a `file://` or `https://` URL), never cached; a warning
///   says its auth fields are trusted as they are.
/// * Otherwise the per-user cache of [`DEFAULT_INDEX`], revalidated as
///   `refresh` says; with `--offline` a cached copy is used however old,
///   and no cache is an error.
pub fn load(
    settings: &Settings,
    fetcher: &dyn Fetcher,
    refresh: Refresh,
    warn: &mut dyn FnMut(&str),
) -> Result<Index, String> {
    if let Some(src) = &settings.index {
        warn(&format!(
            "using the package index {src} instead of {DEFAULT_INDEX}: its auth fields are trusted as they are"
        ));
        let text = if is_url(src) {
            let dir = settings.cache_dir.join("index");
            download(fetcher, src, &dir, None)?
                .map(|(t, _)| t)
                .unwrap_or_default()
        } else {
            let bytes = std::fs::read(src).map_err(|e| format!("{src}: {e}"))?;
            if bytes.len() as u64 > MAX_INDEX_BYTES {
                return Err(format!("{src}: larger than {MAX_INDEX_BYTES} bytes"));
            }
            json::utf8(&bytes)?.to_string()
        };
        let (kept, broken) = filter(&text).map_err(|e| format!("{src}: {e}"))?;
        return Ok(validate(&kept, broken, src));
    }
    let url = DEFAULT_INDEX;
    let path = cache_file(&settings.cache_dir);
    let cached = read_cache(&path, url);
    let now = now_secs();
    if let Some(c) = &cached {
        let fresh = match refresh {
            Refresh::Ttl(ttl) => now.saturating_sub(c.fetched) < ttl.as_secs(),
            Refresh::Always => false,
        };
        if fresh || settings.offline {
            return Ok(validate(&c.entries, Vec::new(), url));
        }
    } else if settings.offline {
        return Err(format!(
            "no package index is cached in {} and --offline is set (or MICRORAKU_PKG_OFFLINE): run once online",
            settings.cache_dir.display()
        ));
    }
    let etag = cached.as_ref().and_then(|c| c.etag.as_deref());
    let dir = path.parent().unwrap_or(&settings.cache_dir).to_path_buf();
    match download(fetcher, url, &dir, etag)? {
        None => {
            let mut c =
                cached.ok_or("the index server answered 304 to an unconditional request")?;
            c.fetched = now;
            write_cache(&path, url, &c)?;
            Ok(validate(&c.entries, Vec::new(), url))
        }
        Some((text, etag)) => {
            let (kept, broken) = match (filter(&text), cached) {
                (Ok(k), _) => k,
                // A broken index (a bad upload upstream) does not take the
                // packages away: the last good copy is used meanwhile.
                (Err(e), Some(c)) => {
                    warn(&format!(
                        "{url}: {e}; using the cached copy from {} seconds ago",
                        now.saturating_sub(c.fetched)
                    ));
                    return Ok(validate(&c.entries, Vec::new(), url));
                }
                (Err(e), None) => return Err(format!("{url}: {e}")),
            };
            let c = Cache {
                etag,
                fetched: now,
                entries: kept,
            };
            write_cache(&path, url, &c)?;
            Ok(validate(&c.entries, broken, url))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    fn entry(name: &str, ver: &str, auth: &str, extra: &str) -> String {
        format!(
            r#"{{"auth":"{auth}","depends":[],"description":"d","dist":"{name}:ver<{ver}>:auth<{auth}>","microraku":{{"min-version":"0.1.0"}},"name":"{name}","path":"M/IC/X/{SHA}.tar.gz","provides":{{"{name}":"lib/X.rakumod"}},"version":"{ver}"{extra}}}"#
        )
    }

    #[test]
    fn filters_and_validates_real_world_shapes() {
        let idx = format!(
            "[{},{},{},{},{},{},{},{},{}]",
            r#"{"name":"JSON::Fast","version":"0.21.0","auth":"zef:timo","path":"J/SO/x.tar.gz","provides":{"JSON::Fast":"lib/JSON/Fast.pm6"}}"#,
            entry("MicroRaku::Good", "1.0.0", "zef:microraku", r#","api":1"#),
            entry("MicroRaku::Vee", "v0.0.1", "zef:microraku", ""),
            entry("MicroRaku::Abs", "1.0", "zef:microraku", "")
                .replace("\"lib/X.rakumod\"", "\"/lib/API/Db/App.rakumod\""),
            entry(
                "MicroRaku::NumApi",
                "1.0",
                "zef:amano.kenji",
                r#","api":0.1"#
            ),
            r#"{"name":"MicroRaku::NoKey","version":"1","auth":"zef:x"}"#,
            entry("MicroRaku::Dup", "1.0", "zef:x", "")
                .replace("\"name\"", "\"name\":\"MicroRaku::Dup\",\"name\""),
            entry(
                "MicroRaku::Bad",
                "1.0",
                "zef:x",
                r#","depends":["JSON::Fast"]"#
            )
            .replacen(r#""depends":[],"#, "", 1),
            entry("MicroRaku::StrApi", "2.0", "zef:x", r#","api":"2""#),
        );
        let (kept, broken) = filter(&idx).unwrap();
        // NoKey has no microraku key; Dup does not parse.
        assert_eq!(kept.len(), 6);
        assert_eq!(broken.len(), 1);
        assert!(broken[0].reason.contains("duplicate key"));
        let index = validate(&kept, broken, "test");
        let names: Vec<&str> = index.candidates.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            ["MicroRaku::Good", "MicroRaku::NumApi", "MicroRaku::StrApi"]
        );
        assert_eq!(index.candidates[0].api.as_ref().unwrap().as_str(), "1");
        assert_eq!(index.candidates[1].api.as_ref().unwrap().as_str(), "0.1");
        let why = |w: &str| {
            index
                .rejected
                .iter()
                .find(|r| r.what.contains(w))
                .unwrap()
                .reason
                .clone()
        };
        assert!(why("Vee").contains("invalid version"));
        assert!(why("Abs").contains("is absolute"));
        assert!(why("Bad").contains("not a MicroRaku distribution"));
    }

    #[test]
    fn duplicate_identities_keep_their_paths() {
        let a = entry("MicroRaku::D", "1.0", "zef:x", "");
        let b = a.replace(SHA, &SHA.replace('0', "f"));
        let (kept, _) = filter(&format!("[{a},{a},{b}]")).unwrap();
        let index = validate(&kept, Vec::new(), "t");
        assert_eq!(index.candidates.len(), 1);
        assert_eq!(index.candidates[0].other_paths.len(), 1);
    }

    #[test]
    fn a_broken_index_is_an_error() {
        assert!(filter("[{\"name\":\"MicroRaku::A\",]").is_err());
        assert!(filter("{}").is_err());
    }

    #[test]
    fn large_generated_index() {
        // About 8 MB with 20,000 entries, of which 50 are MicroRaku's.
        let mut s = String::from("[");
        for i in 0..20_000 {
            if i > 0 {
                s.push(',');
            }
            if i % 400 == 0 {
                s.push_str(&entry(
                    &format!("MicroRaku::Gen{i}"),
                    "1.0.0",
                    "zef:microraku",
                    "",
                ));
            } else {
                s.push_str(&format!(
                    r#"{{"auth":"zef:someone","depends":["A::B:ver<1.2+>",{{"any":["x:from<bin>"]}}],"description":"{}","name":"Other{i}","path":"O/TH/{SHA}.tar.gz","provides":{{"Other{i}":"lib/O.pm6"}},"tags":["a","b"],"version":"0.{i}","nested":[[[{{"k":"é\n"}}]]]}}"#,
                    "x".repeat(300)
                ));
            }
        }
        s.push(']');
        assert!(s.len() > 7_000_000);
        let t = std::time::Instant::now();
        let (kept, broken) = filter(&s).unwrap();
        assert_eq!((kept.len(), broken.len()), (50, 0));
        assert_eq!(validate(&kept, broken, "t").candidates.len(), 50);
        // Generous: the debug build takes well under a second here.
        assert!(t.elapsed() < Duration::from_secs(20));
    }

    /// A fetcher that serves a fixed index and records the ETags it saw.
    struct Fake {
        body: String,
        etag: Option<String>,
        seen: RefCell<Vec<Option<String>>>,
    }

    impl Fetcher for Fake {
        fn fetch(
            &self,
            _: &str,
            dest: &Path,
            _: u64,
            etag: Option<&str>,
        ) -> Result<Fetched, crate::fetch::FetchError> {
            self.seen.borrow_mut().push(etag.map(str::to_string));
            if etag.is_some() && etag == self.etag.as_deref() {
                return Ok(Fetched::NotModified);
            }
            std::fs::write(dest, &self.body).unwrap();
            Ok(Fetched::Body {
                etag: self.etag.clone(),
            })
        }
    }

    #[test]
    fn cache_revalidation() {
        let dir = std::env::temp_dir().join(format!("pkg-index-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut settings = Settings::for_tests(&dir);
        settings.index = None;
        let fake = Fake {
            body: format!("[{}]", entry("MicroRaku::A", "1.0", "zef:microraku", "")),
            etag: Some("\"v1\"".into()),
            seen: RefCell::new(Vec::new()),
        };
        let mut warn = |_: &str| {};
        // Offline without a cache: an error, nothing fetched.
        settings.offline = true;
        assert!(load(&settings, &fake, Refresh::Always, &mut warn)
            .unwrap_err()
            .contains("--offline"));
        settings.offline = false;
        assert_eq!(
            load(&settings, &fake, Refresh::Always, &mut warn)
                .unwrap()
                .candidates
                .len(),
            1
        );
        // Within the TTL: no request; Always: a conditional request (304).
        load(&settings, &fake, Refresh::Ttl(SEARCH_TTL), &mut warn).unwrap();
        assert_eq!(
            load(&settings, &fake, Refresh::Always, &mut warn)
                .unwrap()
                .candidates
                .len(),
            1
        );
        assert_eq!(*fake.seen.borrow(), [None, Some("\"v1\"".to_string())]);
        // A cache from another schema is refetched without If-None-Match.
        let file = cache_file(&settings.cache_dir);
        let text = std::fs::read_to_string(&file)
            .unwrap()
            .replace("\"schema\":1", "\"schema\":0");
        std::fs::write(&file, text).unwrap();
        load(&settings, &fake, Refresh::Always, &mut warn).unwrap();
        assert_eq!(fake.seen.borrow().last().unwrap(), &None);
        // A corrupt cache is ignored the same way.
        std::fs::write(&file, "{").unwrap();
        load(&settings, &fake, Refresh::Always, &mut warn).unwrap();
        assert_eq!(fake.seen.borrow().last().unwrap(), &None);
        // Offline with a cache: used however old.
        settings.offline = true;
        assert_eq!(
            load(&settings, &fake, Refresh::Always, &mut warn)
                .unwrap()
                .candidates
                .len(),
            1
        );
        assert_eq!(fake.seen.borrow().len(), 4);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod hostile_tests {
    use super::*;
    use std::cell::RefCell;

    fn good() -> String {
        r#"{"name":"MicroRaku::H","version":"1.0","auth":"zef:microraku","api":"","dist":"MicroRaku::H:ver<1.0>:auth<zef:microraku>","path":"M/IC/0123456789abcdef0123456789abcdef01234567.tar.gz","provides":{"MicroRaku::H":"lib/MicroRaku/H.rakumod"},"depends":[],"microraku":{"min-version":"0.1.0"}}"#.into()
    }

    /// One odd element anywhere in the public index (anyone can upload
    /// one) never makes the whole index unusable.
    #[test]
    fn odd_unrelated_elements_are_skipped() {
        let deep = format!(
            r#"{{"name":"Some::Other","x":{}1{}}}"#,
            "[".repeat(json::MAX_DEPTH + 1),
            "]".repeat(json::MAX_DEPTH + 1)
        );
        let num = format!(r#"{{"name":"Other::Num","x":{}}}"#, "1".repeat(70));
        let long = format!(
            r#"{{"name":"Other::Str","description":"{}"}}"#,
            "a".repeat(json::MAX_STRING + 100_000)
        );
        let surrogate = r#"{"name":"Other::Sur","x":"\udc00"}"#.to_string();
        let very_deep = format!(
            r#"{{"name":"Other::VeryDeep","x":{}{}}}"#,
            "[".repeat(200_000),
            "]".repeat(200_000)
        );
        for odd in [deep, num, long, surrogate, very_deep] {
            for text in [format!("[{odd},{}]", good()), format!("[{},{odd}]", good())] {
                let (kept, broken) = filter(&text).unwrap();
                assert_eq!(kept.len(), 1, "{}", &odd[..40]);
                assert!(broken.is_empty());
                assert_eq!(validate(&kept, broken, "t").candidates.len(), 1);
            }
        }
        // The same oddities inside a MicroRaku element reject only it.
        let bad = good().replace(
            r#""depends":[]"#,
            &format!(r#""depends":[],"x":{}"#, "1".repeat(70)),
        );
        let (kept, broken) = filter(&format!("[{bad},{}]", good())).unwrap();
        assert_eq!((kept.len(), broken.len()), (1, 1));
        assert!(broken[0].reason.contains("number is too long"), "{:?}", broken[0]);
        // Real syntax errors still end the walk.
        assert!(filter(&format!("[{},{{\"a\" 1}}]", good())).is_err());
    }

    /// A fetcher that serves a fixed body.
    struct Serve(RefCell<String>, RefCell<u32>);

    impl Fetcher for Serve {
        fn fetch(
            &self,
            _: &str,
            dest: &Path,
            _: u64,
            _: Option<&str>,
        ) -> Result<Fetched, crate::fetch::FetchError> {
            *self.1.borrow_mut() += 1;
            std::fs::write(dest, &*self.0.borrow()).unwrap();
            Ok(Fetched::Body {
                etag: Some(format!("\"{}\"", self.1.borrow())),
            })
        }
    }

    /// Every kept element can be read back from the cache file, which
    /// nests it two levels down.
    #[test]
    fn the_cache_reads_back_what_it_keeps() {
        let dir = std::env::temp_dir().join(format!("pkg-index-depth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut settings = Settings::for_tests(&dir);
        settings.index = None;
        let mut warnings = Vec::new();
        let mut warn = |w: &str| warnings.push(w.to_string());
        let nested = |n: usize| {
            // `n` levels in all: the entry object plus n - 1 arrays.
            good().replace(
                r#""depends":[]"#,
                &format!(r#""depends":[],"x":{}{}"#, "[".repeat(n - 1), "]".repeat(n - 1)),
            )
        };
        for (n, ok) in [(json::MAX_DEPTH - 2, true), (json::MAX_DEPTH - 1, false)] {
            let _ = std::fs::remove_dir_all(&dir);
            let serve = Serve(RefCell::new(format!("[{}]", nested(n))), RefCell::new(0));
            settings.offline = false;
            let online = load(&settings, &serve, Refresh::Always, &mut warn).unwrap();
            assert_eq!(online.candidates.len(), usize::from(ok), "depth {n}");
            settings.offline = true;
            let offline = load(&settings, &serve, Refresh::Always, &mut warn).unwrap();
            assert_eq!(offline.candidates.len(), usize::from(ok), "depth {n} offline");
        }
        // A broken index from upstream: the cached copy is used.
        let _ = std::fs::remove_dir_all(&dir);
        let serve = Serve(RefCell::new(format!("[{}]", good())), RefCell::new(0));
        settings.offline = false;
        load(&settings, &serve, Refresh::Always, &mut warn).unwrap();
        *serve.0.borrow_mut() = "[{\"name\":".into();
        let idx = load(&settings, &serve, Refresh::Always, &mut warn).unwrap();
        assert_eq!(idx.candidates.len(), 1);
        assert!(
            warnings.iter().any(|w| w.contains("using the cached copy")),
            "{warnings:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
