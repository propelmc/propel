//! Release manifests (spec §4.1) and the trust chain that admits them (§4.2, §4.4).
//!
//! - `engine.json` (`propelmc/engine`), `module.json` (each module's repo) and `cli.json`
//!   (`propelmc/propel`) list, per target triple, a file and its SHA-256.
//! - A manifest is fetched with its `<name>.minisig` and the signature is verified against the
//!   compiled-in release key ([`crate::ctx::RELEASE_PUBKEY`], `.github/minisign.pub`) **before**
//!   it is parsed: no URL or hash is read from an unsigned byte. Legacy (non-prehashed)
//!   signatures are refused.
//! - The signature's trusted comment (signed too) names the release and the asset:
//!   `<product> v<version> <asset>` (`propel v0.1.0 cli.json`, `propel-engine v0.2.0
//!   engine.json`, `propel-dev v0.1.0 module.json`, `propel-box v0.1.0 module.json`:
//!   `minisign -t "<product> $TAG <asset>"`).
//!   Its last word must be the asset fetched and the word before it `v` + the manifest's own
//!   version, so one signed manifest can't stand in for another (an `engine.json` uploaded as
//!   `cli.json`) or for another release of itself.
//! - A target's `file` is a plain file name of `[A-Za-z0-9._+-]`, not starting with a dot: it
//!   becomes a URL's last segment and a file in `staging/`.
//! - Downloads go to `<root>/staging/` and are compared with the manifest's SHA-256 before they
//!   leave it; a mismatch deletes the file and fails with `download_failed`.
//! - URLs are GitHub's unauthenticated release downloads: `<base>/<repo>/releases/latest/download/<asset>`
//!   or `.../releases/download/v<version>/<asset>`. Files a manifest names are fetched from that
//!   manifest's own tag, never "latest", so a release published in between can't mix in.
//! - Manifests are forward-compatible (unknown fields kept in `extra`); a `schema_version`
//!   other than 1 is refused with a hint to update `propel`.

use crate::error::{Error, Result};
use crate::http::{Http, SMALL_LIMIT};
use crate::paths::{validate_entry, validate_version};
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::Path;

pub const SCHEMA_VERSION: u32 = 1;
pub const CLI_REPO: &str = "propelmc/propel";
pub const ENGINE_REPO: &str = "propelmc/engine";

/// A first-party module `propel install` knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Known {
    pub name: &'static str,
    pub repo: &'static str,
    /// The product's name, for people.
    pub title: &'static str,
    /// It has a release: until then `propel <name>` and `propel install <name>` say it isn't
    /// available yet ([`Known::available`]).
    pub released: bool,
    /// The directory in `<root>` where it keeps what it can make again, if it has one: its own to
    /// fill, and removed with it. Only a name the module itself uses, since a shared `<root>`
    /// holds other tools' files too.
    pub cache: Option<&'static str>,
    /// What it keeps for the user in `<root>` that can't be made again, if it does: it is never removed.
    pub saved: Option<Kept>,
    /// The directory in `<root>` with what it notes of its servers, if it has one. Without a runtime there
    /// are none, so `uninstall --all` removes it then.
    pub notes: Option<&'static str>,
}

/// Things of the user's in a directory of `<root>`, which a module put there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kept {
    pub dir: &'static str,
    /// For people, in the plural.
    pub what: &'static str,
}

/// The first-party registry (spec §4.2): `dev` (Propel Dev) and `box` (Propel Box, also
/// `propel run`); `host` is reserved for Propel Host, not out yet.
pub const MODULES: &[Known] = &[
    Known {
        name: "dev",
        repo: "propelmc/propel-dev",
        title: "Propel Dev",
        released: true,
        cache: Some("dev-cache"),
        saved: None,
        notes: None,
    },
    Known {
        name: "box",
        repo: "propelmc/propel-box",
        title: "Propel Box",
        released: true,
        cache: None,
        saved: Some(Kept {
            dir: "box-saved",
            what: "servers saved with 'propel box snapshot'",
        }),
        notes: Some("box-recipes"),
    },
    Known {
        name: "host",
        repo: "propelmc/propel-host",
        title: "Propel Host",
        released: false,
        cache: None,
        saved: None,
        notes: None,
    },
];

pub fn known(name: &str) -> Option<&'static Known> {
    MODULES.iter().find(|k| k.name == name)
}

/// The names of the modules that can be installed, for hints.
pub fn released_names() -> Vec<&'static str> {
    MODULES.iter().filter(|k| k.released).map(|k| k.name).collect()
}

impl Known {
    /// `self`, or `not_found` while it has no release.
    pub fn available(&'static self) -> Result<&'static Known> {
        if self.released {
            return Ok(self);
        }
        Err(
            Error::not_found(format!("{} isn't available yet", self.title)).with_hint(format!(
                "The modules you can install: {}",
                released_names().join(", ")
            )),
        )
    }
}

/// What people call module `name`: its product name, else `propel <name>`.
pub fn title(name: &str) -> String {
    known(name).map_or_else(|| format!("propel {name}"), |k| k.title.to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub file: String,
    pub sha256: String,
    /// The module's entry point for this target, overriding the manifest's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineReq {
    pub api: u32,
    pub min: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineManifest {
    pub schema_version: u32,
    pub version: String,
    pub build_id: String,
    pub api: u32,
    pub targets: BTreeMap<String, Target>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleManifest {
    pub schema_version: u32,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub summary: String,
    pub entry: String,
    #[serde(default)]
    pub doctor: bool,
    pub engine: EngineReq,
    pub targets: BTreeMap<String, Target>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliManifest {
    pub schema_version: u32,
    pub version: String,
    pub targets: BTreeMap<String, Target>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl EngineManifest {
    pub fn semver(&self) -> Version {
        Version::parse(&self.version).expect("validated on parse")
    }
}

impl ModuleManifest {
    pub fn semver(&self) -> Version {
        Version::parse(&self.version).expect("validated on parse")
    }

    pub fn min(&self) -> Version {
        Version::parse(&self.engine.min).expect("validated on parse")
    }

    /// The first of `targets` this module is published for, and its entry point.
    pub fn target(&self, targets: &[String]) -> Result<(&Target, &str)> {
        let t = targets.iter().find_map(|t| self.targets.get(t)).ok_or_else(|| {
            Error::unsupported(format!(
                "{} {} isn't available for this platform ({})",
                title(&self.name),
                self.version,
                targets.join(", ")
            ))
        })?;
        Ok((t, t.entry.as_deref().unwrap_or(&self.entry)))
    }
}

/// `target` of a manifest listing `targets`.
pub fn target<'a>(targets: &'a BTreeMap<String, Target>, target: &str, what: &str) -> Result<&'a Target> {
    targets
        .get(target)
        .ok_or_else(|| Error::unsupported(format!("{what} isn't available for this platform ({target})")))
}

fn check_schema(v: u32, what: &str) -> Result<()> {
    if v == SCHEMA_VERSION {
        return Ok(());
    }
    Err(Error::unsupported(format!(
        "{what} has schema version {v}, which this propel doesn't read"
    ))
    .with_hint("Update propel first: 'propel update cli'"))
}

fn check_targets(targets: &BTreeMap<String, Target>, what: &str) -> Result<()> {
    for (name, t) in targets {
        let plain = !t.file.is_empty()
            && !t.file.starts_with('.')
            && t.file
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
            && crate::paths::component_problem(&t.file).is_none();
        if !plain {
            return Err(Error::invalid(format!(
                "{what}: {name}'s file {:?} is not a file name",
                t.file
            )));
        }
        let hex = t.sha256.len() == 64
            && t.sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !hex {
            return Err(Error::invalid(format!(
                "{what}: {name}'s sha256 is not 64 lower-case hex digits"
            )));
        }
        if let Some(e) = &t.entry {
            validate_entry(e)?;
        }
    }
    Ok(())
}

fn parse<T: serde::de::DeserializeOwned>(bytes: &[u8], what: &str) -> Result<T> {
    let v: Value =
        serde_json::from_slice(bytes).map_err(|e| Error::invalid(format!("{what} is not JSON: {e}")))?;
    if let Some(n) = v.get("schema_version").and_then(Value::as_u64) {
        check_schema(u32::try_from(n).unwrap_or(u32::MAX), what)?;
    }
    serde_json::from_value(v).map_err(|e| Error::invalid(format!("{what} is malformed: {e}")))
}

pub fn parse_engine(bytes: &[u8]) -> Result<EngineManifest> {
    let m: EngineManifest = parse(bytes, "engine.json")?;
    check_schema(m.schema_version, "engine.json")?;
    validate_version(&m.version)?;
    check_targets(&m.targets, "engine.json")?;
    Ok(m)
}

pub fn parse_module(bytes: &[u8]) -> Result<ModuleManifest> {
    let m: ModuleManifest = parse(bytes, "module.json")?;
    check_schema(m.schema_version, "module.json")?;
    if !crate::paths::valid_module_name(&m.name) {
        return Err(Error::invalid(format!(
            "module.json names an invalid module {:?}",
            m.name
        )));
    }
    validate_version(&m.version)?;
    validate_version(&m.engine.min)?;
    validate_entry(&m.entry)?;
    check_targets(&m.targets, "module.json")?;
    Ok(m)
}

pub fn parse_cli(bytes: &[u8]) -> Result<CliManifest> {
    let m: CliManifest = parse(bytes, "cli.json")?;
    check_schema(m.schema_version, "cli.json")?;
    validate_version(&m.version)?;
    check_targets(&m.targets, "cli.json")?;
    Ok(m)
}

/// Verifies the minisign `signature` of `bytes` with `pubkey` (a `minisign.pub` file's text),
/// returning its (verified) trusted comment.
pub fn verify(bytes: &[u8], signature: &[u8], pubkey: &str, what: &str) -> Result<String> {
    let key = minisign_verify::PublicKey::decode(pubkey.trim())
        .map_err(|e| Error::internal(format!("the release key is unreadable: {e}")))?;
    let bad = |why: String| {
        Error::new(
            crate::error::code::DOWNLOAD_FAILED,
            format!("{what}'s signature doesn't verify: {why}"),
        )
        .with_hint("The download was altered or is not an official Propel release; try again later")
    };
    let text = std::str::from_utf8(signature).map_err(|e| bad(e.to_string()))?;
    let sig = minisign_verify::Signature::decode(text).map_err(|e| bad(e.to_string()))?;
    key.verify(bytes, &sig, false).map_err(|e| bad(e.to_string()))?;
    Ok(sig.trusted_comment().to_owned())
}

fn not_this(what: &str, why: String) -> Error {
    Error::new(
        crate::error::code::DOWNLOAD_FAILED,
        format!("{what} is signed for {why}"),
    )
    .with_hint("The release is mixed up or not an official Propel release; try again later")
}

/// The release tag (`v0.2.0`) a manifest `asset`'s trusted comment names, once its last word
/// is `asset`.
fn signed_tag(comment: &str, asset: &str) -> Result<String> {
    let words: Vec<&str> = comment.split_whitespace().collect();
    match words.as_slice() {
        [.., tag, last] if *last == asset => Ok((*tag).to_owned()),
        _ => Err(not_this(asset, format!("something else ({comment:?})"))),
    }
}

/// Checks that a manifest of `version` was signed for its own release `tag`.
fn check_tag(tag: &str, version: &str, asset: &str) -> Result<()> {
    if tag.strip_prefix('v') == Some(version) {
        return Ok(());
    }
    Err(not_this(
        asset,
        format!("release {tag}, but says it is version {version}"),
    ))
}

/// GitHub releases under `base`, verified with `pubkey`.
pub struct Releases<'a> {
    pub base: &'a str,
    pub pubkey: &'a str,
    pub http: &'a Http,
}

impl Releases<'_> {
    /// The download URL of `asset` in `repo`'s release `version` (latest when `None`).
    pub fn url(&self, repo: &str, version: Option<&str>, asset: &str) -> String {
        let base = self.base.trim_end_matches('/');
        match version {
            None => format!("{base}/{repo}/releases/latest/download/{asset}"),
            Some(v) => format!("{base}/{repo}/releases/download/v{v}/{asset}"),
        }
    }

    /// `asset` and the release tag its signature names, verified.
    pub fn signed(&self, repo: &str, version: Option<&str>, asset: &str) -> Result<(Vec<u8>, String)> {
        let body = self.http.get(&self.url(repo, version, asset), SMALL_LIMIT)?;
        let sig = self
            .http
            .get(&self.url(repo, version, &format!("{asset}.minisig")), SMALL_LIMIT)?;
        let comment = verify(&body, &sig, self.pubkey, asset)?;
        let tag = signed_tag(&comment, asset)?;
        Ok((body, tag))
    }

    pub fn engine(&self, version: Option<&str>) -> Result<EngineManifest> {
        let (body, tag) = self.signed(ENGINE_REPO, version, "engine.json")?;
        let m = parse_engine(&body)?;
        check_pinned(version, &m.version, "engine.json")?;
        check_tag(&tag, &m.version, "engine.json")?;
        Ok(m)
    }

    pub fn module(&self, known: &Known, version: Option<&str>) -> Result<ModuleManifest> {
        let (body, tag) = self.signed(known.repo, version, "module.json")?;
        let m = parse_module(&body)?;
        if m.name != known.name {
            return Err(Error::invalid(format!(
                "{}'s module.json is for {:?}, not {:?}",
                known.repo, m.name, known.name
            )));
        }
        check_pinned(version, &m.version, "module.json")?;
        check_tag(&tag, &m.version, "module.json")?;
        Ok(m)
    }

    pub fn cli(&self, version: Option<&str>) -> Result<CliManifest> {
        let (body, tag) = self.signed(CLI_REPO, version, "cli.json")?;
        let m = parse_cli(&body)?;
        check_pinned(version, &m.version, "cli.json")?;
        check_tag(&tag, &m.version, "cli.json")?;
        Ok(m)
    }

    /// Downloads `t` of release `version` of `repo` to `dest` (in staging) and checks its
    /// SHA-256; a mismatch removes it.
    pub fn fetch(&self, repo: &str, version: &str, t: &Target, dest: &Path) -> Result<()> {
        let url = self.url(repo, Some(version), &t.file);
        let got = self.http.download(&url, dest)?;
        if got != t.sha256 {
            let _ = std::fs::remove_file(dest);
            return Err(Error::download(
                &url,
                format!(
                    "{} is corrupt: its SHA-256 is {got}, the release says {}",
                    t.file, t.sha256
                ),
            )
            .with_hint("Try again; if it persists, the release is broken"));
        }
        Ok(())
    }
}

fn check_pinned(asked: Option<&str>, got: &str, what: &str) -> Result<()> {
    match asked {
        Some(v) if v != got => Err(Error::invalid(format!(
            "release v{v}'s {what} says version {got}"
        ))),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{Keys, Server, sha256};

    const SHA: &str = "0000000000000000000000000000000000000000000000000000000000000000";

    fn engine_json() -> String {
        format!(
            r#"{{"schema_version":1,"version":"0.2.0","build_id":"1e7c19e00000","api":1,"targets":{{
            "x86_64-unknown-linux-musl":{{"file":"propel-engine-x86_64-unknown-linux-musl","sha256":"{SHA}"}},
            "x86_64-pc-windows-msvc":{{"file":"propel-engine-x86_64-pc-windows-msvc.exe","sha256":"{SHA}"}}}},
            "notes":"new field"}}"#
        )
    }

    fn module_json() -> String {
        format!(
            r#"{{"schema_version":1,"name":"dev","version":"0.1.0","summary":"Live development for Minecraft plugins",
            "entry":"bin/propel-dev","doctor":true,"engine":{{"api":1,"min":"0.2.0"}},"targets":{{
            "x86_64-unknown-linux-gnu":{{"file":"propel-dev-0.1.0-x86_64-unknown-linux-gnu.tar.gz","sha256":"{SHA}"}},
            "x86_64-pc-windows-msvc":{{"file":"propel-dev-0.1.0-x86_64-pc-windows-msvc.zip","sha256":"{SHA}","entry":"bin/propel-dev.cmd"}}}}}}"#
        )
    }

    #[test]
    fn registry() {
        assert_eq!(known("dev").unwrap().repo, "propelmc/propel-dev");
        assert_eq!(known("box").unwrap().repo, "propelmc/propel-box");
        assert_eq!(known("host").unwrap().repo, "propelmc/propel-host");
        assert!(known("engine").is_none());
        assert!(known("run").is_none(), "`run` is an alias, not a module");
        assert_eq!(title("dev"), "Propel Dev");
        assert_eq!(title("box"), "Propel Box");
        assert_eq!(released_names(), ["dev", "box"]);
        assert!(known("box").unwrap().available().is_ok());
        assert_eq!(title("x"), "propel x");
    }

    #[test]
    fn parses_the_spec_examples() {
        let e = parse_engine(engine_json().as_bytes()).unwrap();
        assert_eq!((e.semver(), e.api), (Version::new(0, 2, 0), 1));
        assert_eq!(e.extra["notes"], "new field");
        assert!(target(&e.targets, "x86_64-unknown-linux-musl", "x").is_ok());
        assert_eq!(
            target(&e.targets, "aarch64-apple-darwin", "the engine")
                .unwrap_err()
                .code,
            "env_unsupported"
        );

        let m = parse_module(module_json().as_bytes()).unwrap();
        assert_eq!(
            (m.semver(), m.min()),
            (Version::new(0, 1, 0), Version::new(0, 2, 0))
        );
        let linux = vec![
            "x86_64-unknown-linux-gnu".to_owned(),
            "x86_64-unknown-linux-musl".to_owned(),
        ];
        assert_eq!(m.target(&linux).unwrap().1, "bin/propel-dev");
        let win = vec!["x86_64-pc-windows-msvc".to_owned()];
        assert_eq!(m.target(&win).unwrap().1, "bin/propel-dev.cmd");
        let e = m.target(&["aarch64-apple-darwin".to_owned()]).unwrap_err();
        assert!(e.message.contains("Propel Dev 0.1.0 isn't available"));

        let c = parse_cli(
            format!(r#"{{"schema_version":1,"version":"0.1.0","targets":{{"x":{{"file":"propel-x","sha256":"{SHA}"}}}}}}"#)
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(c.version, "0.1.0");
    }

    #[test]
    fn refuses_bad_manifests() {
        let e = engine_json();
        for (bad, why) in [
            (
                e.replace(r#""schema_version":1"#, r#""schema_version":2"#),
                "schema version 2",
            ),
            (e.replace("0.2.0", "latest"), "not a version"),
            (
                e.replace("propel-engine-x86_64-unknown-linux-musl\"", "../x\""),
                "not a file name",
            ),
            (e.replace(SHA, "abc"), "64 lower-case hex"),
            (
                e.replace("propel-engine-x86_64-unknown-linux-musl\"", ".hidden\""),
                "not a file name",
            ),
            (
                e.replace("propel-engine-x86_64-unknown-linux-musl\"", "a?b#c%d\""),
                "not a file name",
            ),
            (
                e.replace("propel-engine-x86_64-unknown-linux-musl\"", "nul.exe\""),
                "not a file name",
            ),
            (
                e.replace("propel-engine-x86_64-unknown-linux-musl\"", "x y\""),
                "not a file name",
            ),
            (e.replace(r#""api":1,"#, ""), "malformed"),
            ("{".to_owned(), "not JSON"),
        ] {
            let err = parse_engine(bad.as_bytes()).unwrap_err();
            assert!(err.message.contains(why), "{why}: {}", err.message);
        }
        let m = module_json();
        for (bad, why) in [
            (m.replace(r#""name":"dev""#, r#""name":"../x""#), "invalid module"),
            (
                m.replace(r#""entry":"bin/propel-dev""#, r#""entry":"/bin/sh""#),
                "absolute",
            ),
            (
                m.replace(r#""entry":"bin/propel-dev.cmd""#, r#""entry":"..\\x""#),
                "`\\`",
            ),
            (m.replace(r#""min":"0.2.0""#, r#""min":"two""#), "not a version"),
            (
                m.replace(r#""version":"0.1.0""#, r#""version":"x""#),
                "not a version",
            ),
            (
                m.replace(r#""schema_version":1"#, r#""schema_version":7"#),
                "schema version 7",
            ),
        ] {
            let err = parse_module(bad.as_bytes()).unwrap_err();
            assert!(err.message.contains(why), "{why}: {}", err.message);
        }
        assert!(parse_cli(br#"{"schema_version":3,"version":"1.0.0","targets":{}}"#).is_err());
        assert!(parse_cli(br#"{"schema_version":1,"version":"one","targets":{}}"#).is_err());
        assert!(
            parse_cli(br#"{"schema_version":1,"version":"1.0.0","targets":{"t":{"file":"","sha256":"x"}}}"#)
                .is_err()
        );
        let err = check_schema(2, "x").unwrap_err();
        assert!(err.hint.unwrap().contains("propel update cli"));
    }

    #[test]
    fn signatures() {
        let k = Keys::generate();
        let body = b"{\"a\":1}";
        let sig = k.sign(body);
        verify(body, sig.as_bytes(), &k.public, "x.json").unwrap();
        let e = verify(b"{\"a\":2}", sig.as_bytes(), &k.public, "x.json").unwrap_err();
        assert_eq!(e.code, "download_failed");
        assert!(e.message.contains("x.json's signature doesn't verify"));
        let other = Keys::generate();
        assert!(verify(body, other.sign(body).as_bytes(), &k.public, "x").is_err());
        assert!(verify(body, b"garbage", &k.public, "x").is_err());
        assert!(verify(body, &[0xff, 0xfe], &k.public, "x").is_err());
        assert!(verify(body, k.sign_legacy(body).as_bytes(), &k.public, "x").is_err());
        assert_eq!(
            verify(body, sig.as_bytes(), "nonsense", "x").unwrap_err().code,
            "internal"
        );
        // The compiled-in key parses.
        minisign_verify::PublicKey::decode(crate::ctx::RELEASE_PUBKEY.trim()).unwrap();
    }

    #[test]
    fn fetches_signed_manifests() {
        let s = Server::start();
        let k = Keys::generate();
        let http = Http::default();
        let base = s.url("");
        let r = Releases {
            base: &base,
            pubkey: &k.public,
            http: &http,
        };
        assert_eq!(
            r.url("o/r", None, "a"),
            format!("{base}/o/r/releases/latest/download/a")
        );
        assert_eq!(
            r.url("o/r", Some("1.0.0"), "a"),
            format!("{base}/o/r/releases/download/v1.0.0/a")
        );

        s.publish_signed(
            &k,
            ENGINE_REPO,
            "0.2.0",
            "engine.json",
            engine_json().into_bytes(),
            true,
        );
        assert_eq!(r.engine(None).unwrap().version, "0.2.0");
        assert_eq!(r.engine(Some("0.2.0")).unwrap().version, "0.2.0");
        s.publish_signed(
            &k,
            ENGINE_REPO,
            "0.3.0",
            "engine.json",
            engine_json().into_bytes(),
            false,
        );
        assert!(
            r.engine(Some("0.3.0"))
                .unwrap_err()
                .message
                .contains("says version 0.2.0")
        );

        let dev = known("dev").unwrap();
        s.publish_signed(
            &k,
            dev.repo,
            "0.1.0",
            "module.json",
            module_json().into_bytes(),
            true,
        );
        assert_eq!(r.module(dev, None).unwrap().name, "dev");
        let host = known("host").unwrap();
        s.publish_signed(
            &k,
            host.repo,
            "0.1.0",
            "module.json",
            module_json().into_bytes(),
            true,
        );
        assert!(r.module(host, None).unwrap_err().message.contains("not \"host\""));

        let cli = format!(
            r#"{{"schema_version":1,"version":"0.2.0","targets":{{"t":{{"file":"propel-t","sha256":"{SHA}"}}}}}}"#
        );
        s.publish_signed(&k, CLI_REPO, "0.2.0", "cli.json", cli.clone().into_bytes(), true);
        assert_eq!(r.cli(None).unwrap().version, "0.2.0");

        // The trusted comment binds the asset and the release: another manifest signed by the
        // same key, or this one signed for another release, is refused.
        let resign = |trusted: &str, body: &[u8]| {
            s.publish(CLI_REPO, "0.2.0", "cli.json", body.to_vec());
            s.publish(
                CLI_REPO,
                "0.2.0",
                "cli.json.minisig",
                k.sign_as(body, trusted).into_bytes(),
            );
            r.cli(Some("0.2.0")).unwrap_err()
        };
        let e = resign("propel-engine v0.2.0 engine.json", cli.as_bytes());
        assert_eq!(e.code, "download_failed");
        assert!(
            e.message.contains("cli.json is signed for something else"),
            "{}",
            e.message
        );
        let e = resign("cli.json", cli.as_bytes());
        assert!(e.message.contains("something else"), "{}", e.message);
        let e = resign("propel v0.1.0 cli.json", cli.as_bytes());
        assert!(
            e.message
                .contains("signed for release v0.1.0, but says it is version 0.2.0"),
            "{}",
            e.message
        );
        let e = resign("propel 0.2.0 cli.json", cli.as_bytes());
        assert!(e.message.contains("release 0.2.0"), "{}", e.message);
        assert!(
            resign("propel v0.2.0 cli.json", b"{}")
                .message
                .contains("malformed")
        );
        s.publish(CLI_REPO, "0.2.0", "cli.json", cli.clone().into_bytes());
        s.publish(
            CLI_REPO,
            "0.2.0",
            "cli.json.minisig",
            k.sign_as(cli.as_bytes(), "propel  v0.2.0\tcli.json").into_bytes(),
        );
        assert_eq!(r.cli(Some("0.2.0")).unwrap().version, "0.2.0");
        let e = r.engine(Some("0.2.0"));
        assert!(e.is_ok());
        s.publish(
            ENGINE_REPO,
            "0.2.0",
            "engine.json.minisig",
            k.sign_as(engine_json().as_bytes(), "x v0.1.0 engine.json")
                .into_bytes(),
        );
        assert!(
            r.engine(Some("0.2.0"))
                .unwrap_err()
                .message
                .contains("release v0.1.0")
        );
        s.publish(
            dev.repo,
            "0.1.0",
            "module.json.minisig",
            k.sign_as(module_json().as_bytes(), "x v0.1.0 cli.json")
                .into_bytes(),
        );
        assert!(
            r.module(dev, None)
                .unwrap_err()
                .message
                .contains("something else")
        );
        s.publish(
            dev.repo,
            "0.1.0",
            "module.json.minisig",
            k.sign_as(module_json().as_bytes(), "x v9.9.9 module.json")
                .into_bytes(),
        );
        assert!(
            r.module(dev, None)
                .unwrap_err()
                .message
                .contains("release v9.9.9")
        );

        // A signature from another key, or a manifest swapped after signing.
        let other = Keys::generate();
        s.publish_signed(
            &other,
            ENGINE_REPO,
            "0.4.0",
            "engine.json",
            engine_json().into_bytes(),
            true,
        );
        assert_eq!(r.engine(None).unwrap_err().code, "download_failed");
        s.put(
            &format!("/{ENGINE_REPO}/releases/download/v0.2.0/engine.json"),
            b"{}".to_vec(),
        );
        assert!(r.engine(Some("0.2.0")).unwrap_err().message.contains("signature"));
        // No signature at all.
        s.put(
            "/o/r/releases/download/v1.0.0/engine.json",
            engine_json().into_bytes(),
        );
        assert!(
            r.signed("o/r", Some("1.0.0"), "engine.json")
                .unwrap_err()
                .message
                .contains("404")
        );
    }

    /// Propel Box's release, signed as its workflow signs it (`propel-box v0.1.0 module.json`),
    /// is admitted; Propel Dev's manifest in Box's release is not.
    #[test]
    fn box_releases_are_verified() {
        let s = Server::start();
        let k = Keys::generate();
        let http = Http::default();
        let base = s.url("");
        let r = Releases {
            base: &base,
            pubkey: &k.public,
            http: &http,
        };
        let b = known("box").unwrap();
        let body = module_json()
            .replace(r#""name":"dev""#, r#""name":"box""#)
            .replace("propel-dev", "propel-box");
        s.publish(b.repo, "0.1.0", "module.json", body.clone().into_bytes());
        s.publish(
            b.repo,
            "0.1.0",
            "module.json.minisig",
            k.sign_as(body.as_bytes(), "propel-box v0.1.0 module.json")
                .into_bytes(),
        );
        s.latest(b.repo, "0.1.0", &["module.json", "module.json.minisig"]);
        let m = r.module(b, None).unwrap();
        assert_eq!((m.name.as_str(), m.entry.as_str()), ("box", "bin/propel-box"));
        assert_eq!(r.module(b, Some("0.1.0")).unwrap().version, "0.1.0");
        assert!(
            s.requests()
                .iter()
                .any(|q| q.contains("/propelmc/propel-box/releases/latest/download/module.json"))
        );
        // Signed for another release of Box.
        s.publish(
            b.repo,
            "0.1.0",
            "module.json.minisig",
            k.sign_as(body.as_bytes(), "propel-box v0.0.9 module.json")
                .into_bytes(),
        );
        assert!(r.module(b, None).unwrap_err().message.contains("release v0.0.9"));
        // Dev's manifest, properly signed, in Box's release.
        s.publish_signed(
            &k,
            b.repo,
            "0.1.0",
            "module.json",
            module_json().into_bytes(),
            true,
        );
        let e = r.module(b, None).unwrap_err();
        assert!(e.message.contains(r#"is for "dev", not "box""#), "{}", e.message);
    }

    #[test]
    fn fetch_checks_the_digest() {
        let s = Server::start();
        let http = Http::default();
        let base = s.url("");
        let r = Releases {
            base: &base,
            pubkey: "",
            http: &http,
        };
        s.put("/o/r/releases/download/v1.0.0/bin", b"payload".to_vec());
        let d = tempfile::tempdir().unwrap();
        let good = Target {
            file: "bin".into(),
            sha256: sha256(b"payload"),
            entry: None,
            extra: Map::new(),
        };
        r.fetch("o/r", "1.0.0", &good, &d.path().join("ok")).unwrap();
        let bad = Target {
            sha256: sha256(b"other"),
            ..good.clone()
        };
        let e = r.fetch("o/r", "1.0.0", &bad, &d.path().join("bad")).unwrap_err();
        assert_eq!(e.code, "download_failed");
        assert!(e.message.contains("is corrupt"));
        assert!(!d.path().join("bad").exists());
        let missing = Target {
            file: "nope".into(),
            ..good
        };
        assert!(r.fetch("o/r", "1.0.0", &missing, &d.path().join("m")).is_err());
        assert!(!d.path().join("m").exists());
    }
}
