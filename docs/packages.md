# Packages

MicroRaku programs can use packages: `MicroRaku::` distributions published
to the zef ecosystem (the registry Rakudo's `zef` uses), installed into a
project by `microraku pkg`. The host compiler links a program and the
modules it uses into one image, so a program with packages installs and
runs on a board like any other program. This page is for users and for
package authors. The design and its reasons are in
[ADR 0013](adr/0013-modules-and-packages.md).

## Using packages

```
cd my-app
microraku pkg add MicroRaku::Blinky      # resolve, download, lock, install
microraku main.raku                      # `use MicroRaku::Blinky;` works now
microraku --board auto --install main.raku
```

`pkg add` creates a `META6.json` if the project has none, adds the
dependency (`"MicroRaku::Blinky:ver<0.2.0+>:auth<zef:microraku>"`: this
version or newer, from this auth), writes `microraku.lock` and installs
the files under `.microraku/`.

| Command | What it does |
| --- | --- |
| `pkg add SPEC... [--ver V] [--auth A] [--api A] [--trust AUTH]...` | Add dependencies. SPEC is a name, or a name with adverbs, which are kept as written: `'MicroRaku::Blinky:ver<0.2+>'` (quote it: `<` and `>` are shell redirections), or use `--ver 0.2+`. Locked versions of other packages are kept. |
| `pkg install [--frozen]` | Install what `microraku.lock` pins. When the lock is missing or no longer satisfies `META6.json`, resolve first; `--frozen` (for CI) fails instead. Damaged installed files are restored. |
| `pkg update [NAME...] [--trust AUTH]... [--dry-run]` | Move to the newest versions `META6.json` allows: everything, or NAME and what only NAME needs. `--dry-run` prints the changes without making them. |
| `pkg remove NAME...` | Remove dependencies (from `META6.json` and the lock). Needs no network. |
| `pkg list` | The locked packages as a tree, with auth and trust tier. |
| `pkg search [TERM] [--all] [--verbose]` | Search names, descriptions and tags. `--all` also shows untrusted auths; `--verbose` also lists entries that cannot be installed, and why. |
| `pkg check [DIR]` | For authors: check a package before publishing (below). |
| `pkg prune` | Delete installed distributions the lock no longer names. |

Every command takes `--offline` (or `MICRORAKU_PKG_OFFLINE=1`): nothing is
downloaded over the network, and missing data is an error. Exit status: 0
success, 1 failure, 2 usage error. A failing command leaves `META6.json`
and `microraku.lock` unchanged.

### Project files

| File | Commit it? | What it is |
| --- | --- | --- |
| `META6.json` | yes | The project's manifest: `depends`, and `microraku.trust` (below). `pkg` changes only those two and keeps everything else, rewriting the file with two-space indentation. |
| `microraku.lock` | yes | The exact versions, registry paths and checksums (SHA-1 and SHA-256) of every package, including indirect ones. Written only by `pkg`; do not edit it. |
| `.microraku/` | no | The installed packages (`dists/<sha256>/`: each package's `META6.json` and module files, with a list of their SHA-256s). It ignores itself in git (`.microraku/.gitignore`) and is tagged as a cache (`CACHEDIR.TAG`). `.microraku`, its `tmp/` and `dists/` must be real directories owned by you: `pkg` refuses a symbolic link there (a cloned repository could otherwise make it write or delete files elsewhere), and so does the compiler for an installed package. |

The project root is the nearest directory, from the program's directory
up, that holds `microraku.lock` or `META6.json`. The search stops at a
git repository's top (`.git`), at your home directory, and at a directory
owned by another user (so files planted in `/tmp` are never used); without
a match the program's own directory is the root.

A project with a lock and a filled `.microraku/` builds offline. After
switching branches, run `microraku pkg install` (it downloads only what is
missing); `pkg prune` removes what no lock uses any more.

### Trust

Anyone can publish any name to the zef ecosystem, so `pkg` installs only
from auths the project trusts:

* **official**: `zef:microraku`, the MicroRaku maintainers' organisation;
* **trusted**: the auths in the project's `META6.json`:

  ```json
  "microraku": { "trust": ["zef:alice"] }
  ```

  `pkg add` and `pkg update` take `--trust AUTH`, which adds AUTH there
  when the command succeeds.

Everything else is refused, with a hint:

```
microraku pkg: MicroRaku::Blinky: no trusted distribution matches (zef:mallory has 9.9.9; trusted: zef:microraku); rerun with --trust zef:mallory if you trust it (required by META6.json)
```

Trust is checked **before** a version is chosen, so a higher version from
an untrusted auth never wins. When no `:auth<...>` is given, an official
distribution is preferred over a trusted one; two trusted auths for one
name is an error that asks you to write the auth. Trust applies to
indirect dependencies too (the message shows the chain), and a
dependency's own `trust` list is ignored. `microraku.lock` is checked
against the trust list as well: a lock edited to point at another auth
fails `pkg install` instead of installing it.

### Versions

Versions are numbers separated by dots (`1.0.1`). A dependency's version
spec is `1.2` (exactly 1.2, which equals 1.2.0), `1.2+` (1.2 or newer, also
2.0), or `*` (any). This is zef's matching, which pads the shorter side
with zeros: `1.2` does **not** accept 1.2.3. (In a program, `use
Foo:ver<1.2>` follows Rakudo instead and does accept 1.2.3.) A spec with a
`*` part, such as `1.2.*`, is an error in MicroRaku dependencies: zef would
read `1.*` as `1.*.0`, so it would not accept 1.2.3.

The resolver takes, for each distribution, the highest api and then the
highest version that satisfies every requirement on it, and fits this
MicroRaku (`microraku.min-version`); it keeps locked versions while they
still fit. One version of each distribution, and one distribution per
module name, link into a program. Conflicts are errors that list each
requirement and who made it.

### Where packages come from

The index is `https://360.zef.pm/` (what zef uses). `pkg` keeps only
`MicroRaku::` distributions whose `META6.json` has a `microraku` object,
caches them per user (`$MICRORAKU_PKG_CACHE`, else
`$XDG_CACHE_HOME/microraku`, else `~/.cache/microraku`;
`~/Library/Caches/microraku` on macOS, `%LOCALAPPDATA%\microraku` on
Windows) and revalidates the cache with its ETag: `add` and `update`
always ask (an unchanged index costs nothing), `search` reuses a cache
younger than an hour. `install` with a good lock needs no index at all.

Tarballs are downloaded from `https://360.zef.pm/<path>` with `curl` and
unpacked with `tar` (both ship with Linux, macOS and Windows 10 and later).
A download must match its content address (the SHA-1 in its registry
path) and the SHA-256 in `microraku.lock`. It is unpacked into a scratch
directory and refused if it holds a link, a device or anything outside
the limits (8 MiB download, 64 MiB unpacked, 10,000 entries); its
`META6.json` must agree with the index (or the lock). Only `META6.json`
and the module files it `provides` are kept.

Variables for mirrors and tests:

| Variable | Meaning |
| --- | --- |
| `MICRORAKU_PKG_INDEX` | An index to read instead of 360.zef.pm: a path, or a `file://` or `https://` URL. Read every time, never cached. Its `auth` fields are trusted as they are, so `pkg` warns when it is set. |
| `MICRORAKU_PKG_MIRROR` | Base URL or directory for tarball paths. |
| `MICRORAKU_PKG_CACHE` | The per-user cache directory. |
| `MICRORAKU_PKG_OFFLINE` | `1`: never download over the network (`file://` URLs and paths still work). |
| `MICRORAKU_PKG_TAR` | The tar program (default `tar`). |

## Writing a package

A MicroRaku package is an ordinary Raku distribution whose name starts
with `MicroRaku::` and whose `META6.json` has a `microraku` object:

```json
{
  "name": "MicroRaku::Blinky",
  "description": "Blink patterns for an LED",
  "version": "0.2.0",
  "auth": "zef:alice",
  "raku": "6.d",
  "license": "Artistic-2.0",
  "provides": { "MicroRaku::Blinky": "lib/MicroRaku/Blinky.rakumod" },
  "depends": ["Board", "MicroRaku::Timing:ver<1.0+>:auth<zef:microraku>"],
  "microraku": { "min-version": "0.1.0" }
}
```

Rules (`microraku pkg check` checks all of them):

* `name` is `MicroRaku::` plus at least one more part; `version` is
  numeric (`N.N.N`, no `v`, letters or leading zeros); `auth` is
  `zef:YOUR-NAME` or `zef:YOUR-ORG`; `api`, if any, is numeric.
* `microraku.min-version` is the oldest MicroRaku the package works with.
* `provides` lists every module. Each module name is the distribution's
  name or starts with it plus `::` (`MicroRaku::Blinky::Patterns`), so a
  name belongs to the distribution named after it. Paths are relative,
  use only `A-Z a-z 0-9 _ . - /`, end in `.rakumod`, `.pm6` or `.pm`, must
  not collide when case is ignored, and must exist. One module per file,
  declaring the package it is used as (`unit module MicroRaku::Blinky;`).
* `depends` lists `MicroRaku::` distributions (give `:auth<...>`: it
  states whom you trust) and the built-in `Test` and `Board` (bare, never
  fetched). Strings, spec objects (`{"name": ..., "ver": ..., "auth": ...}`)
  and the `{"runtime": {"requires": [...]}}` form are read; `build`, `test`
  and `recommends` are ignored. Other names, `:from<...>` and `any`
  alternatives are errors.
* `sub EXPORT` is not supported (Rakudo ignores it after `unit module`
  anyway): use `is export`.

Develop and test locally before publishing: from an application, `use lib
'../MicroRaku-Blinky/lib';` finds the package's modules; the package's own
test files find its `lib/` through the project root.

```
microraku pkg check            # in the package's directory
fez upload                     # publish, unchanged from Rakudo
```

Publishing uses `fez` as for any Raku distribution: fez checks `version`
and your auth, and the registry keeps the `microraku` object in the index
as it is. A release is permanent after 24 hours (`fez remove` works only
before that). The registry serves one identity (`name:ver:auth`) once;
publish a fix as a new version.

Users must trust your auth (`--trust zef:alice`) unless the package is
published under `zef:microraku`, the MicroRaku maintainers' organisation.
Until the maintainers register that organisation no package is official,
and if the name turns out to be taken, the official auth changes before
the first release (`dist::OFFICIAL_AUTH`).

`MicroRaku::` distributions are for MicroRaku: they use `Board` and the
MicroRaku subset, and are not meant for Rakudo's `zef install`.

## Tests and fixtures

Tests never use the network. `t/pkg/src/` holds small fixture packages
(`MicroRaku::Blinky` 0.1.0 and 0.2.0, `MicroRaku::Timing` 1.0.1 with api 1,
an untrusted `zef:mallory` look-alike, and one that needs a newer
MicroRaku); `cargo run -p xtask -- pkg-fixtures --out DIR` turns them into
deterministic tarballs and `DIR/index.json`, a registry for
`MICRORAKU_PKG_INDEX=DIR/index.json MICRORAKU_PKG_MIRROR=DIR`. `t/pkg/app/`
is an application that uses `MicroRaku::Blinky`. The tests themselves
(`cargo test -p pkg`, `cargo test -p port-host --test pkg`) build hostile
archives in Rust; `just` exports `MICRORAKU_PKG_OFFLINE=1`.
`crates/port-host/tests/pkg.rs` also runs the whole path: `pkg install`,
then `t/pkg/app/main.raku` on the host, with `--compile` (the image's
`?dist` globals), on a simulated board with `--board` and `--install`,
and a changed installed file refused until `pkg install` restores it.
`just test-hw` does the same on a real Pico 2 (`tools/run-hw`, step 7),
then installs a program of the app, resets the board, reads its autorun
output on the console and checks `use` in the standalone REPL after it.
`t/pkg/versions.tsv` is the version-matching table generated with Rakudo
(`tools/pkg-versions-table.raku`).
