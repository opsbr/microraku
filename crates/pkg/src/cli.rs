//! `microraku pkg ...`: argument parsing and dispatch. `port-host` calls
//! [`main`] with the arguments after `pkg`.

use std::path::PathBuf;

use crate::check::{check, CompileCheck};
use crate::commands::{self, AddOptions, Ctx, SearchOptions, UpdateOptions};
use crate::fetch::Transport;
use crate::settings::Settings;

/// The usage text.
pub const USAGE: &str = "usage: microraku pkg <command> [options]

commands:
  add SPEC... [--ver V] [--auth AUTH] [--api A] [--trust AUTH]...
      add MicroRaku:: distributions to META6.json depends, resolve, install
      (SPEC is Name or 'Name:ver<1.2+>:auth<zef:x>'; quote the < and >)
  install [--frozen]
      install what microraku.lock pins (resolving first when the lock is
      missing or out of date; --frozen fails instead)
  update [NAME...] [--trust AUTH]... [--dry-run]
      re-resolve everything (or NAME and what only it needs) to the newest
      versions META6.json allows
  remove NAME...
      remove from META6.json depends and from the lock
  list
      the locked packages as a tree
  search [TERM] [--all] [--verbose]
      MicroRaku distributions in the index (--all: also untrusted auths;
      --verbose: also entries that cannot be installed, and why)
  check [DIR]
      check DIR's META6.json (default .) as a publishable MicroRaku package
  prune
      delete installed distributions microraku.lock no longer names

options: --offline (or MICRORAKU_PKG_OFFLINE=1): never download over the network
env: MICRORAKU_PKG_INDEX (index path or URL), MICRORAKU_PKG_MIRROR (tarball
     base URL or directory), MICRORAKU_PKG_CACHE (per-user cache directory),
     MICRORAKU_PKG_TAR (tar program)
docs: docs/packages.md

exit status: 0 success, 1 failure, 2 usage error";

/// Runs `pkg` with `args` (the words after `pkg`); returns the exit status.
pub fn main(args: &[String]) -> i32 {
    main_with(args, None)
}

/// [`main`] with a compile check for `pkg check`.
pub fn main_with(args: &[String], compile: Option<CompileCheck>) -> i32 {
    match run(args, compile) {
        Ok(code) => code,
        Err(Usage(msg)) => {
            eprintln!("microraku pkg: {}\n\n{USAGE}", crate::text::clean(&msg));
            2
        }
    }
}

struct Usage(String);

/// Parsed words: positional arguments and flags.
struct Args {
    positional: Vec<String>,
    offline: bool,
    frozen: bool,
    dry_run: bool,
    all: bool,
    verbose: bool,
    trust: Vec<String>,
    ver: Option<String>,
    auth: Option<String>,
    api: Option<String>,
}

fn parse(args: &[String], allowed: &[&str]) -> Result<Args, Usage> {
    let mut a = Args {
        positional: Vec::new(),
        offline: false,
        frozen: false,
        dry_run: false,
        all: false,
        verbose: false,
        trust: Vec::new(),
        ver: None,
        auth: None,
        api: None,
    };
    let mut i = 0;
    while i < args.len() {
        let w = args[i].as_str();
        let (flag, inline) = match w.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_string())),
            _ => (w, None),
        };
        if flag.starts_with('-') && flag != "-" {
            if flag != "--offline" && !allowed.contains(&flag) {
                return Err(Usage(format!("unknown option {flag}")));
            }
            let mut value = || -> Result<String, Usage> {
                if let Some(v) = inline.clone() {
                    return Ok(v);
                }
                i += 1;
                args.get(i)
                    .cloned()
                    .ok_or_else(|| Usage(format!("{flag} needs a value")))
            };
            match flag {
                "--offline" => a.offline = true,
                "--frozen" => a.frozen = true,
                "--dry-run" => a.dry_run = true,
                "--all" => a.all = true,
                "--verbose" | "-v" => a.verbose = true,
                "--trust" => a.trust.push(value()?),
                "--ver" | "--version" => a.ver = Some(value()?),
                "--auth" => a.auth = Some(value()?),
                "--api" => a.api = Some(value()?),
                _ => return Err(Usage(format!("unknown option {flag}"))),
            }
        } else {
            a.positional.push(w.to_string());
        }
        i += 1;
    }
    Ok(a)
}

fn run(args: &[String], compile: Option<CompileCheck>) -> Result<i32, Usage> {
    let Some((cmd, rest)) = args.split_first() else {
        return Err(Usage("missing command".into()));
    };
    let allowed: &[&str] = match cmd.as_str() {
        "add" => &["--trust", "--ver", "--version", "--auth", "--api"],
        "install" => &["--frozen"],
        "update" => &["--trust", "--dry-run"],
        "remove" | "list" | "prune" | "check" => &[],
        "search" => &["--all", "--verbose", "-v"],
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            return Ok(0);
        }
        other => return Err(Usage(format!("unknown command '{other}'"))),
    };
    let a = parse(rest, allowed)?;
    let max_positional = match cmd.as_str() {
        "install" | "list" | "prune" => 0,
        "search" | "check" => 1,
        _ => usize::MAX,
    };
    if a.positional.len() > max_positional {
        return Err(Usage(format!(
            "pkg {cmd}: unexpected argument {}",
            a.positional[max_positional]
        )));
    }
    if cmd == "check" {
        let dir = PathBuf::from(a.positional.first().map(String::as_str).unwrap_or("."));
        let report = check(&dir, compile);
        for w in &report.warnings {
            println!("warning: {}", crate::text::clean(w));
        }
        for e in &report.errors {
            println!("error: {}", crate::text::clean(e));
        }
        if report.errors.is_empty() {
            println!("{}: ready to publish with `fez upload`", dir.display());
            return Ok(0);
        }
        return Ok(1);
    }
    let mut settings = Settings::from_env();
    settings.offline |= a.offline;
    let fetcher = Transport::new(settings.offline);
    let cwd = match std::env::current_dir() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("microraku pkg: the current directory: {e}");
            return Ok(1);
        }
    };
    let stdout = std::io::stdout();
    let stderr = std::io::stderr();
    let mut out = stdout.lock();
    let mut err = stderr.lock();
    let mut ctx = Ctx {
        settings: &settings,
        fetcher: &fetcher,
        cwd,
        out: &mut out,
        err: &mut err,
    };
    let result = match cmd.as_str() {
        "add" => commands::add(
            &mut ctx,
            &a.positional,
            &AddOptions {
                ver: a.ver,
                auth: a.auth,
                api: a.api,
                trust: a.trust,
            },
        ),
        "install" => commands::install(&mut ctx, a.frozen),
        "update" => commands::update(
            &mut ctx,
            &a.positional,
            &UpdateOptions {
                trust: a.trust,
                dry_run: a.dry_run,
            },
        ),
        "remove" => commands::remove(&mut ctx, &a.positional),
        "list" => commands::list(&mut ctx),
        "search" => commands::search(
            &mut ctx,
            a.positional.first().map(String::as_str),
            &SearchOptions {
                all: a.all,
                verbose: a.verbose,
            },
        ),
        "prune" => commands::prune(&mut ctx),
        _ => unreachable!("checked above"),
    };
    match result {
        Ok(()) => Ok(0),
        Err(e) => {
            drop(ctx);
            drop(err);
            eprintln!("microraku pkg: {}", crate::text::clean(&e));
            Ok(1)
        }
    }
}
