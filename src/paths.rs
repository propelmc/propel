//! `<root>` and everything under it (spec §3.1), resolved by [`Root::resolve`]:
//!
//! 1. `$PROPEL_HOME`, when set (made absolute against the working directory);
//! 2. else the Propel home this `propel` is installed in ([`installed_root`]), so a home the
//!    installer was given with `PROPEL_HOME` stays this `propel`'s in every new shell, where
//!    nothing sets it, `propel doctor`'s and `propel uninstall`'s view of PATH included;
//! 3. else `~/.propel` on Unix and `%LOCALAPPDATA%\propel` on Windows (a `cargo run` build, a
//!    copy of `propel` somewhere else).
//!
//! [`installed_root`] trusts the binary's location only when it is one the installers make:
//! with symlinks resolved (a link in `~/.local/bin`, `ppl`), this `propel` is `<root>/bin/propel`
//! or `<root>/bin/ppl` (`.exe` on Windows), and `<root>/bin` holds both, as the installers leave
//! it, or `<root>/installed.json` exists. Its spelling is the resolved one, but for the default
//! root's when that is the same directory (a symlinked home).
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
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root(PathBuf);

impl Root {
    pub fn new(path: impl Into<PathBuf>) -> Root {
        Root(path.into())
    }

    /// `PROPEL_HOME` (made absolute against the working directory), else the Propel home `exe`
    /// (this `propel`) is installed in, else the platform default.
    pub fn resolve(env: &Env, os: Os, exe: Option<&Path>) -> Result<Root> {
        if let Some(home) = env.non_empty("PROPEL_HOME") {
            let p = PathBuf::from(home);
            let p = std::path::absolute(&p).map_err(|e| Error::io(p.display(), &e))?;
            return Ok(Root(p));
        }
        let default = Root::default_path(env, os);
        let Some(installed) = exe.and_then(|e| installed_root(e, os)) else {
            return default.map(Root);
        };
        Ok(Root(match default {
            Ok(d) if same_dir(&d, &installed) => d,
            _ => installed,
        }))
    }

    /// `~/.propel`, or `%LOCALAPPDATA%\propel` on Windows.
    fn default_path(env: &Env, os: Os) -> Result<PathBuf> {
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
        Ok(tail.iter().fold(base, |p, t| p.join(t)))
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

/// The Propel home the program `exe` is installed in, by the layout the installers make (the
/// module doc); `None` when `exe` isn't in one.
pub fn installed_root(exe: &Path, os: Os) -> Option<PathBuf> {
    let exe = follow_links(exe)?;
    let names = match os {
        Os::Windows => ["propel.exe", "ppl.exe"],
        _ => ["propel", "ppl"],
    };
    let is = |a: &std::ffi::OsStr, b: &str| match os {
        Os::Windows => a.to_str().is_some_and(|a| a.eq_ignore_ascii_case(b)),
        _ => a == b,
    };
    let name = exe.file_name()?;
    if !names.iter().any(|n| is(name, n)) {
        return None;
    }
    let bin = exe.parent()?;
    if !is(bin.file_name()?, "bin") {
        return None;
    }
    let root = bin.parent()?;
    let both = names
        .iter()
        .all(|n| std::fs::symlink_metadata(bin.join(n)).is_ok());
    (both || root.join("installed.json").is_file()).then(|| root.to_path_buf())
}

/// The file `p` leads to through its own links (`~/.local/bin/propel`, `ppl`), keeping the
/// directories' spelling: the installer's, as its links and PATH lines have it (Linux's
/// `current_exe` is resolved already), tidied (no `.` or doubled `/`). A path with `..` in it
/// is resolved altogether.
fn follow_links(p: &Path) -> Option<PathBuf> {
    let mut p = p.to_path_buf();
    // As many as the kernel follows (Linux's MAXSYMLINKS).
    for _ in 0..40 {
        let Ok(target) = std::fs::read_link(&p) else {
            if p.components().any(|c| c == Component::ParentDir) {
                return std::fs::canonicalize(&p).ok();
            }
            let p: PathBuf = p.components().collect();
            return p.is_file().then_some(p);
        };
        p = p.parent()?.join(target);
    }
    None
}

/// Whether `a` and `b` name one directory, symlinks resolved.
fn same_dir(a: &Path, b: &Path) -> bool {
    a == b || std::fs::canonicalize(a).is_ok_and(|a| std::fs::canonicalize(b).is_ok_and(|b| a == b))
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
        assert_eq!(Root::resolve(&env, Os::Linux, None).unwrap().path(), d.path());
        // Relative: made absolute.
        let env = Env::from_pairs([("PROPEL_HOME", "rel")]);
        assert!(Root::resolve(&env, Os::Linux, None).unwrap().path().is_absolute());

        let home = std::env::temp_dir();
        let env = Env::from_pairs([("HOME", home.as_os_str()), ("PROPEL_HOME", "".as_ref())]);
        assert_eq!(
            Root::resolve(&env, Os::Linux, None).unwrap().path(),
            home.join(".propel")
        );
        assert_eq!(
            Root::resolve(&env, Os::Macos, None).unwrap().path(),
            home.join(".propel")
        );
        let env = Env::from_pairs([("LOCALAPPDATA", home.as_os_str())]);
        assert_eq!(
            Root::resolve(&env, Os::Windows, None).unwrap().path(),
            home.join("propel")
        );

        let e = Root::resolve(&Env::default(), Os::Linux, None).unwrap_err();
        assert_eq!(e.code, "env_unsupported");
        assert!(e.message.contains("HOME"));
        let e = Root::resolve(
            &Env::from_pairs([("LOCALAPPDATA", "relative")]),
            Os::Windows,
            None,
        )
        .unwrap_err();
        assert!(e.message.contains("LOCALAPPDATA"));
    }

    /// `<dir>/<root>/bin/propel` and `ppl` (a copy, as on Windows), `names` their names.
    fn installed(dir: &Path, root: &str, names: [&str; 2]) -> PathBuf {
        let bin = dir.join(root).join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        for n in names {
            std::fs::write(bin.join(n), "").unwrap();
        }
        bin.join(names[0])
    }

    #[test]
    fn root_from_the_binary() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let env = Env::from_pairs([("HOME", home.as_os_str())]);
        let resolve = |env: &Env, exe: &Path| Root::resolve(env, Os::Linux, Some(exe)).unwrap().0;
        let default = home.join(".propel");

        // <root>/bin with propel and ppl beside it: <root>, from either.
        let exe = installed(d.path(), "custom", ["propel", "ppl"]);
        let custom = d.path().join("custom");
        assert_eq!(resolve(&env, &exe), custom);
        assert_eq!(resolve(&env, &custom.join("bin/ppl")), custom);
        assert_eq!(installed_root(&exe, Os::Linux), Some(custom.clone()));
        // PROPEL_HOME still decides.
        let mut set = env.clone();
        set.set("PROPEL_HOME", d.path().join("other"));
        assert_eq!(resolve(&set, &exe), d.path().join("other"));
        // No HOME: the binary's home is enough.
        assert_eq!(resolve(&Env::default(), &exe), custom);

        // propel alone (`cargo install`, a copy): not a Propel home, unless it has a state.
        let lone = installed(d.path(), "lone", ["propel", "propel"]);
        assert_eq!(resolve(&env, &lone), default);
        std::fs::write(d.path().join("lone/installed.json"), "{}").unwrap();
        assert_eq!(resolve(&env, &lone), d.path().join("lone"));
        // Not in a `bin` (`cargo run`'s target/debug), another program, nothing there.
        let debug = d.path().join("target/debug");
        std::fs::create_dir_all(&debug).unwrap();
        for n in ["propel", "ppl"] {
            std::fs::write(debug.join(n), "").unwrap();
        }
        assert_eq!(resolve(&env, &debug.join("propel")), default);
        let other = installed(d.path(), "dev", ["propel-dev", "ppl"]);
        assert_eq!(resolve(&env, &other), default);
        assert_eq!(resolve(&env, &d.path().join("gone/bin/propel")), default);
        assert_eq!(installed_root(Path::new("/"), Os::Linux), None);
        // Neither: the default's error.
        assert!(Root::resolve(&Env::default(), Os::Linux, Some(&lone.with_file_name("x"))).is_err());

        // Windows' names, as Windows compares them (any case).
        let exe = installed(d.path(), "win", ["Propel.EXE", "ppl.exe"]);
        let win = d.path().join("win");
        assert_eq!(installed_root(&exe, Os::Windows), Some(win.clone()));
        assert_eq!(installed_root(&exe, Os::Linux), None);
        let upper = d.path().join("w2/BIN");
        std::fs::create_dir_all(&upper).unwrap();
        for n in ["propel.exe", "ppl.exe"] {
            std::fs::write(upper.join(n), "").unwrap();
        }
        assert_eq!(
            installed_root(&upper.join("propel.exe"), Os::Windows),
            Some(d.path().join("w2"))
        );
    }

    /// The links the installer makes, and its spellings of `<root>`.
    #[cfg(unix)]
    #[test]
    fn root_through_links() {
        use std::os::unix::fs::symlink;
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        let local = home.join(".local/bin");
        std::fs::create_dir_all(&local).unwrap();
        let env = Env::from_pairs([("HOME", home.as_os_str())]);
        let resolve = |exe: &Path| Root::resolve(&env, Os::Linux, Some(exe)).unwrap().0;
        let custom = d.path().join("custom");
        std::fs::create_dir_all(custom.join("bin")).unwrap();
        std::fs::write(custom.join("bin/propel"), "").unwrap();
        symlink("propel", custom.join("bin/ppl")).unwrap();

        // ~/.local/bin's links, to propel and to ppl (itself a link): the installer's spelling.
        symlink(custom.join("bin/propel"), local.join("propel")).unwrap();
        symlink(custom.join("bin/ppl"), local.join("ppl")).unwrap();
        assert_eq!(resolve(&local.join("propel")), custom);
        assert_eq!(resolve(&local.join("ppl")), custom);
        // A `.` or a doubled slash tidied; `..` resolved altogether.
        let dotted = format!("{}/.//custom/bin/propel", d.path().display());
        symlink(&dotted, local.join("dotted")).unwrap();
        assert_eq!(resolve(&local.join("dotted")), custom);
        symlink("../../custom/bin/propel", home.join(".local/up")).unwrap();
        symlink("../up", local.join("up")).unwrap();
        let real = std::fs::canonicalize(&custom).unwrap();
        assert_eq!(resolve(&local.join("up")), real);
        // A loop leads nowhere.
        symlink("loop", local.join("loop")).unwrap();
        assert_eq!(resolve(&local.join("loop")), home.join(".propel"));

        // The default home through a symlinked HOME keeps HOME's spelling.
        let real_home = d.path().join("real-home");
        let exe = installed(&real_home, ".propel", ["propel", "ppl"]);
        let alias = d.path().join("alias-home");
        symlink(&real_home, &alias).unwrap();
        let env = Env::from_pairs([("HOME", alias.as_os_str())]);
        assert_eq!(
            Root::resolve(&env, Os::Linux, Some(&exe)).unwrap().0,
            alias.join(".propel")
        );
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
