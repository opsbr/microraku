//! `pkg check [DIR]`: a distribution's META6.json checked as a publishable
//! MicroRaku package, for authors before `fez upload` (ADR 0013,
//! "Commands"). Errors make the package uninstallable (the same rules the
//! index filter applies); warnings are advice.

use std::path::Path;

use dist::{rules, Version, MANIFEST_FILE};

use crate::deps::{parse_depends, Dep};
use crate::index::{api_of, min_version_of, provides_of};
use crate::json::Value;
use crate::project::read_json;
use crate::SELF_VERSION;

/// Compiles one module of the package (`root`, module name, file) and
/// returns the compile error. The CLI's host (port-host) may supply it.
pub type CompileCheck<'a> = &'a dyn Fn(&Path, &str, &Path) -> Result<(), String>;

/// The findings.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Problems that stop the package from installing.
    pub errors: Vec<String>,
    /// Advice.
    pub warnings: Vec<String>,
}

/// Checks the distribution in `dir`.
pub fn check(dir: &Path, compile: Option<CompileCheck>) -> Report {
    let mut r = Report::default();
    let meta = match read_json(&dir.join(MANIFEST_FILE), 1024 * 1024) {
        Ok(v @ Value::Object(_)) => v,
        Ok(_) => {
            r.errors.push("META6.json is not a JSON object".into());
            return r;
        }
        Err(e) => {
            r.errors.push(e);
            return r;
        }
    };
    let s = |k: &str| meta.get(k).and_then(Value::as_str);
    let name = s("name").unwrap_or("");
    if !rules::is_microraku_name(name) {
        r.errors.push(format!(
            "name '{name}' is not a MicroRaku:: name (the index keeps only MicroRaku:: distributions)"
        ));
    }
    match s("version") {
        Some(v) => {
            if let Err(e) = Version::parse(v) {
                r.errors.push(format!("version: {e}"));
            }
        }
        None => r
            .errors
            .push("no \"version\" (fez needs one, and MicroRaku packages use N.N.N)".into()),
    }
    if meta.get("ver").is_some() {
        r.warnings
            .push("\"ver\" is not read; use \"version\"".into());
    }
    match s("auth") {
        Some(a) => {
            if let Err(e) = rules::check_auth(a) {
                r.errors.push(e);
            }
        }
        None => r
            .errors
            .push("no \"auth\" (zef:YOUR-NAME or zef:YOUR-ORG)".into()),
    }
    if let Err(e) = api_of(&meta) {
        r.errors.push(format!("api: {e}"));
    }
    for k in ["description", "license", "raku"] {
        if s(k).is_none_or(str::is_empty) {
            r.warnings.push(format!("no \"{k}\""));
        }
    }
    match min_version_of(&meta) {
        Ok(v) => {
            let me = Version::parse(SELF_VERSION).expect("numeric workspace version");
            if v > me {
                r.errors.push(format!(
                    "microraku.min-version {v} is newer than this MicroRaku ({me}): nobody can install it yet"
                ));
            }
        }
        Err(e) => r.errors.push(e),
    }
    if let Some(Value::Object(m)) = meta.get("microraku") {
        for (k, _) in m {
            match k.as_str() {
                "min-version" => {}
                "trust" => r.warnings.push("microraku.trust is read only in an application's META6.json; a dependency's is ignored".into()),
                _ => r.warnings.push(format!("unknown key microraku.{k}")),
            }
        }
    }
    let provides = match provides_of(&meta) {
        Ok(p) => p,
        Err(e) => {
            r.errors.push(e);
            Vec::new()
        }
    };
    if !provides.is_empty() {
        if let Err(e) = rules::check_provides(name, &provides) {
            r.errors.push(e);
        }
    }
    for (module, path) in &provides {
        if rules::check_provides_path(path).is_err() {
            continue;
        }
        let file = match dist::lock::regular_file_under(dir, path) {
            Ok(f) => f,
            Err(e) => {
                r.errors.push(format!("provides {module}: {e}"));
                continue;
            }
        };
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        if declares_unit(&text)
            && text
                .lines()
                .any(|l| l.trim_start().starts_with("sub EXPORT"))
        {
            r.errors.push(format!(
                "{path}: sub EXPORT after a unit declaration is ignored by Rakudo and an error in MicroRaku; use is export"
            ));
        }
        if let Some(compile) = compile {
            if let Err(e) = compile(dir, module, &file) {
                r.errors.push(format!("{path}: {e}"));
            }
        }
    }
    match parse_depends(
        if name.is_empty() { "META6.json" } else { name },
        meta.get("depends"),
    ) {
        Ok(deps) => {
            for d in deps {
                if let Dep::Pkg(spec) = d {
                    if spec.auth.is_none() {
                        r.warnings.push(format!(
                            "dependency {spec} has no :auth<...>; name the auth you trust (for example :auth<{}>)",
                            dist::OFFICIAL_AUTH
                        ));
                    }
                }
            }
        }
        Err(e) => r.errors.push(e),
    }
    for k in ["build-depends", "test-depends"] {
        if meta.get(k).is_some() {
            r.warnings.push(format!("\"{k}\" is ignored by MicroRaku"));
        }
    }
    r
}

fn declares_unit(text: &str) -> bool {
    text.lines().any(|l| {
        let l = l.trim_start();
        ["unit module ", "unit class ", "unit role ", "unit package "]
            .iter()
            .any(|p| l.starts_with(p))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir_with(name: &str, meta: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("pkg-check-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("META6.json"), meta).unwrap();
        for (p, t) in files {
            let f = d.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, t).unwrap();
        }
        d
    }

    #[test]
    fn a_good_package() {
        let d = dir_with(
            "good",
            r#"{"name":"MicroRaku::A","description":"a","license":"Artistic-2.0","raku":"6.d","version":"1.0.0","auth":"zef:alice","provides":{"MicroRaku::A":"lib/MicroRaku/A.rakumod"},"depends":["Board","MicroRaku::B:ver<1+>:auth<zef:microraku>"],"microraku":{"min-version":"0.1.0"}}"#,
            &[(
                "lib/MicroRaku/A.rakumod",
                "unit module MicroRaku::A;\nsub a is export { 1 }\n",
            )],
        );
        assert_eq!(check(&d, None), Report::default());
        let failing = |_: &Path, m: &str, _: &Path| -> Result<(), String> {
            Err(format!("cannot compile {m}"))
        };
        assert_eq!(
            check(&d, Some(&failing)).errors,
            ["lib/MicroRaku/A.rakumod: cannot compile MicroRaku::A"]
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_bad_package() {
        let d = dir_with(
            "bad",
            r#"{"name":"Foo","version":"v1","provides":{"Foo":"lib/Foo.rakumod","MicroRaku::Gone":"lib/Gone.rakumod"},"depends":["JSON::Fast"],"microraku":{"min-version":"99.0","x":1}}"#,
            &[("lib/Foo.rakumod", "unit module Foo;\nsub EXPORT { {} }\n")],
        );
        let r = check(&d, None);
        let all = r.errors.join("\n");
        for want in [
            "not a MicroRaku:: name",
            "invalid version",
            "no \"auth\"",
            "newer than this MicroRaku",
            "not a MicroRaku distribution",
        ] {
            assert!(all.contains(want), "missing '{want}' in:\n{all}");
        }
        assert!(r.warnings.iter().any(|w| w.contains("microraku.x")));
        std::fs::remove_dir_all(&d).unwrap();
        let d = dir_with(
            "export",
            r#"{"name":"MicroRaku::E","version":"1","auth":"zef:a","provides":{"MicroRaku::E":"lib/E.rakumod","MicroRaku::E::Gone":"lib/Gone.rakumod"},"depends":["MicroRaku::F"],"microraku":{"min-version":"0.1"}}"#,
            &[(
                "lib/E.rakumod",
                "unit module MicroRaku::E;\nsub EXPORT { {} }\n",
            )],
        );
        let r = check(&d, None);
        assert!(r.errors.iter().any(|e| e.contains("sub EXPORT")), "{r:?}");
        assert!(
            r.errors
                .iter()
                .any(|e| e.contains("lib/Gone.rakumod is missing")),
            "{r:?}"
        );
        assert!(r.warnings.iter().any(|w| w.contains("no :auth")), "{r:?}");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
