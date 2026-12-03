//! Distribution identities: `Name:ver<1.0.1>:auth<zef:microraku>:api<1>`.
//!
//! The same grammar serves `depends` strings, `pkg add` arguments, the
//! lock's `depends` and the image's `?dist` metadata: a long name followed
//! by adverbs `:key<value>`. [`Identity::parse`] accepts the keys `ver`
//! (or `version`), `auth` and `api` in any order and prints them in the
//! canonical order `ver`, `auth`, `api`.

use std::fmt;

use crate::rules::is_module_name;
use crate::version::printable;

/// Longest identity text accepted.
const MAX_IDENTITY: usize = 512;

/// A name with optional `ver`, `auth` and `api` adverbs.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Identity {
    /// The long name (`MicroRaku::Led`).
    pub name: String,
    /// `:ver<...>` (or `:version<...>`), as written.
    pub ver: Option<String>,
    /// `:auth<...>`, as written.
    pub auth: Option<String>,
    /// `:api<...>`, as written.
    pub api: Option<String>,
}

/// Splits `Name:key<value>:key<value>` into the name and its adverbs, in
/// order. The name must be a long name; each value is non-empty and holds
/// no `<`, `>` or control character. Keys are not interpreted.
pub fn split_adverbs(s: &str) -> Result<(String, Vec<(String, String)>), String> {
    let bad = |why: &str| Err(format!("invalid identity '{}': {why}", printable(s)));
    if s.len() > MAX_IDENTITY {
        return bad("too long");
    }
    // The name ends at the first ':' that does not start a '::'.
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b':' {
            if b.get(i + 1) == Some(&b':') {
                i += 2;
                continue;
            }
            break;
        }
        i += 1;
    }
    let name = &s[..i];
    if !is_module_name(name) {
        return bad("the name is not a valid module name");
    }
    let mut adverbs = Vec::new();
    let mut rest = &s[i..];
    while !rest.is_empty() {
        let Some(r) = rest.strip_prefix(':') else {
            return bad("expected ':' before an adverb");
        };
        let Some(open) = r.find('<') else {
            return bad("an adverb must be written :key<value>");
        };
        let key = &r[..open];
        if key.is_empty()
            || !key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        {
            return bad("an adverb must be written :key<value>");
        }
        let Some(close) = r[open + 1..].find('>') else {
            return bad("missing '>'");
        };
        let value = &r[open + 1..open + 1 + close];
        if value.is_empty() || value.contains('<') || value.chars().any(char::is_control) {
            return bad("an adverb value must be non-empty and hold no '<'");
        }
        adverbs.push((key.to_string(), value.to_string()));
        rest = &r[open + 1 + close + 1..];
    }
    Ok((name.to_string(), adverbs))
}

impl Identity {
    /// Parses `Name(:ver<..>)?(:auth<..>)?(:api<..>)?` in any order;
    /// `:version<..>` is `:ver<..>`. A repeated or unknown key is an error.
    pub fn parse(s: &str) -> Result<Identity, String> {
        let (name, adverbs) = split_adverbs(s)?;
        let mut id = Identity {
            name,
            ver: None,
            auth: None,
            api: None,
        };
        for (k, v) in adverbs {
            let slot = match k.as_str() {
                "ver" | "version" => &mut id.ver,
                "auth" => &mut id.auth,
                "api" => &mut id.api,
                _ => {
                    return Err(format!(
                    "invalid identity '{}': unknown adverb :{k}<...> (expected ver, auth or api)",
                    printable(s)
                ))
                }
            };
            if slot.is_some() {
                return Err(format!(
                    "invalid identity '{}': :{k} given twice",
                    printable(s)
                ));
            }
            *slot = Some(v);
        }
        Ok(id)
    }

    /// The bare name.
    pub fn bare(name: &str) -> Identity {
        Identity {
            name: name.to_string(),
            ver: None,
            auth: None,
            api: None,
        }
    }
}

impl fmt::Display for Identity {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_any_order_prints_canonical() {
        let id =
            Identity::parse("MicroRaku::Led:api<1>:auth<zef:microraku>:version<1.0.1>").unwrap();
        assert_eq!(id.name, "MicroRaku::Led");
        assert_eq!(id.ver.as_deref(), Some("1.0.1"));
        assert_eq!(
            id.to_string(),
            "MicroRaku::Led:ver<1.0.1>:auth<zef:microraku>:api<1>"
        );
        assert_eq!(Identity::parse("Test").unwrap(), Identity::bare("Test"));
        assert_eq!(
            Identity::parse("A::B:ver<1.2+>").unwrap().to_string(),
            "A::B:ver<1.2+>"
        );
    }

    #[test]
    fn rejects_malformed() {
        for bad in [
            "",
            ":ver<1>",
            "A:ver",
            "A:ver<1",
            "A:ver<>",
            "A:ver<1>:ver<2>",
            "A:from<native>",
            "A:ver<1>x",
            "A::",
            "A:ver<a<b>",
            "A:ver(1)",
        ] {
            assert!(Identity::parse(bad).is_err(), "{bad}");
        }
        let (n, a) = split_adverbs("curl:from<bin>").unwrap();
        assert_eq!((n.as_str(), a[0].0.as_str()), ("curl", "from"));
    }
}
