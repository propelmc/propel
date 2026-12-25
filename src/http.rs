//! HTTP downloads (ureq over rustls with the `ring` provider and the webpki roots: static
//! builds need no system TLS). Every failure is `download_failed` with the URL in `details`.
//!
//! Releases come from GitHub's release download redirects (spec §4.2), never its rate-limited
//! REST API. Redirects are followed, but never from `https` to `http` when the release base is
//! `https` (always, in a release build). The proxy comes from the injected environment
//! ([`Http::for_ctx`]: `ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY`, then lower case, with
//! `NO_PROXY`), not the process's, so tests stay hermetic.
//!
//! A download may be slow but must keep moving: each read waits at most [`READ_TIMEOUT`], with
//! no limit on the whole body, and it stops at [`DOWNLOAD_LIMIT`] bytes, before its SHA-256 is
//! even compared.

use crate::ctx::{Ctx, Env};
use crate::error::{Error, Result};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// The most a manifest or signature may weigh.
pub const SMALL_LIMIT: u64 = 1 << 20;
/// The most a download (an engine, a module archive, `propel` itself) may weigh.
pub const DOWNLOAD_LIMIT: u64 = 1 << 30;
/// The longest a download may stall.
pub const READ_TIMEOUT: Duration = Duration::from_secs(60);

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
    limit: u64,
}

impl Default for Http {
    fn default() -> Http {
        Http::new(env!("CARGO_PKG_VERSION"))
    }
}

/// The proxy `env` asks for (as curl reads it), with its `NO_PROXY` exceptions.
fn proxy_from(env: &Env) -> Option<ureq::Proxy> {
    let url = [
        "ALL_PROXY",
        "all_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
    ]
    .iter()
    .find_map(|k| env.str(k))?;
    let p = ureq::Proxy::new(url).ok()?;
    let Some(no_proxy) = env.str("NO_PROXY").or_else(|| env.str("no_proxy")) else {
        return Some(p);
    };
    let mut b = ureq::Proxy::builder(p.protocol())
        .host(p.host())
        .port(p.port())
        .resolve_target(p.resolve_target());
    if let Some(u) = p.username() {
        b = b.username(u);
    }
    if let Some(pw) = p.password() {
        b = b.password(pw);
    }
    for e in no_proxy.split(',') {
        b = b.no_proxy(e.trim());
    }
    b.build().ok()
}

/// `url` couldn't be fetched, which may be over when it is tried again.
fn failed(url: &str, why: impl std::fmt::Display) -> Error {
    Error::download(url, format!("couldn't download {url}: {why}")).with_hint("Try again. Is the network up?")
}

impl Http {
    /// Direct (no proxy), redirects to `http` allowed: tests against a local server.
    pub fn new(version: &str) -> Http {
        Http::with(version, None, false)
    }

    /// For `ctx`: its environment's proxy, and only `https` once the release base is.
    pub fn for_ctx(ctx: &Ctx) -> Http {
        Http::with(
            &ctx.version,
            proxy_from(&ctx.env),
            ctx.releases.starts_with("https://"),
        )
    }

    fn with(version: &str, proxy: Option<ureq::Proxy>, https_only: bool) -> Http {
        let tls = ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::Rustls)
            .unversioned_rustls_crypto_provider(Arc::new(ring_provider()))
            .build();
        let config = ureq::Agent::config_builder()
            .tls_config(tls)
            .proxy(proxy)
            .https_only(https_only)
            .user_agent(format!("propel/{version}"))
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            .timeout_per_read(Some(READ_TIMEOUT))
            .http_status_as_error(false)
            .build();
        Http {
            agent: ureq::Agent::new_with_config(config),
            limit: DOWNLOAD_LIMIT,
        }
    }

    fn open(&self, url: &str) -> Result<ureq::http::Response<ureq::Body>> {
        let r = self.agent.get(url).call().map_err(|e| failed(url, e))?;
        let status = r.status().as_u16();
        match status {
            200..=299 => Ok(r),
            404 => Err(Error::download(url, format!("{url} was not found (HTTP 404)"))),
            _ => Err(failed(url, format!("HTTP {status}"))),
        }
    }

    /// The body of `url`, at most `limit` bytes.
    pub fn get(&self, url: &str, limit: u64) -> Result<Vec<u8>> {
        let r = self.open(url)?;
        r.into_body()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(|e| failed(url, e))
    }

    /// Streams `url` into the new file `dest`, returning the body's SHA-256 (lower-case hex);
    /// more than [`DOWNLOAD_LIMIT`] bytes is a failure.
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
        let mut total = 0u64;
        let copied = (|| {
            loop {
                let n = body.read(&mut buf).map_err(|e| failed(url, e))?;
                if n == 0 {
                    break;
                }
                total += n as u64;
                if total > self.limit {
                    return Err(Error::download(
                        url,
                        format!("{url} is larger than {} MiB", self.limit >> 20),
                    ));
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
        assert_eq!(e.hint, None, "what isn't there won't come by trying again");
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
        assert_eq!(e.hint.as_deref(), Some("Try again. Is the network up?"));
        s.truncated("/short", 1000, b"abc".to_vec());
        assert!(h.download(&s.url("/short"), &d.path().join("y")).is_err());
        assert!(!d.path().join("y").exists());
    }

    #[test]
    fn downloads_are_capped() {
        let s = Server::start();
        s.put("/big", vec![7u8; 3 << 20]);
        let h = Http {
            limit: 2 << 20,
            ..Http::default()
        };
        let d = tempfile::tempdir().unwrap();
        let e = h.download(&s.url("/big"), &d.path().join("big")).unwrap_err();
        assert_eq!(e.code, "download_failed");
        assert!(e.message.contains("larger than 2 MiB"), "{}", e.message);
        assert!(!d.path().join("big").exists());
    }

    #[test]
    fn https_only_refuses_plain_http() {
        let s = Server::start();
        s.put("/a", b"x".to_vec());
        let h = Http::with("0", None, true);
        assert_eq!(h.get(&s.url("/a"), 10).unwrap_err().code, "download_failed");
        let t = crate::testkit::TestEnv::new();
        let mut ctx = t.ctx();
        // The test server is plain http: allowed.
        assert_eq!(Http::for_ctx(&ctx).get(&s.url("/a"), 10).unwrap(), b"x");
        ctx.releases = "https://github.com".into();
        assert!(Http::for_ctx(&ctx).get(&s.url("/a"), 10).is_err());
    }

    #[test]
    fn proxies_come_from_the_given_environment() {
        assert!(proxy_from(&Env::default()).is_none());
        let p = proxy_from(&Env::from_pairs([(
            "https_proxy",
            "http://u:p%40ss@example.com:3128",
        )]))
        .unwrap();
        assert_eq!((p.host(), p.port()), ("example.com", 3128));
        let all = Env::from_pairs([("HTTP_PROXY", "http://h:1"), ("ALL_PROXY", "http://a:2")]);
        assert_eq!(proxy_from(&all).unwrap().host(), "a");
        let np = Env::from_pairs([
            ("HTTPS_PROXY", "http://u:pw@h:8080"),
            ("NO_PROXY", "localhost, .internal"),
        ]);
        let p = proxy_from(&np).unwrap();
        assert_eq!(
            (p.username(), p.password(), p.port()),
            (Some("u"), Some("pw"), 8080)
        );
        assert!(p.is_no_proxy(&"http://localhost/x".parse().unwrap()));
        assert!(p.is_no_proxy(&"http://a.internal/x".parse().unwrap()));
        assert!(!p.is_no_proxy(&"https://github.com/x".parse().unwrap()));
        assert!(proxy_from(&Env::from_pairs([("HTTPS_PROXY", "::not a url::")])).is_none());

        // Through the proxy the environment names (here: nothing listening), unless NO_PROXY
        // exempts the host.
        let s = Server::start();
        s.put("/a", b"x".to_vec());
        let t = crate::testkit::TestEnv::new();
        let mut ctx = t.ctx();
        ctx.env.set("HTTP_PROXY", "http://127.0.0.1:1");
        assert!(Http::for_ctx(&ctx).get(&s.url("/a"), 10).is_err());
        ctx.env.set("NO_PROXY", "127.0.0.1");
        assert_eq!(Http::for_ctx(&ctx).get(&s.url("/a"), 10).unwrap(), b"x");
    }
}
