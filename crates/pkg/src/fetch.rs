//! Downloads: the [`Fetcher`] trait and its real implementation,
//! [`Transport`], which runs `curl` for `https://` and `file://` URLs and
//! copies plain local paths (ADR 0013, "Fetching and extracting").
//!
//! The library never creates a `Transport` itself: commands receive a
//! `&dyn Fetcher`, so unit tests pass fakes and cannot reach the network;
//! only the CLI builds a `Transport`, and with `--offline` (or
//! `MICRORAKU_PKG_OFFLINE=1`) it refuses every `https://` URL.
//!
//! `curl` runs with an argument array, never through a shell, and with
//! `-q` first so that no `.curlrc` can add options.

use std::ffi::OsString;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

/// What a fetch produced.
#[derive(Debug, PartialEq, Eq)]
pub enum Fetched {
    /// The body is in the destination file; the response's ETag, if any.
    Body {
        /// The `ETag` header (printable ASCII only).
        etag: Option<String>,
    },
    /// `304 Not Modified`: the destination was not written.
    NotModified,
}

/// A failed fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchError {
    /// The HTTP status, when the server answered.
    pub status: Option<u32>,
    /// What went wrong.
    pub message: String,
}

impl FetchError {
    fn msg(message: impl Into<String>) -> FetchError {
        FetchError {
            status: None,
            message: message.into(),
        }
    }

    /// Whether the server said the file does not exist (404 or 410).
    pub fn is_gone(&self) -> bool {
        matches!(self.status, Some(404 | 410))
    }
}

/// Downloads a URL or copies a local path into a file.
pub trait Fetcher {
    /// Writes `source` (a URL or a local path) to `dest`, at most
    /// `max_bytes`. With `etag`, asks for the body only if it changed.
    /// On error `dest` may hold a partial file; the caller removes it.
    fn fetch(
        &self,
        source: &str,
        dest: &Path,
        max_bytes: u64,
        etag: Option<&str>,
    ) -> Result<Fetched, FetchError>;
}

/// Whether `s` is a URL (has a scheme) rather than a path.
pub fn is_url(s: &str) -> bool {
    match s.find("://") {
        Some(i) => {
            i > 1
                && s[..i]
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
        }
        None => false,
    }
}

/// `base` (a URL or a directory) joined with a registry `path`.
pub fn join(base: &str, path: &str) -> String {
    if is_url(base) {
        format!("{}/{}", base.trim_end_matches('/'), path)
    } else {
        let mut p = std::path::PathBuf::from(base);
        for c in path.split('/') {
            p.push(c);
        }
        p.to_string_lossy().into_owned()
    }
}

/// The real fetcher.
pub struct Transport {
    /// Refuse `https://` URLs.
    pub offline: bool,
    /// The curl program (`curl`).
    pub curl: OsString,
}

impl Transport {
    /// A transport using `curl` from PATH.
    pub fn new(offline: bool) -> Transport {
        Transport {
            offline,
            curl: OsString::from("curl"),
        }
    }
}

/// curl's arguments for one download. `proto` is `https` or `file`.
pub fn curl_args(
    url: &str,
    dest: &Path,
    headers: &Path,
    max_bytes: u64,
    etag: Option<&str>,
    proto: &str,
) -> Vec<OsString> {
    let mut a: Vec<OsString> = Vec::new();
    let mut s = |x: &str| a.push(OsString::from(x));
    // -q must come first: it stops curl from reading ~/.curlrc.
    s("-q");
    s("--fail");
    s("--silent");
    s("--show-error");
    s("--location");
    s("--max-redirs");
    s("5");
    s("--proto");
    s(&format!("={proto}"));
    s("--proto-redir");
    s(&format!("={proto}"));
    s("--connect-timeout");
    s("15");
    // Abort below 1 KiB/s for 30 s rather than on a fixed total time.
    s("--speed-limit");
    s("1024");
    s("--speed-time");
    s("30");
    s("--max-time");
    s("900");
    s("--max-filesize");
    s(&max_bytes.to_string());
    s("--write-out");
    s("%{http_code}");
    if let Some(tag) = etag {
        s("--header");
        s(&format!("If-None-Match: {tag}"));
    }
    a.push(OsString::from("--dump-header"));
    a.push(headers.as_os_str().to_owned());
    a.push(OsString::from("--output"));
    a.push(dest.as_os_str().to_owned());
    a.push(OsString::from("--"));
    a.push(OsString::from(url));
    a
}

/// Whether an ETag is safe to store and send back: printable ASCII, no
/// CR/LF, at most 256 bytes.
pub fn valid_etag(tag: &str) -> bool {
    !tag.is_empty() && tag.len() <= 256 && tag.bytes().all(|b| (0x20..0x7f).contains(&b))
}

/// The ETag of the last response in a `--dump-header` file.
fn etag_from_headers(text: &str) -> Option<String> {
    let mut tag = None;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.starts_with("HTTP/") {
            tag = None;
        } else if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("etag") {
                let v = v.trim();
                tag = valid_etag(v).then(|| v.to_string());
            }
        }
    }
    tag
}

impl Fetcher for Transport {
    fn fetch(
        &self,
        source: &str,
        dest: &Path,
        max_bytes: u64,
        etag: Option<&str>,
    ) -> Result<Fetched, FetchError> {
        if !is_url(source) {
            return copy_local(Path::new(source), dest, max_bytes);
        }
        let proto = if source.starts_with("https://") {
            if self.offline {
                return Err(FetchError::msg(format!(
                    "{source}: not downloading, --offline is set (or MICRORAKU_PKG_OFFLINE)"
                )));
            }
            "https"
        } else if source.starts_with("file://") {
            "file"
        } else {
            return Err(FetchError::msg(format!(
                "{source}: only https:// and file:// URLs are supported"
            )));
        };
        let etag = etag.filter(|t| valid_etag(t));
        let mut headers = dest.as_os_str().to_owned();
        headers.push(".headers");
        let headers = std::path::PathBuf::from(headers);
        let out = Command::new(&self.curl)
            .args(curl_args(source, dest, &headers, max_bytes, etag, proto))
            .stdin(Stdio::null())
            .output();
        let header_text = std::fs::read_to_string(&headers).unwrap_or_default();
        let _ = std::fs::remove_file(&headers);
        let out = match out {
            Ok(o) => o,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(FetchError::msg(
                    "curl not found on PATH (needed to download packages)",
                ))
            }
            Err(e) => return Err(FetchError::msg(format!("cannot run curl: {e}"))),
        };
        let code: Option<u32> = String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .ok()
            .filter(|c| *c != 0);
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let err = err
                .trim()
                .lines()
                .last()
                .unwrap_or("")
                .trim_start_matches("curl: ");
            let mut message = format!(
                "{source}: {}",
                if err.is_empty() {
                    "download failed".to_string()
                } else {
                    crate::text::one_line(err, 300)
                }
            );
            if out.status.code() == Some(63) {
                message = format!("{source}: larger than {max_bytes} bytes");
            }
            return Err(FetchError {
                status: code,
                message,
            });
        }
        if code == Some(304) {
            return Ok(Fetched::NotModified);
        }
        let len = std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
        if len > max_bytes {
            return Err(FetchError::msg(format!(
                "{source}: larger than {max_bytes} bytes"
            )));
        }
        if !dest.exists() {
            // curl creates no file for an empty body.
            std::fs::write(dest, b"")
                .map_err(|e| FetchError::msg(format!("{}: {e}", dest.display())))?;
        }
        Ok(Fetched::Body {
            etag: etag_from_headers(&header_text),
        })
    }
}

/// Copies a local file (a mirror directory or an index path), at most
/// `max_bytes`.
fn copy_local(src: &Path, dest: &Path, max_bytes: u64) -> Result<Fetched, FetchError> {
    let f = std::fs::File::open(src).map_err(|e| {
        let status = (e.kind() == std::io::ErrorKind::NotFound).then_some(404);
        FetchError {
            status,
            message: format!("{}: {e}", src.display()),
        }
    })?;
    let mut data = Vec::new();
    f.take(max_bytes + 1)
        .read_to_end(&mut data)
        .map_err(|e| FetchError::msg(format!("{}: {e}", src.display())))?;
    if data.len() as u64 > max_bytes {
        return Err(FetchError::msg(format!(
            "{}: larger than {max_bytes} bytes",
            src.display()
        )));
    }
    std::fs::write(dest, data).map_err(|e| FetchError::msg(format!("{}: {e}", dest.display())))?;
    Ok(Fetched::Body { etag: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_or_path() {
        assert!(is_url("https://360.zef.pm/"));
        assert!(is_url("file:///tmp/x"));
        assert!(!is_url("/tmp/x"));
        assert!(!is_url("C:\\x"));
        assert!(!is_url("a://b") || is_url("ab://b"));
        assert_eq!(
            join("https://360.zef.pm/", "M/IC/x.tar.gz"),
            "https://360.zef.pm/M/IC/x.tar.gz"
        );
        assert_eq!(join("file:///r", "M/x.tar.gz"), "file:///r/M/x.tar.gz");
        assert_eq!(
            Path::new(&join("/r", "M/IC/x.tar.gz")),
            Path::new("/r/M/IC/x.tar.gz")
        );
    }

    #[test]
    fn curl_arguments() {
        let a = curl_args(
            "https://360.zef.pm/",
            Path::new("/c/out"),
            Path::new("/c/h"),
            64,
            Some("\"e\""),
            "https",
        );
        let a: Vec<String> = a.iter().map(|s| s.to_string_lossy().into_owned()).collect();
        assert_eq!(a[0], "-q");
        let pos = |x: &str| a.iter().position(|s| s == x).unwrap();
        assert_eq!(a[pos("--proto") + 1], "=https");
        assert_eq!(a[pos("--proto-redir") + 1], "=https");
        assert_eq!(a[pos("--max-filesize") + 1], "64");
        assert_eq!(a[pos("--header") + 1], "If-None-Match: \"e\"");
        assert_eq!(a[pos("--output") + 1], "/c/out");
        assert_eq!(&a[a.len() - 2..], ["--", "https://360.zef.pm/"]);
        let f = curl_args("file:///x", Path::new("o"), Path::new("h"), 1, None, "file");
        assert!(!f.iter().any(|s| s == "--header"));
        assert!(f.iter().any(|s| s == "=file"));
    }

    #[test]
    fn etags() {
        let h =
            "HTTP/1.1 301 Moved\r\nETag: \"old\"\r\n\r\nHTTP/2 200\r\netag: \"3881d90c-2\"\r\n\r\n";
        assert_eq!(etag_from_headers(h).as_deref(), Some("\"3881d90c-2\""));
        assert_eq!(
            etag_from_headers("HTTP/2 200\r\nETag: \"a\u{1}\"\r\n"),
            None
        );
        assert!(!valid_etag("a\nb"));
        assert!(!valid_etag(""));
    }

    #[test]
    fn offline_refuses_https_without_running_curl() {
        let t = Transport {
            offline: true,
            curl: OsString::from("/nonexistent/curl"),
        };
        let e = t
            .fetch("https://360.zef.pm/", Path::new("/nonexistent/x"), 1, None)
            .unwrap_err();
        assert!(e.message.contains("--offline"), "{}", e.message);
        let e = t
            .fetch("http://x/", Path::new("/nonexistent/x"), 1, None)
            .unwrap_err();
        assert!(e.message.contains("only https://"), "{}", e.message);
    }

    #[test]
    fn local_copy_limits() {
        let d = std::env::temp_dir().join(format!("pkg-fetch-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("src"), b"12345").unwrap();
        let t = Transport::new(true);
        let src = d.join("src").to_string_lossy().into_owned();
        assert!(t.fetch(&src, &d.join("dst"), 5, None).is_ok());
        assert!(t
            .fetch(&src, &d.join("dst"), 4, None)
            .unwrap_err()
            .message
            .contains("larger"));
        let gone = t
            .fetch(&d.join("none").to_string_lossy(), &d.join("dst"), 4, None)
            .unwrap_err();
        assert!(gone.is_gone());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
