//! META6.json `depends` under MicroRaku's dependency rules (ADR 0013,
//! "Dependency rules", with the phase-2 changes).
//!
//! * Forms: an array; or a hash whose `runtime.requires` array counts
//!   (`build`, `test` and `recommends` are ignored: MicroRaku never builds
//!   or tests dependencies). Array elements are strings
//!   `Name(:key<value>)*` or spec objects `{"name", "ver"|"version",
//!   "auth", "api"}`. `from`, `any` and any other key or shape are errors.
//! * Names: `MicroRaku::...`; the built-in `Test`, `Board` and `GC` (bare only:
//!   adverbs on them are errors; never fetched). Anything else is an error.
//! * Versions and apis are `N(.N)*`, `N(.N)*+` or `*`: a `*` inside a
//!   longer spec (`1.2.*`) is an error, because zef's padded matcher gives
//!   it a surprising meaning (`1.*` does not accept 1.2.3).

use std::fmt;

use dist::identity::split_adverbs;
use dist::rules;
use dist::VersionSpec;

use crate::json::Value;

/// A dependency on a MicroRaku distribution (or one of its modules).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DepSpec {
    /// The name asked for: a distribution or a module it provides.
    pub name: String,
    /// `:ver<...>`.
    pub ver: Option<VersionSpec>,
    /// `:auth<...>`.
    pub auth: Option<String>,
    /// `:api<...>`.
    pub api: Option<VersionSpec>,
}

impl DepSpec {
    /// A spec for `name` with no adverbs.
    pub fn bare(name: &str) -> DepSpec {
        DepSpec {
            name: name.to_string(),
            ver: None,
            auth: None,
            api: None,
        }
    }

    /// Whether `version`/`api` satisfy this spec (zef's matcher; an absent
    /// spec accepts anything, an absent api is accepted by any api spec
    /// only when the spec is `*`).
    pub fn accepts(&self, version: &dist::Version, api: Option<&dist::Version>) -> bool {
        if let Some(v) = &self.ver {
            if !v.accepts_zef(version) {
                return false;
            }
        }
        if let Some(a) = &self.api {
            match api {
                Some(api) => {
                    if !a.accepts_zef(api) {
                        return false;
                    }
                }
                None => {
                    if !a.is_any() {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Whether the spec has any adverb.
    pub fn has_adverbs(&self) -> bool {
        self.ver.is_some() || self.auth.is_some() || self.api.is_some()
    }
}

impl fmt::Display for DepSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)?;
        if let Some(v) = &self.ver {
            write!(f, ":ver<{v}>")?;
        }
        if let Some(a) = &self.auth {
            write!(f, ":auth<{a}>")?;
        }
        if let Some(a) = &self.api {
            write!(f, ":api<{a}>")?;
        }
        Ok(())
    }
}

/// One `depends` entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dep {
    /// `Test`, `Board` or `GC`.
    Builtin(String),
    /// A MicroRaku distribution.
    Pkg(DepSpec),
}

fn version_spec(owner: &str, what: &str, s: &str) -> Result<VersionSpec, String> {
    let v = VersionSpec::parse(s).map_err(|e| format!("{owner}: {e}"))?;
    if v.has_inner_wildcard() {
        return Err(format!(
            "{owner}: {what} '{s}' has a '*' part; MicroRaku packages write N.N.N, N.N.N+ or *"
        ));
    }
    Ok(v)
}

/// Builds a dependency from a name and its adverbs, applying the rules.
fn make(owner: &str, name: &str, adverbs: &[(String, String)]) -> Result<Dep, String> {
    if adverbs.iter().any(|(k, _)| k == "from") {
        return Err(format!(
            "{owner} depends on {name} with :from<...>: MicroRaku packages cannot depend on programs or native libraries"
        ));
    }
    if rules::is_builtin_module(name) {
        if !adverbs.is_empty() {
            return Err(format!(
                "{owner}: the built-in module {name} takes no adverbs in depends (write \"{name}\")"
            ));
        }
        return Ok(Dep::Builtin(name.to_string()));
    }
    if !rules::is_microraku_name(name) {
        return Err(format!(
            "{owner} depends on {name}, which is not a MicroRaku distribution: MicroRaku packages may depend only on MicroRaku:: distributions and the built-in Test, Board and GC"
        ));
    }
    let mut spec = DepSpec::bare(name);
    for (k, v) in adverbs {
        let dup = match k.as_str() {
            "ver" | "version" => spec.ver.replace(version_spec(owner, "version", v)?).is_some(),
            "auth" => {
                rules::check_auth(v).map_err(|e| format!("{owner}: {e}"))?;
                spec.auth.replace(v.clone()).is_some()
            }
            "api" => spec.api.replace(version_spec(owner, "api", v)?).is_some(),
            _ => {
                return Err(format!(
                    "{owner}: dependency {name} has an unsupported adverb :{k}<...> (MicroRaku reads ver, auth and api)"
                ))
            }
        };
        if dup {
            return Err(format!("{owner}: dependency {name} gives :{k} twice"));
        }
    }
    Ok(Dep::Pkg(spec))
}

/// Parses one dependency string (`MicroRaku::Led:ver<1.0+>:auth<zef:x>`).
pub fn parse_dep_string(owner: &str, s: &str) -> Result<Dep, String> {
    let (name, adverbs) = split_adverbs(s).map_err(|e| format!("{owner}: {e}"))?;
    make(owner, &name, &adverbs)
}

fn element(owner: &str, v: &Value) -> Result<Dep, String> {
    match v {
        Value::String(s) => parse_dep_string(owner, s),
        Value::Object(members) => {
            let mut name = None;
            let mut adverbs = Vec::new();
            for (k, v) in members {
                if k == "any" {
                    return Err(format!(
                        "{owner}: alternatives ({{\"any\": ...}}) are not supported in MicroRaku depends"
                    ));
                }
                let text = match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) if k == "api" || k == "ver" || k == "version" => n.clone(),
                    _ => return Err(format!("{owner}: dependency key \"{k}\" must be a string")),
                };
                match k.as_str() {
                    "name" => name = Some(text),
                    "ver" | "version" | "auth" | "api" => adverbs.push((k.clone(), text)),
                    "from" => adverbs.push((k.clone(), text)),
                    "any" => {
                        return Err(format!(
                            "{owner}: alternatives ({{\"any\": ...}}) are not supported in MicroRaku depends"
                        ))
                    }
                    _ => return Err(format!("{owner}: unsupported dependency key \"{k}\"")),
                }
            }
            let Some(name) = name else {
                return Err(format!("{owner}: a dependency object has no \"name\""));
            };
            if !rules::is_module_name(&name) {
                return Err(format!(
                    "{owner}: dependency name '{name}' is not a module name"
                ));
            }
            make(owner, &name, &adverbs)
        }
        _ => Err(format!(
            "{owner}: a dependency must be a string or an object, not {}",
            v.kind()
        )),
    }
}

/// The dependencies of a META6.json `depends` value (absent or `null`
/// means none). `owner` names the distribution in messages.
pub fn parse_depends(owner: &str, depends: Option<&Value>) -> Result<Vec<Dep>, String> {
    let list: &[Value] = match depends {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(a)) => a,
        Some(Value::Object(members)) => {
            let mut requires: &[Value] = &[];
            for (k, v) in members {
                match k.as_str() {
                    "runtime" | "build" | "test" => {
                        let Some(phase) = v.as_object() else {
                            return Err(format!("{owner}: depends.{k} must be an object"));
                        };
                        for (pk, pv) in phase {
                            match pk.as_str() {
                                "requires" | "recommends" => {
                                    let Some(items) = pv.as_array() else {
                                        return Err(format!("{owner}: depends.{k}.{pk} must be an array"));
                                    };
                                    if k == "runtime" && pk == "requires" {
                                        requires = items;
                                    }
                                }
                                _ => return Err(format!("{owner}: unsupported key depends.{k}.{pk}")),
                            }
                        }
                    }
                    _ => return Err(format!("{owner}: unsupported key depends.{k} (MicroRaku reads depends.runtime.requires)")),
                }
            }
            requires
        }
        Some(v) => {
            return Err(format!(
                "{owner}: depends must be an array or an object, not {}",
                v.kind()
            ))
        }
    };
    let mut out: Vec<Dep> = Vec::new();
    for v in list {
        let d = element(owner, v)?;
        if !out.contains(&d) {
            out.push(d);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse;

    fn deps(json: &str) -> Result<Vec<Dep>, String> {
        let v = parse(json).unwrap();
        parse_depends("MicroRaku::X", Some(&v))
    }

    #[test]
    fn accepted_forms() {
        let d = deps(r#"["Board", "Test", "MicroRaku::Timing:ver<1.0+>:auth<zef:microraku>", {"name": "MicroRaku::Led", "version": "2", "api": 1}]"#).unwrap();
        assert_eq!(d[0], Dep::Builtin("Board".into()));
        assert_eq!(deps(r#"["GC"]"#).unwrap(), [Dep::Builtin("GC".into())]);
        let Dep::Pkg(t) = &d[2] else { panic!() };
        assert_eq!(
            t.to_string(),
            "MicroRaku::Timing:ver<1.0+>:auth<zef:microraku>"
        );
        let Dep::Pkg(l) = &d[3] else { panic!() };
        assert_eq!(l.to_string(), "MicroRaku::Led:ver<2>:api<1>");
        let d = deps(r#"{"runtime": {"requires": ["MicroRaku::A"], "recommends": ["MicroRaku::B"]}, "test": {"requires": ["JSON::Fast"]}}"#).unwrap();
        assert_eq!(d, [Dep::Pkg(DepSpec::bare("MicroRaku::A"))]);
        assert_eq!(parse_depends("X", None).unwrap(), []);
        assert_eq!(deps("null").unwrap(), []);
        assert_eq!(
            deps(r#"["MicroRaku::A", "MicroRaku::A"]"#).unwrap().len(),
            1
        );
    }

    #[test]
    fn rejected_forms() {
        for (json, want) in [
            (r#"["JSON::Fast"]"#, "not a MicroRaku distribution"),
            (r#"["curl:from<bin>"]"#, "cannot depend on programs"),
            (
                r#"[{"name": "x", "from": "native"}]"#,
                "cannot depend on programs",
            ),
            (
                r#"[{"any": ["MicroRaku::A", "MicroRaku::B"]}]"#,
                "alternatives",
            ),
            (r#"["Test:ver<1>"]"#, "takes no adverbs"),
            (r#"["MicroRaku::A:ver<1.*>"]"#, "has a '*' part"),
            (r#"["MicroRaku::A:api<1.*+>"]"#, "has a '*' part"),
            (r#"["MicroRaku::A:ver<v1>"]"#, "invalid version spec"),
            (r#"["MicroRaku::A:auth<github:x>"]"#, "zef:NAME"),
            (r#"["MicroRaku::A:hint<x>"]"#, "unsupported adverb"),
            (r#"["MicroRaku::A:ver<1>:version<2>"]"#, "twice"),
            (r#"[1]"#, "must be a string or an object"),
            (r#"[{"ver": "1"}]"#, "no \"name\""),
            (
                r#"[{"name": "MicroRaku::A", "hint": "x"}]"#,
                "unsupported dependency key",
            ),
            (r#"{"runtime": ["MicroRaku::A"]}"#, "must be an object"),
            (
                r#"{"runtime": {"requires": "MicroRaku::A"}}"#,
                "must be an array",
            ),
            (r#"{"runtime": {"suggests": []}}"#, "unsupported key"),
            (r#"{"by-distro.name": {}}"#, "unsupported key"),
            (r#""MicroRaku::A""#, "must be an array or an object"),
        ] {
            let e = deps(json).expect_err(json);
            assert!(e.contains(want), "{json}: want '{want}', got '{e}'");
        }
    }

    #[test]
    fn spec_matching() {
        let v = |s: &str| dist::Version::parse(s).unwrap();
        let Dep::Pkg(s) = parse_dep_string("X", "MicroRaku::A:ver<1.2+>:api<1>").unwrap() else {
            panic!()
        };
        assert!(s.accepts(&v("1.3"), Some(&v("1"))));
        assert!(s.accepts(&v("1.2"), Some(&v("1.0"))));
        assert!(!s.accepts(&v("1.3"), Some(&v("2"))));
        assert!(!s.accepts(&v("1.3"), None));
        assert!(!s.accepts(&v("1.1.9"), Some(&v("1"))));
        let Dep::Pkg(any) = parse_dep_string("X", "MicroRaku::A:api<*>").unwrap() else {
            panic!()
        };
        assert!(any.accepts(&v("1"), None));
    }
}
