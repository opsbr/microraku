//! A tiny command-line parser: `--flag`, `--opt VALUE`, `--opt=VALUE`,
//! `-j N`, and positional arguments.

/// Parsed arguments.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Args {
    /// `(name, value)` for every option given, in order (flags have `None`).
    pub opts: Vec<(String, Option<String>)>,
    /// Positional arguments.
    pub positional: Vec<String>,
}

impl Args {
    /// Parses `args`. `flags` are options without a value, `valued` take
    /// one. Short `-j` is an alias for `--jobs`. Everything after `--` is
    /// positional.
    pub fn parse(args: &[String], flags: &[&str], valued: &[&str]) -> Result<Args, String> {
        let mut out = Args::default();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            if a == "--" {
                out.positional.extend(it.by_ref().cloned());
                break;
            }
            let body = if a == "-j" {
                Some("jobs")
            } else {
                a.strip_prefix("--")
            };
            let Some(body) = body else {
                if a.starts_with('-') && a.len() > 1 {
                    return Err(format!("unknown option `{a}`"));
                }
                out.positional.push(a.clone());
                continue;
            };
            let (name, inline) = match body.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (body, None),
            };
            if flags.contains(&name) {
                if inline.is_some() {
                    return Err(format!("option `--{name}` takes no value"));
                }
                out.opts.push((name.to_string(), None));
            } else if valued.contains(&name) {
                let v = match inline {
                    Some(v) => v,
                    None => it
                        .next()
                        .cloned()
                        .ok_or_else(|| format!("option `--{name}` needs a value"))?,
                };
                out.opts.push((name.to_string(), Some(v)));
            } else {
                return Err(format!("unknown option `--{name}`"));
            }
        }
        Ok(out)
    }

    /// True if the flag was given.
    pub fn flag(&self, name: &str) -> bool {
        self.opts.iter().any(|(n, _)| n == name)
    }

    /// The last value of an option.
    pub fn value(&self, name: &str) -> Option<&str> {
        self.opts
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .and_then(|(_, v)| v.as_deref())
    }

    /// Every value of a repeatable option.
    pub fn values(&self, name: &str) -> Vec<&str> {
        self.opts
            .iter()
            .filter(|(n, _)| n == name)
            .filter_map(|(_, v)| v.as_deref())
            .collect()
    }

    /// Parses an option's value as a number.
    pub fn number<T: std::str::FromStr>(&self, name: &str) -> Result<Option<T>, String> {
        self.value(name)
            .map(|v| {
                v.parse()
                    .map_err(|_| format!("option `--{name}`: `{v}` is not a number"))
            })
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parses_mixed() {
        let a = Args::parse(
            &s(&[
                "--json",
                "t/spec",
                "--timeout",
                "5",
                "-j",
                "2",
                "--ref=rakudo=/x",
                "--ref",
                "mutsu=/y",
                "--",
                "--odd",
            ]),
            &["json"],
            &["timeout", "jobs", "ref"],
        )
        .unwrap();
        assert!(a.flag("json"));
        assert_eq!(a.number::<u64>("timeout").unwrap(), Some(5));
        assert_eq!(a.number::<usize>("jobs").unwrap(), Some(2));
        assert_eq!(a.values("ref"), ["rakudo=/x", "mutsu=/y"]);
        assert_eq!(a.positional, ["t/spec", "--odd"]);
    }

    #[test]
    fn errors() {
        assert!(Args::parse(&s(&["--nope"]), &[], &[]).is_err());
        assert!(Args::parse(&s(&["-x"]), &[], &[]).is_err());
        assert!(Args::parse(&s(&["--timeout"]), &[], &["timeout"]).is_err());
        assert!(Args::parse(&s(&["--json=1"]), &["json"], &[]).is_err());
        let a = Args::parse(&s(&["--timeout", "x"]), &[], &["timeout"]).unwrap();
        assert!(a.number::<u64>("timeout").is_err());
        // A lone `-` is positional (stdin by convention).
        assert_eq!(Args::parse(&s(&["-"]), &[], &[]).unwrap().positional, ["-"]);
    }
}
