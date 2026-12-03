//! Trust and resolution (ADR 0013, "Trust and resolution", with the
//! phase-2 changes).
//!
//! * A dependency names a distribution or a module one provides. Its
//!   candidates are filtered by **trust before anything else**: a spec
//!   with `:auth<A>` needs A trusted; without one, the official auth's
//!   distributions are taken when any match (the official tier), else
//!   those of the auths the project trusts; two project-trusted auths, or
//!   two distributions matching one name (by name and by `provides`), are
//!   an ambiguity error. Untrusted auths are only mentioned, with the
//!   `--trust` hint.
//! * One version per distribution name, one distribution per module name.
//!   Resolution is a deterministic fixpoint without backtracking: collect
//!   every requirement reachable from the project's `depends` through the
//!   current choices, pick for each distribution the highest api, then
//!   version, that satisfies all of its requirements (zef's matcher) and
//!   this MicroRaku's version, repeat until nothing changes (at most
//!   [`MAX_ROUNDS`]). Conflicts are errors that list the requirements.
//! * Locked packages are kept when they still satisfy everything, unless
//!   released (`update`); a locked distribution is never satisfied by
//!   another auth while it is pinned; an unchanged identity keeps its
//!   locked tarball (path and sha256) even if the registry now lists a
//!   different one.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use dist::{Lock, LockedPackage, Version, OFFICIAL_AUTH};

use crate::deps::{Dep, DepSpec};
use crate::index::{Candidate, Index};

/// Most fixpoint rounds before giving up.
pub const MAX_ROUNDS: usize = 64;

/// The auths a project trusts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trust {
    /// The official auth.
    pub official: String,
    /// `microraku.trust` of the root META6.json (plus `--trust`).
    pub project: Vec<String>,
}

impl Trust {
    /// The official auth plus `project`.
    pub fn new(project: Vec<String>) -> Trust {
        Trust {
            official: OFFICIAL_AUTH.to_string(),
            project,
        }
    }

    /// Whether `auth` may be installed.
    pub fn is_trusted(&self, auth: &str) -> bool {
        auth == self.official || self.project.iter().any(|a| a == auth)
    }

    /// `official`, `trusted` or `untrusted`.
    pub fn tier(&self, auth: &str) -> &'static str {
        if auth == self.official {
            "official"
        } else if self.is_trusted(auth) {
            "trusted"
        } else {
            "untrusted"
        }
    }

    /// The trusted auths, for messages.
    pub fn list(&self) -> String {
        let mut all = vec![self.official.clone()];
        all.extend(self.project.iter().cloned());
        all.join(", ")
    }
}

/// Which locked versions `resolve` may change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Release {
    /// Keep every locked version that still satisfies the requirements.
    None,
    /// Release everything (`update` without names).
    All,
    /// Release these distributions (`update NAME...`).
    Names(BTreeSet<String>),
}

impl Release {
    fn releases(&self, name: &str) -> bool {
        match self {
            Release::None => false,
            Release::All => true,
            Release::Names(n) => n.contains(name),
        }
    }
}

/// A chosen distribution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picked {
    /// The index entry.
    pub cand: Candidate,
    /// The registry path to fetch (the lock's, for a locked identity).
    pub path: String,
    /// The lock's sha256, when this is the locked identity and tarball.
    pub sha256: Option<String>,
    /// Canonical identities of the chosen distributions it depends on.
    pub depends: Vec<String>,
}

/// One requirement and who made it.
#[derive(Clone, Debug)]
struct Req {
    spec: DepSpec,
    chain: Vec<String>,
}

impl Req {
    fn from(&self) -> String {
        format!("required by {}", self.chain.join(" -> "))
    }
}

/// The resolver's inputs.
pub struct Resolver<'a> {
    /// The index.
    pub index: &'a Index,
    /// The current lock.
    pub lock: Option<&'a Lock>,
    /// What may change.
    pub release: &'a Release,
    /// Trusted auths.
    pub trust: &'a Trust,
    /// This MicroRaku's version.
    pub self_version: &'a Version,
}

/// The outcome: chosen distributions (sorted by name) and warnings.
#[derive(Debug, Default)]
pub struct Resolution {
    /// The chosen distributions.
    pub picks: Vec<Picked>,
    /// Things the user should know (a tarball kept although the registry
    /// lists another one, say).
    pub warnings: Vec<String>,
}

fn versions_of(cands: &[&Candidate]) -> String {
    let mut v: Vec<String> = cands.iter().map(|c| c.version.to_string()).collect();
    v.dedup();
    v.join(", ")
}

impl Resolver<'_> {
    fn pinned(&self, name: &str) -> Option<&LockedPackage> {
        if self.release.releases(name) {
            return None;
        }
        self.lock.and_then(|l| l.get(name))
    }

    /// The distribution (name, auth) a requirement selects.
    fn target(&self, req: &Req) -> Result<(String, String), String> {
        let spec = &req.spec;
        let matching: Vec<&Candidate> = self
            .index
            .candidates
            .iter()
            .filter(|c| c.matches(&spec.name))
            .collect();
        // A pinned package that provides the name keeps its auth.
        if let Some(lock) = self.lock {
            for lp in &lock.packages {
                let provides = lp.name == spec.name || lp.module_path(&spec.name).is_some();
                if provides
                    && self.pinned(&lp.name).is_some()
                    && self.trust.is_trusted(&lp.auth)
                    && spec.auth.as_deref().is_none_or(|a| a == lp.auth)
                {
                    return Ok((lp.name.clone(), lp.auth.clone()));
                }
            }
        }
        let one = |set: Vec<&Candidate>, tier: &str| -> Result<Option<(String, String)>, String> {
            let mut keys: Vec<(String, String)> = set
                .iter()
                .map(|c| (c.name.clone(), c.auth.clone()))
                .collect();
            keys.sort();
            keys.dedup();
            match keys.len() {
                0 => Ok(None),
                1 => Ok(keys.pop()),
                _ => {
                    let list: Vec<String> =
                        keys.iter().map(|(n, a)| format!("{n}:auth<{a}>")).collect();
                    Err(format!(
                        "{spec} is ambiguous: {} {tier} distributions match ({}); write the one you mean in META6.json depends ({})",
                        keys.len(),
                        list.join(", "),
                        req.from()
                    ))
                }
            }
        };
        if let Some(auth) = &spec.auth {
            if !self.trust.is_trusted(auth) {
                return Err(format!(
                    "{spec}: {auth} is not trusted by this project (trusted: {}); rerun with --trust {auth} if you trust it ({})",
                    self.trust.list(),
                    req.from()
                ));
            }
            let set: Vec<&Candidate> = matching
                .iter()
                .copied()
                .filter(|c| &c.auth == auth)
                .collect();
            if let Some(k) = one(set, "")? {
                return Ok(k);
            }
            return Err(format!(
                "{spec}: no distribution by {auth} is or provides {} in {} ({})",
                spec.name,
                self.index.source,
                req.from()
            ));
        }
        let official: Vec<&Candidate> = matching
            .iter()
            .copied()
            .filter(|c| c.auth == self.trust.official)
            .collect();
        if let Some(k) = one(official, "official")? {
            return Ok(k);
        }
        let trusted: Vec<&Candidate> = matching
            .iter()
            .copied()
            .filter(|c| self.trust.project.contains(&c.auth))
            .collect();
        if let Some(k) = one(trusted, "trusted")? {
            return Ok(k);
        }
        if matching.is_empty() {
            return Err(format!(
                "{spec}: no MicroRaku distribution is or provides {} in {} ({})",
                spec.name,
                self.index.source,
                req.from()
            ));
        }
        let mut by_auth: BTreeMap<&str, Vec<&Candidate>> = BTreeMap::new();
        for c in &matching {
            by_auth.entry(&c.auth).or_default().push(c);
        }
        let has: Vec<String> = by_auth
            .iter()
            .map(|(a, cs)| format!("{a} has {}", versions_of(cs)))
            .collect();
        let first = by_auth.keys().next().copied().unwrap_or("");
        Err(format!(
            "{}: no trusted distribution matches ({}; trusted: {}); rerun with --trust {first} if you trust it ({})",
            spec.name,
            has.join("; "),
            self.trust.list(),
            req.from()
        ))
    }

    /// Chooses the version of `name` by `auth` for its requirements.
    fn pick(
        &self,
        name: &str,
        auth: &str,
        reqs: &[Req],
        warnings: &mut Vec<String>,
    ) -> Result<Picked, String> {
        let all: Vec<&Candidate> = self
            .index
            .candidates
            .iter()
            .filter(|c| c.name == name && c.auth == auth)
            .collect();
        let pin = self.pinned(name).filter(|lp| lp.auth == auth);
        let reqs_text = || {
            reqs.iter()
                .map(|r| format!("\n  {} ({})", r.spec, r.from()))
                .collect::<String>()
        };
        if all.is_empty() {
            if let Some(lp) = self.lock.and_then(|l| l.get(name)) {
                return Err(format!(
                    "{} is in microraku.lock but no longer in the package index ({}): it was removed from the registry",
                    lp.identity(),
                    self.index.source
                ));
            }
            return Err(format!(
                "{name}:auth<{auth}> is not in the package index ({})",
                self.index.source
            ));
        }
        let ok: Vec<&Candidate> = all
            .iter()
            .copied()
            .filter(|c| {
                reqs.iter()
                    .all(|r| r.spec.accepts(&c.version, c.api.as_ref()))
            })
            .collect();
        if ok.is_empty() {
            return Err(format!(
                "{name}: no version satisfies every requirement:{}\n  available ({auth}): {}",
                reqs_text(),
                versions_of(&all)
            ));
        }
        let fits: Vec<&Candidate> = ok
            .iter()
            .copied()
            .filter(|c| c.min_version <= *self.self_version)
            .collect();
        if fits.is_empty() {
            let best = ok
                .iter()
                .max_by(|a, b| a.version.cmp(&b.version))
                .expect("non-empty");
            return Err(format!(
                "{} needs MicroRaku {} or newer; this is {}",
                best.identity(),
                best.min_version,
                self.self_version
            ));
        }
        let locked_path = |c: &Candidate| -> Option<&LockedPackage> {
            self.lock
                .and_then(|l| l.get(name))
                .filter(|lp| lp.auth == c.auth && lp.version.as_str() == c.version.as_str())
        };
        let installable: Vec<&Candidate> = fits
            .iter()
            .copied()
            .filter(|c| c.other_paths.is_empty() || locked_path(c).is_some())
            .collect();
        for c in &fits {
            if !c.other_paths.is_empty() && locked_path(c).is_none() {
                warnings.push(format!(
                    "{}: the registry lists {} different tarballs for this identity; it is not installable",
                    c.identity(),
                    c.other_paths.len() + 1
                ));
            }
        }
        if installable.is_empty() {
            return Err(format!(
                "{name}: no installable version (see the warnings above)"
            ));
        }
        let chosen: &Candidate = match pin.and_then(|lp| {
            installable
                .iter()
                .find(|c| c.version.as_str() == lp.version.as_str())
        }) {
            Some(c) => c,
            None => {
                let key = |c: &Candidate| (c.api.clone(), c.version.clone());
                let best = installable
                    .iter()
                    .max_by_key(|c| key(c))
                    .expect("non-empty");
                let ties: Vec<&&Candidate> = installable
                    .iter()
                    .filter(|c| key(c) == key(best) && c.version.as_str() != best.version.as_str())
                    .collect();
                if !ties.is_empty() {
                    return Err(format!(
                        "{name}: versions {} and {} are equal; the registry entry is ambiguous",
                        best.version, ties[0].version
                    ));
                }
                best
            }
        };
        let (path, sha256) = match locked_path(chosen) {
            Some(lp) => {
                if lp.path != chosen.path && !chosen.other_paths.contains(&lp.path) {
                    warnings.push(format!(
                        "{}: the registry now lists another tarball for this identity; keeping the locked one",
                        chosen.identity()
                    ));
                }
                (lp.path.clone(), Some(lp.sha256.clone()))
            }
            None => (chosen.path.clone(), None),
        };
        Ok(Picked {
            cand: chosen.clone(),
            path,
            sha256,
            depends: Vec::new(),
        })
    }

    /// Resolves the project's `depends`.
    pub fn resolve(&self, roots: &[DepSpec]) -> Result<Resolution, String> {
        self.resolve_added(roots, &[])
    }

    /// [`resolve`](Self::resolve), naming the roots in `added` as
    /// "required by pkg add": they come from the command line and are not
    /// in META6.json yet.
    pub fn resolve_added(
        &self,
        roots: &[DepSpec],
        added: &[DepSpec],
    ) -> Result<Resolution, String> {
        let mut picks: BTreeMap<String, Picked> = BTreeMap::new();
        let mut warnings = Vec::new();
        for _ in 0..MAX_ROUNDS {
            let mut reqs: BTreeMap<String, (String, Vec<Req>)> = BTreeMap::new();
            let mut queue: VecDeque<Req> = roots
                .iter()
                .map(|s| Req {
                    spec: s.clone(),
                    chain: vec![if added.iter().any(|a| a.name == s.name) {
                        "pkg add".into()
                    } else {
                        "META6.json".into()
                    }],
                })
                .collect();
            let mut expanded = BTreeSet::new();
            while let Some(req) = queue.pop_front() {
                let (name, auth) = self.target(&req)?;
                let entry = reqs
                    .entry(name.clone())
                    .or_insert_with(|| (auth.clone(), Vec::new()));
                if entry.0 != auth {
                    return Err(format!(
                        "{name} is required from two auths, {} ({}) and {auth} ({}); one project links one",
                        entry.0,
                        entry.1[0].from(),
                        req.from()
                    ));
                }
                entry.1.push(req.clone());
                if expanded.insert(name.clone()) {
                    if let Some(p) = picks.get(&name) {
                        for d in &p.cand.depends {
                            if let Dep::Pkg(spec) = d {
                                let mut chain = req.chain.clone();
                                chain.push(p.cand.identity());
                                queue.push_back(Req {
                                    spec: spec.clone(),
                                    chain,
                                });
                            }
                        }
                    }
                }
            }
            warnings.clear();
            let mut next = BTreeMap::new();
            for (name, (auth, rs)) in &reqs {
                next.insert(name.clone(), self.pick(name, auth, rs, &mut warnings)?);
            }
            let same = next.len() == picks.len()
                && next.iter().zip(picks.iter()).all(|((a, p), (b, q))| {
                    a == b && p.cand.identity() == q.cand.identity() && p.path == q.path
                });
            picks = next;
            if same {
                return self.finish(picks, warnings);
            }
        }
        let now: Vec<String> = picks.values().map(|p| p.cand.identity()).collect();
        Err(format!(
            "resolution did not settle after {MAX_ROUNDS} rounds (last choice: {}); pin versions in META6.json depends",
            now.join(", ")
        ))
    }

    fn finish(
        &self,
        mut picks: BTreeMap<String, Picked>,
        warnings: Vec<String>,
    ) -> Result<Resolution, String> {
        let ids: BTreeMap<String, String> = picks
            .iter()
            .map(|(n, p)| (n.clone(), p.cand.identity()))
            .collect();
        let mut modules: BTreeMap<String, String> = BTreeMap::new();
        for p in picks.values_mut() {
            let mut deps = BTreeSet::new();
            for d in &p.cand.depends {
                if let Dep::Pkg(spec) = d {
                    let req = Req {
                        spec: spec.clone(),
                        chain: vec![p.cand.identity()],
                    };
                    let (name, _) = self.target(&req)?;
                    deps.insert(ids[&name].clone());
                }
            }
            p.depends = deps.into_iter().collect();
            for (m, _) in &p.cand.provides {
                if let Some(other) = modules.insert(m.clone(), p.cand.name.clone()) {
                    return Err(format!(
                        "module {m} is provided by both {other} and {}; one project links one",
                        p.cand.name
                    ));
                }
            }
        }
        Ok(Resolution {
            picks: picks.into_values().collect(),
            warnings,
        })
    }
}

/// Why a lock cannot be used as it is.
#[derive(Debug, PartialEq, Eq)]
pub enum LockState {
    /// It satisfies the project.
    Good,
    /// It no longer matches the project's `depends` (the reason): resolve
    /// again (or fail with `--frozen`).
    Stale(String),
}

/// Whether `lock` serves `roots` as it is: every root requirement is met
/// by a locked package, every locked package is reachable and fits this
/// MicroRaku. A locked auth the project does not trust is an error, never
/// a reason to resolve again: a lock edited to point at another auth must
/// not install it silently.
pub fn check_lock(
    lock: &Lock,
    roots: &[DepSpec],
    trust: &Trust,
    self_version: &Version,
) -> Result<LockState, String> {
    for lp in &lock.packages {
        if !trust.is_trusted(&lp.auth) {
            return Err(format!(
                "microraku.lock has {}, but this project does not trust {} (trusted: {}); add it with `microraku pkg update --trust {}` if you do",
                lp.identity(),
                lp.auth,
                trust.list(),
                lp.auth
            ));
        }
        if lp.min_version > *self_version {
            return Ok(LockState::Stale(format!(
                "{} needs MicroRaku {} or newer; this is {self_version}",
                lp.identity(),
                lp.min_version
            )));
        }
    }
    let mut reached = BTreeSet::new();
    let mut queue: VecDeque<&LockedPackage> = VecDeque::new();
    for spec in roots {
        let found = lock.packages.iter().find(|lp| {
            (lp.name == spec.name || lp.module_path(&spec.name).is_some())
                && spec.auth.as_deref().is_none_or(|a| a == lp.auth)
                && spec.accepts(&lp.version, lp.api.as_ref())
        });
        match found {
            Some(lp) => queue.push_back(lp),
            None => {
                return Ok(LockState::Stale(format!(
                    "nothing in microraku.lock satisfies {spec}"
                )))
            }
        }
    }
    while let Some(lp) = queue.pop_front() {
        if reached.insert(lp.name.clone()) {
            for d in &lp.depends {
                if let Some(dp) = lock.packages.iter().find(|p| p.identity() == *d) {
                    queue.push_back(dp);
                }
            }
        }
    }
    if let Some(extra) = lock.packages.iter().find(|lp| !reached.contains(&lp.name)) {
        return Ok(LockState::Stale(format!(
            "{} is locked but nothing depends on it",
            extra.identity()
        )));
    }
    Ok(LockState::Good)
}

/// Checks an archive's dependencies against the lock: every MicroRaku
/// dependency is met by one of the package's locked `depends`, and each
/// of those is asked for.
pub fn check_locked_depends(lock: &Lock, lp: &LockedPackage, deps: &[Dep]) -> Result<(), String> {
    let locked: Vec<&LockedPackage> = lp
        .depends
        .iter()
        .filter_map(|d| lock.packages.iter().find(|p| p.identity() == *d))
        .collect();
    let mut used = BTreeSet::new();
    for d in deps {
        let Dep::Pkg(spec) = d else { continue };
        let hit = locked.iter().find(|p| {
            (p.name == spec.name || p.module_path(&spec.name).is_some())
                && spec.auth.as_deref().is_none_or(|a| a == p.auth)
                && spec.accepts(&p.version, p.api.as_ref())
        });
        match hit {
            Some(p) => {
                used.insert(p.name.clone());
            }
            None => {
                return Err(format!(
                    "the archive's META6.json depends on {spec}, which microraku.lock does not provide for {}",
                    lp.identity()
                ))
            }
        }
    }
    if let Some(extra) = locked.iter().find(|p| !used.contains(&p.name)) {
        return Err(format!(
            "microraku.lock says {} depends on {}, but its META6.json does not",
            lp.identity(),
            extra.identity()
        ));
    }
    Ok(())
}

/// The distributions `update NAME...` releases: the named ones and what
/// only they need (locked packages reachable through them but not from
/// the rest of the project).
pub fn release_set(lock: &Lock, roots: &[DepSpec], names: &[String]) -> BTreeSet<String> {
    let named: BTreeSet<String> = names.iter().cloned().collect();
    let reach = |skip: &BTreeSet<String>, start: Vec<&LockedPackage>| -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut queue: VecDeque<&LockedPackage> = start.into_iter().collect();
        while let Some(lp) = queue.pop_front() {
            if skip.contains(&lp.name) || !seen.insert(lp.name.clone()) {
                continue;
            }
            for d in &lp.depends {
                if let Some(dp) = lock.packages.iter().find(|p| p.identity() == *d) {
                    queue.push_back(dp);
                }
            }
        }
        seen
    };
    let root_pkgs: Vec<&LockedPackage> = roots
        .iter()
        .filter_map(|s| {
            lock.packages
                .iter()
                .find(|lp| lp.name == s.name || lp.module_path(&s.name).is_some())
        })
        .collect();
    let without = reach(&named, root_pkgs);
    let through = reach(
        &BTreeSet::new(),
        lock.packages
            .iter()
            .filter(|lp| named.contains(&lp.name))
            .collect(),
    );
    through
        .into_iter()
        .filter(|n| !without.contains(n))
        .chain(named)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deps::parse_dep_string;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    fn cand(name: &str, ver: &str, auth: &str, deps: &[&str]) -> Candidate {
        Candidate {
            name: name.into(),
            version: Version::parse(ver).unwrap(),
            auth: auth.into(),
            api: None,
            path: format!("M/IC/{}/{SHA}.tar.gz", name.replace("::", "_")),
            other_paths: vec![],
            min_version: Version::parse("0.1.0").unwrap(),
            depends: deps
                .iter()
                .map(|d| parse_dep_string(name, d).unwrap())
                .collect(),
            provides: vec![(name.into(), "lib/X.rakumod".into())],
            description: String::new(),
            tags: vec![],
        }
    }

    fn spec(s: &str) -> DepSpec {
        match parse_dep_string("META6.json", s).unwrap() {
            Dep::Pkg(p) => p,
            Dep::Builtin(_) => panic!(),
        }
    }

    const OFF: &str = "zef:microraku";

    fn run(
        cands: Vec<Candidate>,
        roots: &[&str],
        trust: &[&str],
        lock: Option<&Lock>,
        release: Release,
    ) -> Result<Vec<String>, String> {
        let index = Index {
            candidates: cands,
            rejected: vec![],
            source: "test".into(),
        };
        let trust = Trust::new(trust.iter().map(|s| s.to_string()).collect());
        let v = Version::parse("0.1.0").unwrap();
        let r = Resolver {
            index: &index,
            lock,
            release: &release,
            trust: &trust,
            self_version: &v,
        };
        let roots: Vec<DepSpec> = roots.iter().map(|s| spec(s)).collect();
        r.resolve(&roots)
            .map(|res| res.picks.iter().map(|p| p.cand.identity()).collect())
    }

    fn base() -> Vec<Candidate> {
        vec![
            cand(
                "MicroRaku::Blinky",
                "0.1.0",
                OFF,
                &["Board", "MicroRaku::Timing:ver<1.0+>"],
            ),
            cand(
                "MicroRaku::Blinky",
                "0.2.0",
                OFF,
                &["Board", "MicroRaku::Timing:ver<1.0+>"],
            ),
            cand("MicroRaku::Blinky", "9.9.9", "zef:mallory", &[]),
            cand("MicroRaku::Timing", "1.0.1", OFF, &[]),
            cand("MicroRaku::Timing", "1.2.0", OFF, &[]),
            cand("MicroRaku::Timing", "2.0.0", OFF, &[]),
        ]
    }

    #[test]
    fn highest_trusted_version_and_dependencies() {
        let got = run(base(), &["MicroRaku::Blinky"], &[], None, Release::None).unwrap();
        assert_eq!(
            got,
            [
                "MicroRaku::Blinky:ver<0.2.0>:auth<zef:microraku>",
                "MicroRaku::Timing:ver<2.0.0>:auth<zef:microraku>"
            ]
        );
    }

    #[test]
    fn trust_filters_before_version_choice() {
        let mut only_mallory = base();
        only_mallory.retain(|c| c.auth != OFF || c.name != "MicroRaku::Blinky");
        let e = run(
            only_mallory.clone(),
            &["MicroRaku::Blinky"],
            &[],
            None,
            Release::None,
        )
        .unwrap_err();
        assert!(e.contains("no trusted distribution matches (zef:mallory has 9.9.9; trusted: zef:microraku); rerun with --trust zef:mallory"), "{e}");
        let got = run(
            only_mallory,
            &["MicroRaku::Blinky"],
            &["zef:mallory"],
            None,
            Release::None,
        )
        .unwrap();
        assert_eq!(got, ["MicroRaku::Blinky:ver<9.9.9>:auth<zef:mallory>"]);
        // The official tier wins over a project-trusted auth for the same name.
        let got = run(
            base(),
            &["MicroRaku::Blinky"],
            &["zef:mallory"],
            None,
            Release::None,
        )
        .unwrap();
        assert!(got[0].ends_with("auth<zef:microraku>"), "{got:?}");
        // An explicit untrusted auth is refused.
        let e = run(
            base(),
            &["MicroRaku::Blinky:auth<zef:mallory>"],
            &[],
            None,
            Release::None,
        )
        .unwrap_err();
        assert!(e.contains("is not trusted by this project"), "{e}");
    }

    #[test]
    fn two_trusted_auths_are_ambiguous() {
        let cands = vec![
            cand("MicroRaku::X", "1", "zef:a", &[]),
            cand("MicroRaku::X", "2", "zef:b", &[]),
        ];
        let e = run(
            cands.clone(),
            &["MicroRaku::X"],
            &["zef:a", "zef:b"],
            None,
            Release::None,
        )
        .unwrap_err();
        assert!(e.contains("ambiguous"), "{e}");
        let got = run(
            cands,
            &["MicroRaku::X:auth<zef:a>"],
            &["zef:a", "zef:b"],
            None,
            Release::None,
        )
        .unwrap();
        assert_eq!(got, ["MicroRaku::X:ver<1>:auth<zef:a>"]);
    }

    #[test]
    fn provides_and_name_matches_resolve_together() {
        let mut timing = cand("MicroRaku::Timing", "1.0.1", OFF, &[]);
        timing
            .provides
            .push(("MicroRaku::Timing::Ticks".into(), "lib/T.rakumod".into()));
        let ticks = cand("MicroRaku::Timing::Ticks", "5.0", OFF, &[]);
        let got = run(
            vec![timing.clone()],
            &["MicroRaku::Timing::Ticks"],
            &[],
            None,
            Release::None,
        )
        .unwrap();
        assert_eq!(got, ["MicroRaku::Timing:ver<1.0.1>:auth<zef:microraku>"]);
        let e = run(
            vec![timing, ticks],
            &["MicroRaku::Timing::Ticks"],
            &[],
            None,
            Release::None,
        )
        .unwrap_err();
        assert!(e.contains("ambiguous"), "{e}");
    }

    #[test]
    fn conflicts_list_requirements() {
        let mut c = base();
        c.push(cand(
            "MicroRaku::Old",
            "1.0",
            OFF,
            &["MicroRaku::Timing:ver<1.0.1>"],
        ));
        let e = run(
            c,
            &["MicroRaku::Old", "MicroRaku::Timing:ver<2+>"],
            &[],
            None,
            Release::None,
        )
        .unwrap_err();
        assert!(e.contains("no version satisfies every requirement"), "{e}");
        assert!(
            e.contains("MicroRaku::Timing:ver<2+> (required by META6.json)"),
            "{e}"
        );
        assert!(e.contains("MicroRaku::Timing:ver<1.0.1> (required by META6.json -> MicroRaku::Old:ver<1.0>:auth<zef:microraku>)"), "{e}");
    }

    #[test]
    fn diamond_settles_on_the_common_version() {
        let c = vec![
            cand("MicroRaku::L", "1", OFF, &["MicroRaku::Base:ver<1.2+>"]),
            cand("MicroRaku::R", "1", OFF, &["MicroRaku::Base:ver<1.3>"]),
            cand("MicroRaku::Base", "1.2", OFF, &[]),
            cand("MicroRaku::Base", "1.3", OFF, &[]),
            cand("MicroRaku::Base", "1.4", OFF, &[]),
        ];
        let got = run(
            c,
            &["MicroRaku::L", "MicroRaku::R"],
            &[],
            None,
            Release::None,
        )
        .unwrap();
        assert!(
            got.contains(&"MicroRaku::Base:ver<1.3>:auth<zef:microraku>".to_string()),
            "{got:?}"
        );
    }

    #[test]
    fn min_version_is_checked() {
        let mut f = cand("MicroRaku::Future", "1.0.0", OFF, &[]);
        f.min_version = Version::parse("99.0.0").unwrap();
        let e = run(vec![f], &["MicroRaku::Future"], &[], None, Release::None).unwrap_err();
        assert_eq!(e, "MicroRaku::Future:ver<1.0.0>:auth<zef:microraku> needs MicroRaku 99.0.0 or newer; this is 0.1.0");
    }

    fn lock_of(picks: &[(&str, &str, &str)]) -> Lock {
        Lock {
            packages: picks
                .iter()
                .map(|(n, v, a)| LockedPackage {
                    name: n.to_string(),
                    version: Version::parse(v).unwrap(),
                    auth: a.to_string(),
                    api: None,
                    path: format!("M/IC/{}/{SHA}.tar.gz", n.replace("::", "_")),
                    sha1: SHA.into(),
                    sha256: "a".repeat(64),
                    min_version: Version::parse("0.1.0").unwrap(),
                    depends: vec![],
                    provides: vec![(n.to_string(), "lib/X.rakumod".into())],
                })
                .collect(),
        }
    }

    #[test]
    fn locked_versions_are_kept_until_released() {
        let lock = lock_of(&[
            ("MicroRaku::Blinky", "0.1.0", OFF),
            ("MicroRaku::Timing", "1.0.1", OFF),
        ]);
        let got = run(
            base(),
            &["MicroRaku::Blinky"],
            &[],
            Some(&lock),
            Release::None,
        )
        .unwrap();
        assert_eq!(
            got,
            [
                "MicroRaku::Blinky:ver<0.1.0>:auth<zef:microraku>",
                "MicroRaku::Timing:ver<1.0.1>:auth<zef:microraku>"
            ]
        );
        let rel = Release::Names(["MicroRaku::Timing".to_string()].into());
        let got = run(base(), &["MicroRaku::Blinky"], &[], Some(&lock), rel).unwrap();
        assert_eq!(got[1], "MicroRaku::Timing:ver<2.0.0>:auth<zef:microraku>");
        let got = run(
            base(),
            &["MicroRaku::Blinky"],
            &[],
            Some(&lock),
            Release::All,
        )
        .unwrap();
        assert_eq!(got[0], "MicroRaku::Blinky:ver<0.2.0>:auth<zef:microraku>");
    }

    #[test]
    fn a_pinned_auth_is_never_replaced() {
        let mut c = base();
        c.retain(|x| x.name != "MicroRaku::Blinky" || x.auth != OFF);
        let lock = lock_of(&[("MicroRaku::Blinky", "9.9.9", "zef:mallory")]);
        // Trusted: the pin holds, even though nothing else changed.
        let got = run(
            c.clone(),
            &["MicroRaku::Blinky"],
            &["zef:mallory"],
            Some(&lock),
            Release::None,
        )
        .unwrap();
        assert_eq!(got, ["MicroRaku::Blinky:ver<9.9.9>:auth<zef:mallory>"]);
        // The official one appears later: the pin still holds.
        let mut with_official = c;
        with_official.push(cand("MicroRaku::Blinky", "0.3.0", OFF, &[]));
        let got = run(
            with_official,
            &["MicroRaku::Blinky"],
            &["zef:mallory"],
            Some(&lock),
            Release::None,
        )
        .unwrap();
        assert_eq!(got, ["MicroRaku::Blinky:ver<9.9.9>:auth<zef:mallory>"]);
    }

    #[test]
    fn duplicate_tarballs_are_installable_only_when_locked() {
        let mut c = base();
        c[1].other_paths
            .push("M/IC/OTHER/ffffffffffffffffffffffffffffffffffffffff.tar.gz".into());
        let got = run(c.clone(), &["MicroRaku::Blinky"], &[], None, Release::None).unwrap();
        assert_eq!(got[0], "MicroRaku::Blinky:ver<0.1.0>:auth<zef:microraku>");
        let lock = lock_of(&[
            ("MicroRaku::Blinky", "0.2.0", OFF),
            ("MicroRaku::Timing", "2.0.0", OFF),
        ]);
        let got = run(c, &["MicroRaku::Blinky"], &[], Some(&lock), Release::All).unwrap();
        assert_eq!(got[0], "MicroRaku::Blinky:ver<0.2.0>:auth<zef:microraku>");
    }

    #[test]
    fn removed_from_the_registry() {
        let lock = lock_of(&[("MicroRaku::Gone", "1.0", OFF)]);
        let e = run(
            base(),
            &["MicroRaku::Gone"],
            &[],
            Some(&lock),
            Release::None,
        )
        .unwrap_err();
        assert!(e.contains("removed from the registry"), "{e}");
    }

    #[test]
    fn equal_versions_with_different_text_are_ambiguous() {
        let c = vec![
            cand("MicroRaku::E", "0.5", OFF, &[]),
            cand("MicroRaku::E", "0.5.0", OFF, &[]),
        ];
        let e = run(c, &["MicroRaku::E"], &[], None, Release::None).unwrap_err();
        assert!(e.contains("are equal"), "{e}");
    }

    #[test]
    fn lock_checks() {
        let v = Version::parse("0.1.0").unwrap();
        let mut lock = lock_of(&[
            ("MicroRaku::Blinky", "0.2.0", OFF),
            ("MicroRaku::Timing", "1.0.1", OFF),
        ]);
        lock.packages[0].depends = vec!["MicroRaku::Timing:ver<1.0.1>:auth<zef:microraku>".into()];
        let t = Trust::new(vec![]);
        assert_eq!(
            check_lock(&lock, &[spec("MicroRaku::Blinky:ver<0.2+>")], &t, &v).unwrap(),
            LockState::Good
        );
        assert!(matches!(
            check_lock(&lock, &[spec("MicroRaku::Blinky:ver<0.3+>")], &t, &v).unwrap(),
            LockState::Stale(_)
        ));
        assert!(matches!(
            check_lock(&lock, &[spec("MicroRaku::Timing")], &t, &v).unwrap(),
            LockState::Stale(_)
        ));
        lock.packages[1].auth = "zef:mallory".into();
        lock.packages[0].depends = vec!["MicroRaku::Timing:ver<1.0.1>:auth<zef:mallory>".into()];
        let e = check_lock(&lock, &[spec("MicroRaku::Blinky")], &t, &v).unwrap_err();
        assert!(e.contains("does not trust zef:mallory"), "{e}");
    }

    #[test]
    fn update_releases_what_only_the_name_needs() {
        let mut lock = lock_of(&[
            ("MicroRaku::A", "1", OFF),
            ("MicroRaku::B", "1", OFF),
            ("MicroRaku::C", "1", OFF),
            ("MicroRaku::D", "1", OFF),
        ]);
        // A -> C, B -> C, B -> D
        lock.packages[0].depends = vec!["MicroRaku::C:ver<1>:auth<zef:microraku>".into()];
        lock.packages[1].depends = vec![
            "MicroRaku::C:ver<1>:auth<zef:microraku>".into(),
            "MicroRaku::D:ver<1>:auth<zef:microraku>".into(),
        ];
        let roots = [spec("MicroRaku::A"), spec("MicroRaku::B")];
        let got: Vec<String> = release_set(&lock, &roots, &["MicroRaku::B".into()])
            .into_iter()
            .collect();
        assert_eq!(got, ["MicroRaku::B", "MicroRaku::D"]);
    }
}
