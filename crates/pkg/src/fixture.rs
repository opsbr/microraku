//! Deterministic test registries (ADR 0013, "Tests (phase 2)").
//!
//! A ustar writer (with pax records for long names, and every entry type
//! the extraction must refuse) and a gzip writer with stored deflate
//! blocks: fixed mtime, owner and order, so the same sources give the
//! same bytes, and so the same SHA-1 registry paths, on every platform.
//! Nothing binary is committed: [`build_registry`] turns the package
//! sources in `t/pkg/src/` into tarballs and an index JSON
//! (`cargo run -p xtask -- pkg-fixtures --out DIR` runs it for scripts).

use std::path::Path;

use dist::sha::{sha1_hex, sha256_hex};

use crate::json::{self, Value};

/// A fixed modification time for every entry (2025-12-03T00:00:00Z).
const MTIME: u64 = 1_764_720_000;

/// The CRC-32 of gzip (IEEE 802.3, reflected).
pub fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *slot = c;
    }
    let mut crc = !0u32;
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xff) as usize] ^ (crc >> 8);
    }
    !crc
}

/// gzip with stored (uncompressed) deflate blocks. `isize` overrides the
/// trailer's uncompressed size (to make one that lies).
pub fn gzip_stored(data: &[u8], isize: Option<u32>) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
    let mut chunks: Vec<&[u8]> = data.chunks(65_535).collect();
    if chunks.is_empty() {
        chunks.push(&[]);
    }
    let last = chunks.len() - 1;
    for (i, c) in chunks.iter().enumerate() {
        out.push(u8::from(i == last));
        let len = c.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(c);
    }
    out.extend_from_slice(&crc32(data).to_le_bytes());
    out.extend_from_slice(&isize.unwrap_or(data.len() as u32).to_le_bytes());
    out
}

/// The type of a tar entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A regular file.
    File,
    /// A directory.
    Dir,
    /// A symbolic link to `link`.
    Symlink,
    /// A hard link to the entry named `link`.
    Hardlink,
    /// A FIFO.
    Fifo,
}

/// One tar entry.
#[derive(Clone, Debug)]
pub struct TarEntry {
    /// The name in the archive.
    pub name: String,
    /// Its type.
    pub kind: Kind,
    /// File contents.
    pub data: Vec<u8>,
    /// Link target.
    pub link: String,
    /// Permission bits.
    pub mode: u32,
}

impl TarEntry {
    /// A regular file.
    pub fn file(name: &str, data: &[u8]) -> TarEntry {
        TarEntry {
            name: name.into(),
            kind: Kind::File,
            data: data.to_vec(),
            link: String::new(),
            mode: 0o644,
        }
    }

    /// A directory.
    pub fn dir(name: &str) -> TarEntry {
        TarEntry {
            kind: Kind::Dir,
            mode: 0o755,
            ..TarEntry::file(name, b"")
        }
    }

    /// A symbolic link.
    pub fn symlink(name: &str, target: &str) -> TarEntry {
        TarEntry {
            kind: Kind::Symlink,
            link: target.into(),
            mode: 0o777,
            ..TarEntry::file(name, b"")
        }
    }

    /// A hard link to an earlier entry.
    pub fn hardlink(name: &str, target: &str) -> TarEntry {
        TarEntry {
            kind: Kind::Hardlink,
            link: target.into(),
            ..TarEntry::file(name, b"")
        }
    }

    /// A FIFO.
    pub fn fifo(name: &str) -> TarEntry {
        TarEntry {
            kind: Kind::Fifo,
            ..TarEntry::file(name, b"")
        }
    }
}

fn octal(field: &mut [u8], value: u64) {
    let digits = field.len() - 1;
    let s = format!("{value:0digits$o}");
    field[..digits].copy_from_slice(&s.as_bytes()[s.len() - digits..]);
    field[digits] = 0;
}

fn header(name: &str, kind: u8, size: u64, mode: u32, link: &str) -> [u8; 512] {
    let mut h = [0u8; 512];
    let (prefix, base) = split_name(name);
    h[..base.len()].copy_from_slice(base.as_bytes());
    octal(&mut h[100..108], mode as u64);
    octal(&mut h[108..116], 0);
    octal(&mut h[116..124], 0);
    octal(&mut h[124..136], size);
    octal(&mut h[136..148], MTIME);
    h[156] = kind;
    let link = &link.as_bytes()[..link.len().min(100)];
    h[157..157 + link.len()].copy_from_slice(link);
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    h[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
    h[148..156].copy_from_slice(b"        ");
    let sum: u32 = h.iter().map(|&b| b as u32).sum();
    let s = format!("{sum:06o}\0 ");
    h[148..156].copy_from_slice(s.as_bytes());
    h
}

/// Splits a name into ustar's prefix (155) and name (100) fields, or
/// returns a truncated name (the pax record carries the real one).
fn split_name(name: &str) -> (&str, &str) {
    if name.len() <= 100 {
        return ("", name);
    }
    for (i, c) in name.char_indices() {
        if c == '/' && i <= 155 && name.len() - i - 1 <= 100 && i > 0 {
            return (&name[..i], &name[i + 1..]);
        }
    }
    ("", &name[..100])
}

fn pad(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(512) {
        out.push(0);
    }
}

/// A tar archive of `entries`, in order, ending with two zero blocks.
pub fn tar(entries: &[TarEntry]) -> Vec<u8> {
    let mut out = Vec::new();
    for e in entries {
        let needs_pax = {
            let (p, b) = split_name(&e.name);
            p.len() + b.len() + usize::from(!p.is_empty()) != e.name.len() || e.link.len() > 100
        };
        if needs_pax {
            let mut records = String::new();
            let mut add = |key: &str, value: &str| {
                let body = format!(" {key}={value}\n");
                let mut len = body.len() + 1;
                while format!("{len}{body}").len() != len {
                    len += 1;
                }
                records.push_str(&format!("{len}{body}"));
            };
            add("path", &e.name);
            if e.link.len() > 100 {
                add("linkpath", &e.link);
            }
            out.extend_from_slice(&header(
                "PaxHeaders/x",
                b'x',
                records.len() as u64,
                0o644,
                "",
            ));
            out.extend_from_slice(records.as_bytes());
            pad(&mut out);
        }
        let (kind, size) = match e.kind {
            Kind::File => (b'0', e.data.len() as u64),
            Kind::Hardlink => (b'1', 0),
            Kind::Symlink => (b'2', 0),
            Kind::Dir => (b'5', 0),
            Kind::Fifo => (b'6', 0),
        };
        out.extend_from_slice(&header(&e.name, kind, size, e.mode, &e.link));
        if e.kind == Kind::File {
            out.extend_from_slice(&e.data);
            pad(&mut out);
        }
    }
    out.extend_from_slice(&[0u8; 1024]);
    out
}

/// The registry path zef's server gives a tarball: the name's first
/// letter, its second and third, the name in capitals with `::` and `-` as
/// `_`, then the SHA-1 (`M/IC/MICRORAKU_BLINKY/<sha1>.tar.gz`).
pub fn registry_path(name: &str, sha1: &str) -> String {
    let upper: String = name
        .replace("::", "_")
        .replace('-', "_")
        .to_ascii_uppercase();
    let letters: String = upper
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    let a = &letters[..1.min(letters.len())];
    let b = &letters[1.min(letters.len())..3.min(letters.len())];
    format!("{a}/{b}/{upper}/{sha1}.tar.gz")
}

/// One built fixture distribution.
#[derive(Clone, Debug)]
pub struct Built {
    /// The source directory's name.
    pub source: String,
    /// The distribution's identity.
    pub identity: String,
    /// Its registry path.
    pub path: String,
    /// The tarball's SHA-1 and SHA-256.
    pub sha1: String,
    /// The tarball's SHA-256.
    pub sha256: String,
}

/// Where a source directory's files go in its tarball: fez's `dist/`
/// (the default), mi6's `Name-Version/`, or flat.
fn layout_prefix(source: &str) -> String {
    match source {
        "MicroRaku-Timing-1.0.1" => format!("{source}/"),
        s if s.starts_with("mallory-") => String::new(),
        _ => "dist/".into(),
    }
}

fn files_under(dir: &Path, rel: &str, out: &mut Vec<(String, Vec<u8>)>) -> Result<(), String> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        let r = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        let ft = e.file_type().map_err(|err| err.to_string())?;
        if ft.is_dir() {
            files_under(&e.path(), &r, out)?;
        } else if ft.is_file() {
            out.push((r, std::fs::read(e.path()).map_err(|err| err.to_string())?));
        }
    }
    Ok(())
}

/// The tar entries for a source directory: its directories and files in
/// sorted order under the layout prefix.
pub fn source_entries(dir: &Path, prefix: &str) -> Result<Vec<TarEntry>, String> {
    let mut files = Vec::new();
    files_under(dir, "", &mut files)?;
    let mut entries = Vec::new();
    let mut dirs: Vec<String> = Vec::new();
    if !prefix.is_empty() {
        dirs.push(prefix.trim_end_matches('/').to_string());
        entries.push(TarEntry::dir(prefix));
    }
    for (rel, data) in files {
        let mut acc = String::new();
        let parts: Vec<&str> = rel.split('/').collect();
        for p in &parts[..parts.len() - 1] {
            acc = if acc.is_empty() {
                p.to_string()
            } else {
                format!("{acc}/{p}")
            };
            let d = format!("{prefix}{acc}");
            if !dirs.contains(&d) {
                entries.push(TarEntry::dir(&format!("{d}/")));
                dirs.push(d);
            }
        }
        entries.push(TarEntry::file(&format!("{prefix}{rel}"), &data));
    }
    Ok(entries)
}

/// An index entry as the zef server makes one: the META6.json members
/// plus `path` and `dist`, keys sorted.
pub fn index_entry(meta: &Value, path: &str) -> Value {
    let mut members: Vec<(String, Value)> =
        meta.as_object().map(|m| m.to_vec()).unwrap_or_default();
    let s = |k: &str| {
        meta.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    members.retain(|(k, _)| k != "path" && k != "dist" && k != "source-url");
    members.push(("path".into(), json::string(path)));
    members.push((
        "dist".into(),
        json::string(&format!(
            "{}:ver<{}>:auth<{}>",
            s("name"),
            s("version"),
            s("auth")
        )),
    ));
    members.sort_by(|a, b| a.0.cmp(&b.0));
    Value::Object(members)
}

/// Index entries that are not installable MicroRaku distributions, in
/// shapes seen in the real index (other ecosystems' names, a numeric
/// `api`, a `v` version, absolute `provides`, `from<bin>` dependencies).
pub const NOISE_ENTRIES: &[&str] = &[
    r#"{"api":1,"auth":"zef:timo","depends":[],"description":"A naive, fast json parser","dist":"JSON::Fast:ver<0.21.0>:auth<zef:timo>","name":"JSON::Fast","path":"J/SO/JSON_FAST/7e7f535b21ee660a228640394ddd1f2a5209a063.tar.gz","provides":{"JSON::Fast":"lib/JSON/Fast.pm6"},"version":"0.21.0"}"#,
    r#"{"auth":"zef:someone","depends":[{"any":["firefox:from<bin>","chromium:from<bin>"]}],"description":"Mentions MicroRaku but is not one","dist":"Browser:ver<1>:auth<zef:someone>","name":"Browser","path":"B/RO/BROWSER/1111111111111111111111111111111111111111.tar.gz","provides":{"Browser":"lib/Browser.rakumod"},"version":"1"}"#,
    r#"{"auth":"zef:microraku","depends":[],"description":"a v-version","dist":"MicroRaku::Vee:ver<v0.0.1>:auth<zef:microraku>","microraku":{"min-version":"0.1.0"},"name":"MicroRaku::Vee","path":"M/IC/MICRORAKU_VEE/2222222222222222222222222222222222222222.tar.gz","provides":{"MicroRaku::Vee":"lib/MicroRaku/Vee.rakumod"},"version":"v0.0.1"}"#,
    r#"{"auth":"zef:microraku","depends":[],"description":"absolute provides","dist":"MicroRaku::Marrow:ver<0.0.2>:auth<zef:microraku>","microraku":{"min-version":"0.1.0"},"name":"MicroRaku::Marrow","path":"M/IC/MICRORAKU_MARROW/3333333333333333333333333333333333333333.tar.gz","provides":{"MicroRaku::Marrow":"/lib/MicroRaku/Marrow.rakumod"},"version":"0.0.2"}"#,
    r#"{"auth":"zef:microraku","depends":["JSON::Fast"],"description":"depends outside MicroRaku","dist":"MicroRaku::Json:ver<1.0.0>:auth<zef:microraku>","microraku":{"min-version":"0.1.0"},"name":"MicroRaku::Json","path":"M/IC/MICRORAKU_JSON/4444444444444444444444444444444444444444.tar.gz","provides":{"MicroRaku::Json":"lib/MicroRaku/Json.rakumod"},"version":"1.0.0"}"#,
    r#"{"auth":"zef:microraku","depends":[],"description":"no microraku key: not ours","dist":"MicroRaku::Plain:ver<1.0.0>:auth<zef:microraku>","name":"MicroRaku::Plain","path":"M/IC/MICRORAKU_PLAIN/5555555555555555555555555555555555555555.tar.gz","provides":{"MicroRaku::Plain":"lib/MicroRaku/Plain.rakumod"},"version":"1.0.0"}"#,
];

/// Builds the fixture registry: every directory under `src` (sorted)
/// becomes `out/<registry path>`, and `out/index.json` lists them plus
/// [`NOISE_ENTRIES`], as one line like the real index.
pub fn build_registry(src: &Path, out: &Path) -> Result<Vec<Built>, String> {
    let mut dirs: Vec<_> = std::fs::read_dir(src)
        .map_err(|e| format!("{}: {e}", src.display()))?
        .flatten()
        .filter(|e| e.path().is_dir())
        .collect();
    dirs.sort_by_key(|e| e.file_name());
    let mut built = Vec::new();
    let mut index: Vec<Value> = Vec::new();
    for d in dirs {
        let source = d.file_name().to_string_lossy().into_owned();
        let meta_text =
            std::fs::read(d.path().join("META6.json")).map_err(|e| format!("{source}: {e}"))?;
        let meta =
            json::parse_bytes(&meta_text).map_err(|e| format!("{source}/META6.json: {e}"))?;
        let entries = source_entries(&d.path(), &layout_prefix(&source))?;
        let tgz = gzip_stored(&tar(&entries), None);
        let sha1 = sha1_hex(&tgz);
        let name = meta.get("name").and_then(Value::as_str).unwrap_or("");
        let path = registry_path(name, &sha1);
        let file = path.split('/').fold(out.to_path_buf(), |p, c| p.join(c));
        std::fs::create_dir_all(file.parent().unwrap_or(out)).map_err(|e| e.to_string())?;
        std::fs::write(&file, &tgz).map_err(|e| format!("{}: {e}", file.display()))?;
        let entry = index_entry(&meta, &path);
        built.push(Built {
            source,
            identity: entry
                .get("dist")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            path,
            sha1,
            sha256: sha256_hex(&tgz),
        });
        index.push(entry);
    }
    for n in NOISE_ENTRIES {
        index.insert(index.len() / 2, json::parse(n)?);
    }
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    std::fs::write(
        out.join("index.json"),
        json::to_compact(&Value::Array(index)) + "\n",
    )
    .map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(built)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_and_gzip() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
        let g = gzip_stored(b"hello", None);
        assert_eq!(&g[..2], &[0x1f, 0x8b]);
        assert_eq!(&g[g.len() - 4..], &5u32.to_le_bytes());
        let big = vec![7u8; 140_000];
        assert_eq!(gzip_stored(&big, None).len(), 10 + 3 * 5 + 140_000 + 8);
    }

    #[test]
    fn tar_headers() {
        let t = tar(&[TarEntry::file("a/b.txt", b"hi")]);
        assert_eq!(t.len(), 512 + 512 + 1024);
        assert_eq!(&t[257..263], b"ustar\0");
        let long = format!("{}/{}", "d".repeat(120), "f".repeat(90));
        let t = tar(&[TarEntry::file(&long, b"")]);
        assert_eq!(t.len(), 512 + 1024, "prefix split, no pax");
        let longer = "x".repeat(300);
        let t = tar(&[TarEntry::file(&longer, b"")]);
        assert_eq!(t[156], b'x');
        assert!(String::from_utf8_lossy(&t[512..1024]).contains(&format!("path={longer}\n")));
    }

    #[test]
    fn registry_paths_look_like_zefs() {
        let sha = "7e7f535b21ee660a228640394ddd1f2a5209a063";
        assert_eq!(
            registry_path("JSON::Fast", sha),
            format!("J/SO/JSON_FAST/{sha}.tar.gz")
        );
        assert_eq!(
            registry_path("MicroRaku::Blinky", sha),
            format!("M/IC/MICRORAKU_BLINKY/{sha}.tar.gz")
        );
        assert!(dist::rules::check_dist_path(&registry_path("Adverb::Eject", sha)).is_ok());
    }
}
