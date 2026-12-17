//! `<root>` and everything under it (spec §3.1): `$PROPEL_HOME`, else `~/.propel` on Unix and
//! `%LOCALAPPDATA%\propel` on Windows.
//!
//! ```text
//! <root>/bin/propel[.exe], ppl[.exe]      the front door
//! <root>/engine/<version>/propel-engine   the active engine and at most one previous
//! <root>/modules/<name>/<version>/...     installed modules
//! <root>/staging/<unique>/                downloads and extractions in flight
//! <root>/installed.json                   what is installed (state.rs)
//! ```
//!
//! Every name and version joined into a path is validated first: a module name is
//! `[a-z0-9_-]+` ([`valid_module_name`]), a version is semver (no separators), and an entry
//! point is a plain relative path ([`validate_entry`]) of portable components
//! ([`component_problem`]: no Windows device name such as `NUL` or `com1.txt`, no trailing `.`
//! or space, which Windows strips, so two names would be one file there). `installed.json` is
//! held to the same rules when it is read (`state.rs`).

use crate::ctx::{Env, Os, Platform};
use crate::error::{Error, Result};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root(PathBuf);

impl Root {
    pub fn new(path: impl Into<PathBuf>) -> Root {
        Root(path.into())
    }

    /// `PROPEL_HOME` (made absolute against the working directory), else the platform default.
    pub fn resolve(env: &Env, os: Os) -> Result<Root> {
        if let Some(home) = env.non_empty("PROPEL_HOME") {
            let p = PathBuf::from(home);
            let p = std::path::absolute(&p).map_err(|e| Error::io(p.display(), &e))?;
            return Ok(Root(p));
        }
        let (var, tail): (&str, &[&str]) = match os {
            Os::Windows => ("LOCALAPPDATA", &["propel"]),
            _ => ("HOME", &[".propel"]),
        };
        let base = env
            .non_empty(var)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| {
                Error::unsupported(format!("can't tell where to install Propel: {var} is not set"))
                    .with_hint("Set PROPEL_HOME to an absolute directory")
            })?;
        Ok(Root(tail.iter().fold(base, |p, t| p.join(t))))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn bin(&self) -> PathBuf {
        self.0.join("bin")
    }

    pub fn engines(&self) -> PathBuf {
        self.0.join("engine")
    }

    pub fn engine_dir(&self, version: &str) -> PathBuf {
        self.engines().join(version)
    }

    pub fn engine_exe(&self, version: &str, p: &Platform) -> PathBuf {
        self.engine_dir(version).join(p.exe("propel-engine"))
    }

    pub fn modules(&self) -> PathBuf {
        self.0.join("modules")
    }

    pub fn module_dir(&self, name: &str) -> PathBuf {
        self.modules().join(name)
    }

    pub fn module_version_dir(&self, name: &str, version: &str) -> PathBuf {
        self.module_dir(name).join(version)
    }

    pub fn staging(&self) -> PathBuf {
        self.0.join("staging")
    }

    pub fn installed_json(&self) -> PathBuf {
        self.0.join("installed.json")
    }

    pub fn lock_file(&self) -> PathBuf {
        self.0.join(".lock")
    }
}

/// A module name: non-empty ASCII `[a-z0-9_-]`.
pub fn valid_module_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// A version joined into a path: valid semver (which has no separators or dots-only parts).
pub fn validate_version(v: &str) -> Result<semver::Version> {
    semver::Version::parse(v).map_err(|e| Error::invalid(format!("{v:?} is not a version: {e}")))
}

/// Windows' reserved device names: a file called one of these (with any extension) is the
/// device, not a file.
const DEVICES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9",
    "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Why the path component `c` (not `.`, `..` or empty: callers decide those) can't be a file
/// name on every platform; `None` when it can.
pub fn component_problem(c: &str) -> Option<&'static str> {
    if c.ends_with('.') || c.ends_with(' ') {
        return Some("ends with a dot or a space");
    }
    let stem = c.split('.').next().unwrap_or(c).trim_end();
    if DEVICES.iter().any(|d| stem.eq_ignore_ascii_case(d)) {
        return Some("is a Windows device name");
    }
    None
}

/// A module's entry point: a relative path of plain components, `/`-separated (no leading
/// `/`, no `\`, no drive prefix, no `.`/`..`, no empty component, nothing
/// [`component_problem`] refuses).
pub fn validate_entry(entry: &str) -> Result<()> {
    let bad = |why: &str| Err(Error::invalid(format!("entry {entry:?} {why}")));
    if entry.is_empty() {
        return bad("is empty");
    }
    if entry.starts_with('/') {
        return bad("is absolute");
    }
    if entry.contains('\\') {
        return bad("contains `\\`");
    }
    if entry.contains(':') {
        return bad("has a drive or stream prefix");
    }
    for part in entry.split('/') {
        match part {
            "" => return bad("has an empty component"),
            "." | ".." => return bad("leaves its directory"),
            c => {
                if let Some(why) = component_problem(c) {
                    return bad(&format!("has a component that {why}"));
                }
            }
        }
    }
    Ok(())
}

/// `entry` (validated) under `dir`.
pub fn join_entry(dir: &Path, entry: &str) -> Result<PathBuf> {
    validate_entry(entry)?;
    Ok(entry.split('/').fold(dir.to_path_buf(), |p, c| p.join(c)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_resolution() {
        let d = tempfile::tempdir().unwrap();
        let env = Env::from_pairs([("PROPEL_HOME", d.path().as_os_str())]);
        assert_eq!(Root::resolve(&env, Os::Linux).unwrap().path(), d.path());
        // Relative: made absolute.
        let env = Env::from_pairs([("PROPEL_HOME", "rel")]);
        assert!(Root::resolve(&env, Os::Linux).unwrap().path().is_absolute());

        let home = std::env::temp_dir();
        let env = Env::from_pairs([("HOME", home.as_os_str()), ("PROPEL_HOME", "".as_ref())]);
        assert_eq!(
            Root::resolve(&env, Os::Linux).unwrap().path(),
            home.join(".propel")
        );
        assert_eq!(
            Root::resolve(&env, Os::Macos).unwrap().path(),
            home.join(".propel")
        );
        let env = Env::from_pairs([("LOCALAPPDATA", home.as_os_str())]);
        assert_eq!(
            Root::resolve(&env, Os::Windows).unwrap().path(),
            home.join("propel")
        );

        let e = Root::resolve(&Env::default(), Os::Linux).unwrap_err();
        assert_eq!(e.code, "env_unsupported");
        assert!(e.message.contains("HOME"));
        let e = Root::resolve(&Env::from_pairs([("LOCALAPPDATA", "relative")]), Os::Windows).unwrap_err();
        assert!(e.message.contains("LOCALAPPDATA"));
    }

    #[test]
    fn layout() {
        let r = Root::new("/r");
        let p = Platform {
            os: Os::Windows,
            arch: "x86_64".into(),
        };
        assert_eq!(r.bin(), Path::new("/r/bin"));
        assert_eq!(
            r.engine_exe("0.2.0", &p),
            Path::new("/r/engine/0.2.0/propel-engine.exe")
        );
        assert_eq!(
            r.module_version_dir("dev", "0.1.0"),
            Path::new("/r/modules/dev/0.1.0")
        );
        assert_eq!(r.staging(), Path::new("/r/staging"));
        assert_eq!(r.installed_json(), Path::new("/r/installed.json"));
        assert_eq!(r.lock_file(), Path::new("/r/.lock"));
    }

    #[test]
    fn module_names() {
        for ok in ["dev", "host", "my-mod_2"] {
            assert!(valid_module_name(ok), "{ok}");
        }
        for bad in ["", "Dev", "a/b", "a.b", "..", "a b", "é"] {
            assert!(!valid_module_name(bad), "{bad}");
        }
    }

    #[test]
    fn versions() {
        assert_eq!(validate_version("0.2.0").unwrap(), semver::Version::new(0, 2, 0));
        assert!(validate_version("0.2.0-rc.1+b5").is_ok());
        for bad in ["", "..", "1.0", "1.0.0/x", "v1.0.0"] {
            assert!(validate_version(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn entries() {
        for ok in [
            "bin/propel-dev",
            "propel-dev",
            "bin/propel-dev.cmd",
            "a/b/c..d",
            "bin/console",
            "lib/nul-terminated",
            "com10",
        ] {
            validate_entry(ok).unwrap();
        }
        for (bad, why) in [
            ("", "empty"),
            ("/bin/x", "absolute"),
            ("bin\\x", "`\\`"),
            ("C:/x", "drive"),
            ("c:x", "drive"),
            ("bin//x", "empty component"),
            ("bin/", "empty component"),
            ("../x", "leaves"),
            ("bin/../../x", "leaves"),
            ("./x", "leaves"),
            ("bin/NUL", "device name"),
            ("bin/com1.cmd", "device name"),
            ("Aux/x", "device name"),
            ("bin/x.", "dot or a space"),
            ("bin /x", "dot or a space"),
        ] {
            let e = validate_entry(bad).unwrap_err();
            assert!(e.message.contains(why), "{bad}: {}", e.message);
        }
        assert_eq!(
            join_entry(Path::new("/m"), "bin/x").unwrap(),
            Path::new("/m/bin/x")
        );
        assert!(join_entry(Path::new("/m"), "../x").is_err());
    }
}
