//! The `microraku pkg` commands (ADR 0013, "Commands", with the phase-2
//! changes). Each takes a [`Ctx`]: the settings, a [`Fetcher`] (the CLI's
//! curl transport, or a test's fake) and where to print.
//!
//! Every command that changes the project downloads and stores
//! everything first and writes `microraku.lock` and `META6.json` last, so a
//! failed download, checksum or check leaves both unchanged.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use dist::{find_project_root, rules, Lock, LockedPackage, Version, DISTS_DIR};

use crate::deps::{parse_dep_string, Dep, DepSpec};
use crate::extract::{install_tarball, verify_tarball, Expect};
use crate::fetch::{join, Fetcher};
use crate::index::{self, temp_path, Index, Refresh};
use crate::project::{CacheDir, Manifest};
use crate::resolve::{
    check_lock, check_locked_depends, release_set, LockState, Picked, Release, Resolver, Trust,
};
use crate::settings::Settings;
use crate::SELF_VERSION;

/// What a command needs from its caller.
pub struct Ctx<'a> {
    /// Index, mirror, cache, limits.
    pub settings: &'a Settings,
    /// Downloads.
    pub fetcher: &'a dyn Fetcher,
    /// The directory the command runs in (the project root is found from
    /// here).
    pub cwd: PathBuf,
    /// Results (`list`, `search`, `check`).
    pub out: &'a mut dyn Write,
    /// Progress, warnings.
    pub err: &'a mut dyn Write,
}

impl Ctx<'_> {
    fn say(&mut self, s: &str) {
        let _ = writeln!(self.out, "{}", crate::text::clean(s));
    }

    fn note(&mut self, s: &str) {
        let _ = writeln!(self.err, "{}", crate::text::clean(s));
    }

    fn warn(&mut self, s: &str) {
        let _ = writeln!(self.err, "warning: {}", crate::text::clean(s));
    }

    fn root(&self) -> PathBuf {
        find_project_root(&self.cwd)
    }

    fn index(&mut self, refresh: Refresh) -> Result<Index, String> {
        let settings = self.settings;
        let fetcher = self.fetcher;
        let mut warnings = Vec::new();
        let idx = index::load(settings, fetcher, refresh, &mut |w| {
            warnings.push(w.to_string())
        });
        for w in warnings {
            self.warn(&w);
        }
        idx
    }
}

fn self_version() -> Version {
    Version::parse(SELF_VERSION).expect("the workspace version is numeric")
}

fn require_manifest(root: &Path) -> Result<Manifest, String> {
    Manifest::read(root)?.ok_or_else(|| {
        format!(
            "no META6.json in {} (or above it): run `microraku pkg add NAME` to start a project here",
            root.display()
        )
    })
}

fn trust_of(manifest: &Manifest, extra: &[String]) -> Result<Trust, String> {
    let mut project = manifest.trust()?;
    for a in extra {
        rules::check_auth(a).map_err(|e| format!("--trust: {e}"))?;
        if !project.contains(a) && a != dist::OFFICIAL_AUTH {
            project.push(a.clone());
        }
    }
    Ok(Trust::new(project))
}

fn describe(lp: &LockedPackage, trust: &Trust) -> String {
    let api = lp
        .api
        .as_ref()
        .map(|a| format!(" api {a}"))
        .unwrap_or_default();
    format!(
        "{} {}{api} ({}, {})",
        lp.name,
        lp.version,
        lp.auth,
        trust.tier(&lp.auth)
    )
}

/// Downloads a tarball into the cache, verifies it and stores it;
/// returns its sha256.
fn fetch_and_store(
    ctx: &mut Ctx,
    cache: &CacheDir,
    what: &str,
    path: &str,
    sha256: Option<&str>,
    expect: &Expect,
) -> Result<String, String> {
    let settings = ctx.settings;
    let url = join(&settings.mirror, path);
    ctx.note(&format!("Fetching {what}"));
    let tmp = temp_path(&cache.dir.join("tmp"), "t");
    let result = (|| {
        ctx.fetcher
            .fetch(&url, &tmp, settings.limits.max_tarball, None)
            .map_err(|e| {
                if e.is_gone() {
                    format!("{what}: the registry no longer has its tarball ({url}): it was removed from the registry")
                } else {
                    format!("{what}: {}", e.message)
                }
            })?;
        let sha256 = verify_tarball(&tmp, rules::path_sha1(path), sha256, &settings.limits)
            .map_err(|e| format!("{what}: {e}"))?;
        install_tarball(&tmp, &cache.dir, &sha256, expect, settings)
            .map_err(|e| format!("{what}: {e}"))?;
        Ok(sha256)
    })();
    let _ = std::fs::remove_file(&tmp);
    result
}

/// Makes sure every pick is installed and returns the new lock.
fn materialize(
    ctx: &mut Ctx,
    root: &Path,
    cache: &CacheDir,
    picks: &[Picked],
) -> Result<Lock, String> {
    let mut packages = Vec::new();
    for p in picks {
        let c = &p.cand;
        let provisional = LockedPackage {
            name: c.name.clone(),
            version: c.version.clone(),
            auth: c.auth.clone(),
            api: c.api.clone(),
            path: p.path.clone(),
            sha1: rules::path_sha1(&p.path).to_string(),
            sha256: p.sha256.clone().unwrap_or_default(),
            min_version: c.min_version.clone(),
            depends: p.depends.clone(),
            provides: {
                let mut v = c.provides.clone();
                v.sort();
                v
            },
        };
        let installed = p.sha256.is_some() && provisional.verify_installed(root).is_ok();
        let sha256 = if installed {
            provisional.sha256.clone()
        } else {
            let want = c.depends.clone();
            let check = move |got: &[Dep]| -> Result<(), String> {
                let a: BTreeSet<String> = got.iter().map(dep_text).collect();
                let b: BTreeSet<String> = want.iter().map(dep_text).collect();
                if a == b {
                    Ok(())
                } else {
                    Err("the archive's META6.json depends differ from the index".into())
                }
            };
            let expect = Expect {
                name: &c.name,
                version: &c.version,
                auth: &c.auth,
                api: c.api.as_ref(),
                min_version: &c.min_version,
                provides: &c.provides,
                depends: &check,
            };
            fetch_and_store(
                ctx,
                cache,
                &c.identity(),
                &p.path,
                p.sha256.as_deref(),
                &expect,
            )?
        };
        packages.push(LockedPackage {
            sha256,
            ..provisional
        });
    }
    packages.sort_by(|a, b| a.name.cmp(&b.name));
    let lock = Lock { packages };
    lock.validate()?;
    Ok(lock)
}

fn dep_text(d: &Dep) -> String {
    match d {
        Dep::Builtin(n) => n.clone(),
        Dep::Pkg(s) => s.to_string(),
    }
}

/// Installs every locked package that is missing or damaged.
fn install_locked(
    ctx: &mut Ctx,
    root: &Path,
    cache: &CacheDir,
    lock: &Lock,
) -> Result<usize, String> {
    let mut fetched = 0;
    for lp in &lock.packages {
        if lp.verify_installed(root).is_ok() {
            continue;
        }
        let check = |got: &[Dep]| check_locked_depends(lock, lp, got);
        let expect = Expect {
            name: &lp.name,
            version: &lp.version,
            auth: &lp.auth,
            api: lp.api.as_ref(),
            min_version: &lp.min_version,
            provides: &lp.provides,
            depends: &check,
        };
        fetch_and_store(
            ctx,
            cache,
            &lp.identity(),
            &lp.path,
            Some(&lp.sha256),
            &expect,
        )?;
        fetched += 1;
    }
    Ok(fetched)
}

fn resolve(
    ctx: &mut Ctx,
    index: &Index,
    lock: Option<&Lock>,
    release: &Release,
    trust: &Trust,
    roots: &[DepSpec],
    added: &[DepSpec],
) -> Result<Vec<Picked>, String> {
    let v = self_version();
    let r = Resolver {
        index,
        lock,
        release,
        trust,
        self_version: &v,
    };
    let res = r.resolve_added(roots, added)?;
    for w in &res.warnings {
        ctx.warn(w);
    }
    Ok(res.picks)
}

/// Prints what changed between two locks.
fn report_changes(ctx: &mut Ctx, old: Option<&Lock>, new: &Lock, trust: &Trust) {
    let old_map: BTreeMap<&str, &LockedPackage> = old
        .map(|l| l.packages.iter().map(|p| (p.name.as_str(), p)).collect())
        .unwrap_or_default();
    let new_map: BTreeMap<&str, &LockedPackage> =
        new.packages.iter().map(|p| (p.name.as_str(), p)).collect();
    for (name, p) in &new_map {
        match old_map.get(name) {
            None => ctx.note(&format!("Locked {}", describe(p, trust))),
            Some(o) if o.identity() != p.identity() => ctx.note(&format!(
                "Updated {} {} -> {} ({})",
                name, o.version, p.version, p.auth
            )),
            Some(_) => {}
        }
    }
    for (name, o) in &old_map {
        if !new_map.contains_key(name) {
            ctx.note(&format!("Unlocked {} {}", name, o.version));
        }
    }
}

fn write_lock(root: &Path, lock: &Lock) -> Result<(), String> {
    lock.write(root)
        .map_err(|e| format!("{}: {e}", root.join(dist::LOCK_FILE).display()))
}

/// Options of `pkg add`.
#[derive(Default, Debug, Clone)]
pub struct AddOptions {
    /// `--ver V` (with one SPEC).
    pub ver: Option<String>,
    /// `--auth A`.
    pub auth: Option<String>,
    /// `--api A`.
    pub api: Option<String>,
    /// `--trust AUTH`.
    pub trust: Vec<String>,
}

/// `pkg add SPEC...`.
pub fn add(ctx: &mut Ctx, specs: &[String], opts: &AddOptions) -> Result<(), String> {
    if specs.is_empty() {
        return Err("pkg add needs at least one distribution name".into());
    }
    let flags = opts.ver.is_some() || opts.auth.is_some() || opts.api.is_some();
    if flags && specs.len() != 1 {
        return Err("--ver, --auth and --api apply to one SPEC; add the others separately".into());
    }
    let mut wanted = Vec::new();
    for s in specs {
        let mut text = s.clone();
        for (k, v) in [("ver", &opts.ver), ("auth", &opts.auth), ("api", &opts.api)] {
            if let Some(v) = v {
                text.push_str(&format!(":{k}<{v}>"));
            }
        }
        match parse_dep_string("the command line", &text)? {
            Dep::Pkg(spec) => wanted.push(spec),
            Dep::Builtin(n) => {
                return Err(format!(
                    "{n} is built into MicroRaku; there is nothing to add"
                ))
            }
        }
    }
    let root = ctx.root();
    // A failed first `add` leaves no `.microraku/` behind.
    let fresh = std::fs::symlink_metadata(root.join(dist::CACHE_DIR)).is_err();
    let r = add_resolved(ctx, &root, &wanted, opts);
    if r.is_err() && fresh {
        crate::extract::remove_tree(&root.join(dist::CACHE_DIR));
    }
    r
}

/// The part of `add` that changes the project.
fn add_resolved(
    ctx: &mut Ctx,
    root: &Path,
    wanted: &[DepSpec],
    opts: &AddOptions,
) -> Result<(), String> {
    let root = root.to_path_buf();
    let created = Manifest::read(&root)?.is_none();
    let mut manifest =
        Manifest::read(&root)?.unwrap_or_else(|| Manifest::new_minimal(&root, SELF_VERSION));
    let cache = CacheDir::open(&root)?;
    cache.clean_tmp();
    let trust = trust_of(&manifest, &opts.trust)?;
    let old_lock = Lock::read(&root)?;
    let index = ctx.index(Refresh::Always)?;
    let mut roots: Vec<DepSpec> = manifest
        .package_depends()?
        .into_iter()
        .filter(|d| !wanted.iter().any(|w| w.name == d.name))
        .collect();
    roots.extend(wanted.iter().cloned());
    let picks = resolve(
        ctx,
        &index,
        old_lock.as_ref(),
        &Release::None,
        &trust,
        &roots,
        wanted,
    )?;
    let lock = materialize(ctx, &root, &cache, &picks)?;
    for w in wanted {
        let entry = if w.has_adverbs() {
            w.to_string()
        } else {
            let p = picks
                .iter()
                .find(|p| p.cand.matches(&w.name))
                .ok_or("internal error: an added spec was not resolved")?;
            let mut e = format!("{}:ver<{}+>:auth<{}>", w.name, p.cand.version, p.cand.auth);
            if let Some(api) = &p.cand.api {
                e.push_str(&format!(":api<{api}>"));
            }
            e
        };
        manifest.set_dependency(&w.name, &entry)?;
        ctx.note(&format!("Added {entry} to META6.json depends"));
    }
    for a in &opts.trust {
        if manifest.add_trust(a) {
            ctx.note(&format!("Trusting {a} (META6.json microraku.trust)"));
        }
    }
    report_changes(ctx, old_lock.as_ref(), &lock, &trust);
    write_lock(&root, &lock)?;
    manifest.write()?;
    if created {
        ctx.note(&format!("Created {}", manifest.path.display()));
    }
    Ok(())
}

/// `pkg install [--frozen]`.
pub fn install(ctx: &mut Ctx, frozen: bool) -> Result<(), String> {
    let root = ctx.root();
    let manifest = require_manifest(&root)?;
    let cache = CacheDir::open(&root)?;
    cache.clean_tmp();
    let trust = trust_of(&manifest, &[])?;
    let roots = manifest.package_depends()?;
    let old_lock = Lock::read(&root)?;
    let state = match &old_lock {
        Some(lock) => check_lock(lock, &roots, &trust, &self_version())?,
        None => LockState::Stale("there is no microraku.lock".into()),
    };
    match state {
        LockState::Good => {
            let lock = old_lock.expect("Good needs a lock");
            let n = install_locked(ctx, &root, &cache, &lock)?;
            ctx.note(&format!(
                "{} packages locked, {n} installed now; up to date",
                lock.packages.len()
            ));
            Ok(())
        }
        LockState::Stale(why) => {
            if frozen {
                return Err(format!(
                    "microraku.lock is out of date ({why}) and --frozen is set"
                ));
            }
            ctx.note(&format!("Resolving: {why}"));
            let index = ctx.index(Refresh::Always)?;
            let picks = resolve(
                ctx,
                &index,
                old_lock.as_ref(),
                &Release::None,
                &trust,
                &roots,
                &[],
            )?;
            let lock = materialize(ctx, &root, &cache, &picks)?;
            report_changes(ctx, old_lock.as_ref(), &lock, &trust);
            write_lock(&root, &lock)?;
            Ok(())
        }
    }
}

/// Options of `pkg update`.
#[derive(Default, Debug, Clone)]
pub struct UpdateOptions {
    /// `--trust AUTH`.
    pub trust: Vec<String>,
    /// `--dry-run`: say what would change.
    pub dry_run: bool,
}

/// `pkg update [NAME...]`.
pub fn update(ctx: &mut Ctx, names: &[String], opts: &UpdateOptions) -> Result<(), String> {
    let root = ctx.root();
    let mut manifest = require_manifest(&root)?;
    let cache = CacheDir::open(&root)?;
    cache.clean_tmp();
    let trust = trust_of(&manifest, &opts.trust)?;
    let roots = manifest.package_depends()?;
    let old_lock = Lock::read(&root)?;
    let release = if names.is_empty() {
        Release::All
    } else {
        let Some(lock) = &old_lock else {
            return Err("no microraku.lock: run `microraku pkg install` first".into());
        };
        for n in names {
            if lock.get(n).is_none() {
                return Err(format!("{n} is not in microraku.lock"));
            }
        }
        Release::Names(release_set(lock, &roots, names))
    };
    let index = ctx.index(Refresh::Always)?;
    if let Some(lock) = &old_lock {
        for lp in &lock.packages {
            let listed = index.candidates.iter().any(|c| {
                c.name == lp.name && c.auth == lp.auth && c.version.as_str() == lp.version.as_str()
            });
            if !listed {
                ctx.warn(&format!(
                    "{} is no longer in the package index (removed from the registry)",
                    lp.identity()
                ));
            }
        }
    }
    let picks = resolve(ctx, &index, old_lock.as_ref(), &release, &trust, &roots, &[])?;
    if opts.dry_run {
        let old: BTreeMap<&str, &LockedPackage> = old_lock
            .iter()
            .flat_map(|l| l.packages.iter())
            .map(|p| (p.name.as_str(), p))
            .collect();
        let mut changes = 0;
        for p in &picks {
            match old.get(p.cand.name.as_str()) {
                Some(o) if o.identity() == p.cand.identity() => {}
                Some(o) => {
                    changes += 1;
                    ctx.say(&format!(
                        "{} {} -> {} ({})",
                        p.cand.name, o.version, p.cand.version, p.cand.auth
                    ));
                }
                None => {
                    changes += 1;
                    ctx.say(&format!(
                        "{} (new) -> {} ({})",
                        p.cand.name, p.cand.version, p.cand.auth
                    ));
                }
            }
        }
        for name in old.keys() {
            if !picks.iter().any(|p| p.cand.name == *name) {
                changes += 1;
                ctx.say(&format!("{name}: no longer needed"));
            }
        }
        if changes == 0 {
            ctx.say("everything is up to date");
        }
        return Ok(());
    }
    let lock = materialize(ctx, &root, &cache, &picks)?;
    let mut trusted_now = false;
    for a in &opts.trust {
        if manifest.add_trust(a) {
            trusted_now = true;
            ctx.note(&format!("Trusting {a} (META6.json microraku.trust)"));
        }
    }
    report_changes(ctx, old_lock.as_ref(), &lock, &trust);
    write_lock(&root, &lock)?;
    if trusted_now {
        manifest.write()?;
    }
    Ok(())
}

/// `pkg remove NAME...`: never needs the index (the lock only shrinks).
pub fn remove(ctx: &mut Ctx, names: &[String]) -> Result<(), String> {
    if names.is_empty() {
        return Err("pkg remove needs at least one name".into());
    }
    let root = ctx.root();
    let mut manifest = require_manifest(&root)?;
    let _cache = CacheDir::open(&root)?;
    for n in names {
        if !manifest.remove_dependency(n)? {
            return Err(format!("{n} is not in META6.json depends"));
        }
    }
    let roots = manifest.package_depends()?;
    let trust = trust_of(&manifest, &[])?;
    let old_lock = Lock::read(&root)?;
    if let Some(old) = &old_lock {
        let mut keep: BTreeSet<String> = BTreeSet::new();
        let mut queue: Vec<&LockedPackage> = roots
            .iter()
            .filter_map(|s| {
                old.packages
                    .iter()
                    .find(|lp| lp.name == s.name || lp.module_path(&s.name).is_some())
            })
            .collect();
        while let Some(lp) = queue.pop() {
            if keep.insert(lp.name.clone()) {
                queue.extend(
                    lp.depends
                        .iter()
                        .filter_map(|d| old.packages.iter().find(|p| p.identity() == *d)),
                );
            }
        }
        let lock = Lock {
            packages: old
                .packages
                .iter()
                .filter(|p| keep.contains(&p.name))
                .cloned()
                .collect(),
        };
        report_changes(ctx, Some(old), &lock, &trust);
        write_lock(&root, &lock)?;
    }
    manifest.write()?;
    for n in names {
        ctx.note(&format!("Removed {n} from META6.json depends"));
    }
    Ok(())
}

/// `pkg list`: the locked packages as a tree.
pub fn list(ctx: &mut Ctx) -> Result<(), String> {
    let root = ctx.root();
    let manifest = require_manifest(&root)?;
    let trust = trust_of(&manifest, &[])?;
    let Some(lock) = Lock::read(&root)? else {
        ctx.say("no microraku.lock: nothing is installed (run `microraku pkg install`)");
        return Ok(());
    };
    let roots = manifest.package_depends()?;
    let mut tree = Tree {
        lock: &lock,
        root: &root,
        trust: &trust,
        shown: BTreeSet::new(),
        lines: Vec::new(),
    };
    for spec in &roots {
        match lock
            .packages
            .iter()
            .find(|lp| lp.name == spec.name || lp.module_path(&spec.name).is_some())
        {
            Some(lp) => tree.walk(lp, 0, &mut Vec::new()),
            None => tree
                .lines
                .push(format!("{spec} [not locked: run `microraku pkg install`]")),
        }
    }
    for lp in &lock.packages {
        if !tree.shown.contains(&lp.name) {
            tree.lines.push(format!(
                "{} [not required by META6.json]",
                describe(lp, &trust)
            ));
        }
    }
    for line in tree.lines {
        ctx.say(&line);
    }
    Ok(())
}

/// The lines of `pkg list`.
struct Tree<'a> {
    lock: &'a Lock,
    root: &'a Path,
    trust: &'a Trust,
    shown: BTreeSet<String>,
    lines: Vec<String>,
}

impl Tree<'_> {
    fn walk(&mut self, lp: &LockedPackage, depth: usize, stack: &mut Vec<String>) {
        let missing = if lp.dir(self.root).is_dir() {
            ""
        } else {
            " [not installed]"
        };
        self.lines.push(format!(
            "{}{}{missing}",
            "  ".repeat(depth),
            describe(lp, self.trust)
        ));
        self.shown.insert(lp.name.clone());
        if stack.contains(&lp.name) {
            return;
        }
        stack.push(lp.name.clone());
        let lock = self.lock;
        for d in &lp.depends {
            if let Some(dp) = lock.packages.iter().find(|p| p.identity() == *d) {
                self.walk(dp, depth + 1, stack);
            }
        }
        stack.pop();
    }
}

/// Options of `pkg search`.
#[derive(Default, Debug, Clone)]
pub struct SearchOptions {
    /// Include untrusted auths.
    pub all: bool,
    /// Also list entries that are not installable, and why.
    pub verbose: bool,
}

/// `pkg search [TERM]`.
pub fn search(ctx: &mut Ctx, term: Option<&str>, opts: &SearchOptions) -> Result<(), String> {
    let root = ctx.root();
    let trust = match Manifest::read(&root)? {
        Some(m) => trust_of(&m, &[])?,
        None => Trust::new(Vec::new()),
    };
    let index = ctx.index(Refresh::Ttl(index::SEARCH_TTL))?;
    let needle = term.map(str::to_lowercase);
    let hit = |s: &str| needle.as_ref().is_none_or(|n| s.to_lowercase().contains(n));
    let mut newest: BTreeMap<(String, String), &index::Candidate> = BTreeMap::new();
    for c in &index.candidates {
        if !(hit(&c.name) || hit(&c.description) || c.tags.iter().any(|t| hit(t))) {
            continue;
        }
        if !opts.all && !trust.is_trusted(&c.auth) {
            continue;
        }
        let key = (c.name.clone(), c.auth.clone());
        let better = newest.get(&key).is_none_or(|o| {
            (c.api.clone(), c.version.clone()) > (o.api.clone(), o.version.clone())
        });
        if better {
            newest.insert(key, c);
        }
    }
    let mut hidden = 0;
    if !opts.all {
        hidden = index
            .candidates
            .iter()
            .filter(|c| !trust.is_trusted(&c.auth) && hit(&c.name))
            .map(|c| (&c.name, &c.auth))
            .collect::<BTreeSet<_>>()
            .len();
    }
    for c in newest.values() {
        let desc = if c.description.is_empty() {
            String::new()
        } else {
            format!("  {}", crate::text::one_line(&c.description, 200))
        };
        ctx.say(&format!(
            "{} {}  {} ({}){desc}",
            c.name,
            c.version,
            c.auth,
            trust.tier(&c.auth)
        ));
    }
    if newest.is_empty() {
        ctx.say("no matching MicroRaku distributions");
    }
    if hidden > 0 {
        ctx.note(&format!(
            "({hidden} more from untrusted auths: use --all to see them)"
        ));
    }
    if opts.verbose {
        for r in &index.rejected {
            if hit(&r.what) {
                let auth = r
                    .auth
                    .as_deref()
                    .map(|a| format!(" ({a})"))
                    .unwrap_or_default();
                ctx.say(&format!(
                    "not installable: {}{auth}: {}",
                    crate::text::one_line(&r.what, 200),
                    crate::text::one_line(&r.reason, 400)
                ));
            }
        }
        for c in &index.candidates {
            if !c.other_paths.is_empty() && hit(&c.name) {
                ctx.say(&format!(
                    "not installable: {}: the registry lists {} different tarballs",
                    c.identity(),
                    c.other_paths.len() + 1
                ));
            }
        }
    }
    Ok(())
}

/// `pkg prune`: deletes installed distributions the lock no longer names.
pub fn prune(ctx: &mut Ctx) -> Result<(), String> {
    let root = ctx.root();
    let cache = CacheDir::open(&root)?;
    cache.clean_tmp();
    let keep: BTreeSet<String> = Lock::read(&root)?
        .map(|l| l.packages.into_iter().map(|p| p.sha256).collect())
        .unwrap_or_default();
    let mut removed = 0;
    if let Ok(rd) = std::fs::read_dir(cache.dir.join(DISTS_DIR)) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if rules::is_sha256_hex(&name) && !keep.contains(&name) {
                let trash = temp_path(&cache.dir.join("tmp"), "old");
                if std::fs::rename(e.path(), &trash).is_ok() {
                    crate::extract::remove_tree(&trash);
                    removed += 1;
                }
            }
        }
    }
    ctx.note(&format!(
        "Removed {removed} unused distributions from {}",
        cache.dir.display()
    ));
    Ok(())
}
