//! HTTP downloads (ureq over rustls with the `ring` provider and the webpki roots: static
//! builds need no system TLS). Every failure is `download_failed` with the URL in `details`.
//!
//! Releases come from GitHub's release download redirects (spec §4.2), never its rate-limited
//! REST API; redirects are followed, and `HTTPS_PROXY`/`ALL_PROXY` are honored.

use crate::error::{Error, Result};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// The most a manifest or signature may weigh.
pub const SMALL_LIMIT: u64 = 1 << 20;

/// rustls over *ring*: no C toolchain beyond ring's own for the static musl builds. Its lack
/// of post-quantum key exchange (the deprecation) doesn't weaken downloads whose content is
/// checked against signed SHA-256 digests anyway.
#[allow(
    deprecated,
    reason = "ring keeps the static builds simple; content is verified by signature"
)]
fn ring_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

pub struct Http {
    agent: ureq::Agent,
}

impl Default for Http {
    fn default() -> Http {
        Http::new(env!("CARGO_PKG_VERSION"))
    }
}

impl Http {
    pub fn new(version: &str) -> Http {
        let tls = ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::Rustls)
            .unversioned_rustls_crypto_provider(Arc::new(ring_provider()))
            .build();
        let config = ureq::Agent::config_builder()
            .tls_config(tls)
            .proxy(ureq::Proxy::try_from_env())
            .user_agent(format!("propel/{version}"))
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            .timeout_recv_body(Some(Duration::from_secs(600)))
            .http_status_as_error(false)
            .build();
        Http {
            agent: ureq::Agent::new_with_config(config),
        }
    }

    fn open(&self, url: &str) -> Result<ureq::http::Response<ureq::Body>> {
        let r = self
            .agent
            .get(url)
            .call()
            .map_err(|e| Error::download(url, format!("couldn't download {url}: {e}")))?;
        let status = r.status().as_u16();
        match status {
            200..=299 => Ok(r),
            404 => Err(Error::download(url, format!("{url} was not found (HTTP 404)"))),
            _ => Err(Error::download(
                url,
                format!("couldn't download {url}: HTTP {status}"),
            )),
        }
    }

    /// The body of `url`, at most `limit` bytes.
    pub fn get(&self, url: &str, limit: u64) -> Result<Vec<u8>> {
        let r = self.open(url)?;
        r.into_body()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(|e| Error::download(url, format!("couldn't download {url}: {e}")))
    }

    /// Streams `url` into the new file `dest`, returning the body's SHA-256 (lower-case hex).
    pub fn download(&self, url: &str, dest: &Path) -> Result<String> {
        let r = self.open(url)?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dest)
            .map_err(|e| Error::io(dest.display(), &e))?;
        let mut body = r.into_body().into_reader();
        let mut hash = Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        let copied = (|| {
            loop {
                let n = body
                    .read(&mut buf)
                    .map_err(|e| Error::download(url, format!("couldn't download {url}: {e}")))?;
                if n == 0 {
                    break;
                }
                hash.update(&buf[..n]);
                file.write_all(&buf[..n])
                    .map_err(|e| Error::io(dest.display(), &e))?;
            }
            crate::fsx::fsync(&file).map_err(|e| Error::io(dest.display(), &e))
        })();
        if let Err(e) = copied {
            drop(file);
            let _ = std::fs::remove_file(dest);
            return Err(e);
        }
        Ok(hex::encode(hash.finalize()))
    }
}

/// The SHA-256 of the file at `path`.
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut f = std::fs::File::open(path).map_err(|e| Error::io(path.display(), &e))?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| Error::io(path.display(), &e))?;
        if n == 0 {
            return Ok(hex::encode(hash.finalize()));
        }
        hash.update(&buf[..n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::Server;

    #[test]
    fn gets_and_downloads() {
        let s = Server::start();
        s.put("/a", b"hello".to_vec());
        s.redirect("/latest", "/a");
        let h = Http::default();
        assert_eq!(h.get(&s.url("/a"), 100).unwrap(), b"hello");
        assert_eq!(h.get(&s.url("/latest"), 100).unwrap(), b"hello");
        let e = h.get(&s.url("/a"), 2).unwrap_err();
        assert_eq!(e.code, "download_failed");

        let d = tempfile::tempdir().unwrap();
        let dest = d.path().join("f");
        let sha = h.download(&s.url("/latest"), &dest).unwrap();
        assert_eq!(
            sha,
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        assert_eq!(sha256_file(&dest).unwrap(), sha);
        // The destination must be new.
        assert_eq!(h.download(&s.url("/a"), &dest).unwrap_err().code, "internal");
        assert!(sha256_file(&d.path().join("missing")).is_err());
    }

    #[test]
    fn failures_are_download_failed() {
        let s = Server::start();
        s.status("/boom", 500);
        let h = Http::default();
        let e = h.get(&s.url("/missing"), 10).unwrap_err();
        assert!(e.message.contains("HTTP 404"), "{}", e.message);
        assert_eq!(e.details["url"], s.url("/missing"));
        assert!(
            h.get(&s.url("/boom"), 10)
                .unwrap_err()
                .message
                .contains("HTTP 500")
        );
        let d = tempfile::tempdir().unwrap();
        assert!(h.download(&s.url("/boom"), &d.path().join("x")).is_err());
        let e = h.get("http://127.0.0.1:1/nothing", 10).unwrap_err();
        assert_eq!(e.code, "download_failed");
        s.truncated("/short", 1000, b"abc".to_vec());
        assert!(h.download(&s.url("/short"), &d.path().join("y")).is_err());
        assert!(!d.path().join("y").exists());
    }
}
