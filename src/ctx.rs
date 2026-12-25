//! The machine `propel` runs on, injected: the platform, its environment, `<root>`, the
//! release server and its trusted key, the system root and who owns it, and the seams tests
//! replace (the process [`Runner`], the [`Prompt`], the module handoff [`Exec`]). `lib.rs::run`
//! takes a `&Ctx`, so every command runs in-process in tests against a temp root, a local HTTP
//! server and a scripted runner, and a module "run" in-process is recorded, never `exec`ed over
//! the test harness.
//!
//! [`Ctx::from_env`] reads the real machine. Debug builds (tests, `cargo run`) also honor
//! `PROPEL_FAKE_*` hooks so the built binary can be driven end to end; release builds ignore
//! them (`cfg!(debug_assertions)`), so no environment variable can change the trusted key or
//! the release server of a shipped `propel`:
//!
//! | hook | replaces |
//! |---|---|
//! | `PROPEL_FAKE_OS` (`linux`, `macos`, `windows`), `PROPEL_FAKE_ARCH` | the platform |
//! | `PROPEL_FAKE_EUID` | the effective uid (Linux provisioning without root) |
//! | `PROPEL_FAKE_RELEASES` | `https://github.com`, the release download base |
//! | `PROPEL_FAKE_PUBKEY` | the compiled-in minisign key (a `minisign.pub` file) |
//! | `PROPEL_FAKE_SYSROOT` | `/`, under which Linux system paths are looked up (and owned by this user, not root: [`Ctx::trusted_system_file`]) |
//! | `PROPEL_FAKE_VERSION` | this build's version (self-update tests) |

use crate::error::{Error, Result};
use crate::paths::Root;
use crate::process::{RealRunner, Runner};
use crate::ui::{Prompt, TtyPrompt};
use std::ffi::{OsStr, OsString};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// The release key's public half (`.github/minisign.pub`), compiled in.
pub const RELEASE_PUBKEY: &str = include_str!("../.github/minisign.pub");
/// Where releases are downloaded from (`<base>/<owner>/<repo>/releases/...`).
pub const RELEASES: &str = "https://github.com";
/// How long a module's `--doctor --json` may take.
pub const MODULE_DOCTOR_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Linux,
    Macos,
    Windows,
}

impl Os {
    pub fn name(self) -> &'static str {
        match self {
            Os::Linux => "linux",
            Os::Macos => "macos",
            Os::Windows => "windows",
        }
    }

    fn parse(s: &str) -> Option<Os> {
        match s {
            "linux" => Some(Os::Linux),
            "macos" => Some(Os::Macos),
            "windows" => Some(Os::Windows),
            _ => None,
        }
    }
}

/// The OS and CPU architecture whose release assets this `propel` downloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Platform {
    pub os: Os,
    /// `x86_64` or `aarch64` (Rust's `std::env::consts::ARCH`).
    pub arch: String,
}

impl Platform {
    /// The platform this binary was built for.
    pub fn current() -> Platform {
        let os = if cfg!(target_os = "macos") {
            Os::Macos
        } else if cfg!(windows) {
            Os::Windows
        } else {
            Os::Linux
        };
        Platform {
            os,
            arch: std::env::consts::ARCH.to_owned(),
        }
    }

    /// `name` as an executable file name here (`name.exe` on Windows).
    pub fn exe(&self, name: &str) -> String {
        match self.os {
            Os::Windows => format!("{name}.exe"),
            _ => name.to_owned(),
        }
    }

    /// The target triple of the static `propel` and `propel-engine` builds for this platform.
    pub fn static_target(&self) -> Result<String> {
        let t = match (self.os, self.arch.as_str()) {
            (Os::Linux, "x86_64") => "x86_64-unknown-linux-musl",
            (Os::Linux, "aarch64") => "aarch64-unknown-linux-musl",
            (Os::Macos, "aarch64") => "aarch64-apple-darwin",
            (Os::Windows, "x86_64") => "x86_64-pc-windows-msvc",
            _ => return Err(self.unsupported()),
        };
        Ok(t.to_owned())
    }

    /// The target triples a module archive may be published for here, preferred first
    /// (modules bundle a glibc runtime on Linux, so `-gnu` before `-musl`).
    pub fn module_targets(&self) -> Result<Vec<String>> {
        Ok(match self.os {
            Os::Linux => vec![format!("{}-unknown-linux-gnu", self.arch), self.static_target()?],
            _ => vec![self.static_target()?],
        })
    }

    fn unsupported(&self) -> Error {
        Error::unsupported(format!(
            "Propel doesn't support {} on {} yet",
            self.os.name(),
            self.arch
        ))
        .with_hint("Propel runs on Linux (x86_64, aarch64), macOS (Apple silicon) and Windows (x86_64)")
    }
}

/// A snapshot of the process environment. Names compare case-insensitively on Windows, as
/// Windows itself does (`Path` is `PATH`).
#[derive(Debug, Clone, Default)]
pub struct Env {
    vars: Vec<(OsString, OsString)>,
}

impl Env {
    pub fn from_process() -> Env {
        Env {
            vars: std::env::vars_os().collect(),
        }
    }

    pub fn from_pairs<K: Into<OsString>, V: Into<OsString>>(pairs: impl IntoIterator<Item = (K, V)>) -> Env {
        Env {
            vars: pairs.into_iter().map(|(k, v)| (k.into(), v.into())).collect(),
        }
    }

    pub fn set(&mut self, key: &str, value: impl Into<OsString>) {
        self.remove(key);
        self.vars.push((key.into(), value.into()));
    }

    pub fn remove(&mut self, key: &str) {
        self.vars.retain(|(k, _)| !same_name(k, key));
    }

    pub fn get(&self, key: &str) -> Option<&OsStr> {
        self.vars
            .iter()
            .rev()
            .find(|(k, _)| same_name(k, key))
            .map(|(_, v)| v.as_os_str())
    }

    /// The value, when set, valid UTF-8 and not empty.
    pub fn str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(OsStr::to_str).filter(|v| !v.is_empty())
    }

    /// The value, when set and not empty.
    pub fn non_empty(&self, key: &str) -> Option<&OsStr> {
        self.get(key).filter(|v| !v.is_empty())
    }

    /// Every variable, in order.
    pub fn iter(&self) -> impl Iterator<Item = (&OsStr, &OsStr)> {
        self.vars.iter().map(|(k, v)| (k.as_os_str(), v.as_os_str()))
    }
}

fn same_name(k: &OsStr, key: &str) -> bool {
    if cfg!(windows) {
        k.to_str().is_some_and(|k| k.eq_ignore_ascii_case(key))
    } else {
        k == key
    }
}

/// What [`Ctx::from_parts`] needs of the real machine besides its environment.
#[derive(Debug, Clone, Default)]
pub struct Probe {
    pub stdout_tty: bool,
    pub stderr_tty: bool,
    pub stdin_tty: bool,
    pub exe: Option<PathBuf>,
    /// The effective uid (Unix).
    pub euid: Option<u32>,
}

impl Probe {
    pub fn real() -> Probe {
        #[cfg(unix)]
        // SAFETY: geteuid has no preconditions and can't fail.
        let euid = Some(unsafe { libc::geteuid() });
        #[cfg(not(unix))]
        let euid = None;
        Probe {
            stdout_tty: std::io::stdout().is_terminal(),
            stderr_tty: std::io::stderr().is_terminal(),
            stdin_tty: std::io::stdin().is_terminal(),
            exe: std::env::current_exe().ok(),
            euid,
        }
    }
}

/// Hands the process over to a module's command (`dispatch::exec`); returns only on failure.
pub type Exec = Box<dyn Fn(&mut Command) -> std::io::Error>;

pub struct Ctx {
    pub platform: Platform,
    pub env: Env,
    pub root: Root,
    /// This `propel` (`PROPEL_BIN` for modules).
    pub exe: Option<PathBuf>,
    pub euid: Option<u32>,
    /// The release download base (`https://github.com`).
    pub releases: String,
    /// The minisign public key manifests must be signed with (a `minisign.pub` file's text).
    pub pubkey: String,
    /// `/`: Linux system paths (`/usr/local/lib/propel/...`, `/etc/systemd/...`) are joined
    /// under it.
    pub sysroot: PathBuf,
    /// Who owns the system paths `propel` trusts to run as root: 0, but this user under a
    /// fake sysroot.
    pub system_uid: u32,
    /// This build's version.
    pub version: String,
    /// Colors on stdout (a terminal, `NO_COLOR` unset or empty).
    pub color: bool,
    /// Colors on stderr.
    pub color_err: bool,
    /// Stderr is a terminal: spinners animate.
    pub tty: bool,
    /// Stdin is a terminal: questions can be asked.
    pub interactive: bool,
    /// Running in CI (`CI` set to anything but `false`/`0`): setup gets `--ci`.
    pub ci: bool,
    pub module_timeout: Duration,
    pub runner: Box<dyn Runner>,
    pub prompt: Box<dyn Prompt>,
    pub exec: Exec,
}

impl std::fmt::Debug for Ctx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ctx")
            .field("platform", &self.platform)
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

impl Ctx {
    /// The real machine.
    pub fn from_env() -> Result<Ctx> {
        Ctx::from_parts(Env::from_process(), Probe::real(), cfg!(debug_assertions))
    }

    /// The machine `env` and `probe` describe; `hooks` honors the `PROPEL_FAKE_*` variables.
    pub fn from_parts(env: Env, probe: Probe, hooks: bool) -> Result<Ctx> {
        let hook = |k: &str| {
            if hooks {
                env.str(k).map(str::to_owned)
            } else {
                None
            }
        };
        let mut platform = Platform::current();
        if let Some(os) = hook("PROPEL_FAKE_OS") {
            platform.os = Os::parse(&os).ok_or_else(|| Error::invalid(format!("PROPEL_FAKE_OS={os}")))?;
        }
        if let Some(arch) = hook("PROPEL_FAKE_ARCH") {
            platform.arch = arch;
        }
        let euid = match hook("PROPEL_FAKE_EUID") {
            Some(u) => Some(
                u.parse()
                    .map_err(|_| Error::invalid(format!("PROPEL_FAKE_EUID={u}")))?,
            ),
            None => probe.euid,
        };
        let pubkey = match hook("PROPEL_FAKE_PUBKEY") {
            Some(p) => std::fs::read_to_string(&p).map_err(|e| Error::io(&p, &e))?,
            None => RELEASE_PUBKEY.to_owned(),
        };
        let sysroot = hook("PROPEL_FAKE_SYSROOT");
        let system_uid = match &sysroot {
            Some(_) => probe.euid.unwrap_or(0),
            None => 0,
        };
        let no_color = env.non_empty("NO_COLOR").is_some();
        let ci = env.str("CI").is_some_and(|v| v != "false" && v != "0");
        Ok(Ctx {
            root: Root::resolve(&env, platform.os, &probe)?,
            platform,
            exe: probe.exe,
            euid,
            releases: hook("PROPEL_FAKE_RELEASES").unwrap_or_else(|| RELEASES.to_owned()),
            pubkey,
            sysroot: sysroot.map_or_else(|| PathBuf::from("/"), PathBuf::from),
            system_uid,
            version: hook("PROPEL_FAKE_VERSION").unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned()),
            color: probe.stdout_tty && !no_color,
            color_err: probe.stderr_tty && !no_color,
            tty: probe.stderr_tty,
            interactive: probe.stdin_tty,
            ci,
            module_timeout: MODULE_DOCTOR_TIMEOUT,
            runner: Box::new(RealRunner),
            prompt: Box::new(TtyPrompt),
            exec: Box::new(crate::dispatch::exec),
            env,
        })
    }

    /// A system path (`/usr/local/lib/propel/propel-engine`) under [`Ctx::sysroot`].
    pub fn system_path(&self, abs: &str) -> PathBuf {
        self.sysroot.join(abs.trim_start_matches('/'))
    }

    /// Whether the system file `path` (from [`Ctx::system_path`]) may be run as root: owned by
    /// root, as is its directory, and neither writable by anyone else
    /// ([`crate::fsx::trusted_root_owned`]).
    pub fn trusted_system_file(&self, path: &Path) -> bool {
        crate::fsx::trusted_root_owned(path, self.system_uid)
    }

    /// Root, by the effective uid (never on Windows or macOS, where it isn't asked).
    pub fn is_root(&self) -> bool {
        self.euid == Some(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> Env {
        Env::from_pairs([("HOME", "/home/u"), ("LOCALAPPDATA", "C:\\Data\\Local")])
    }

    #[test]
    fn platforms_map_to_release_targets() {
        let p = |os, arch: &str| Platform {
            os,
            arch: arch.into(),
        };
        assert_eq!(
            p(Os::Linux, "x86_64").static_target().unwrap(),
            "x86_64-unknown-linux-musl"
        );
        assert_eq!(
            p(Os::Linux, "aarch64").static_target().unwrap(),
            "aarch64-unknown-linux-musl"
        );
        assert_eq!(
            p(Os::Macos, "aarch64").static_target().unwrap(),
            "aarch64-apple-darwin"
        );
        assert_eq!(
            p(Os::Windows, "x86_64").static_target().unwrap(),
            "x86_64-pc-windows-msvc"
        );
        let e = p(Os::Macos, "x86_64").static_target().unwrap_err();
        assert_eq!(e.code, "env_unsupported");
        assert!(e.message.contains("macos on x86_64"));
        assert_eq!(
            p(Os::Linux, "x86_64").module_targets().unwrap(),
            ["x86_64-unknown-linux-gnu", "x86_64-unknown-linux-musl"]
        );
        assert_eq!(
            p(Os::Windows, "x86_64").module_targets().unwrap(),
            ["x86_64-pc-windows-msvc"]
        );
        assert!(p(Os::Linux, "riscv64").module_targets().is_err());
        assert_eq!(p(Os::Windows, "x86_64").exe("propel"), "propel.exe");
        assert_eq!(p(Os::Linux, "x86_64").exe("propel"), "propel");
        let cur = Platform::current();
        assert_eq!(cur.arch, std::env::consts::ARCH);
        assert_eq!(Os::parse(cur.os.name()), Some(cur.os));
        assert_eq!(Os::parse("plan9"), None);
    }

    #[test]
    fn env_lookup() {
        let mut e = Env::from_pairs([("A", "1"), ("EMPTY", "")]);
        assert_eq!(e.str("A"), Some("1"));
        assert_eq!(e.str("EMPTY"), None);
        assert!(e.get("EMPTY").is_some());
        assert!(e.non_empty("EMPTY").is_none());
        e.set("A", "2");
        assert_eq!(e.str("A"), Some("2"));
        e.remove("A");
        assert_eq!(e.get("A"), None);
        assert_eq!(e.iter().count(), 1);
        assert_eq!(same_name(OsStr::new("Path"), "PATH"), cfg!(windows));
        assert!(Env::from_process().iter().count() > 0);
    }

    #[test]
    fn hooks_apply_only_when_enabled() {
        let d = tempfile::tempdir().unwrap();
        let key = d.path().join("k.pub");
        std::fs::write(&key, "untrusted comment: test\nRWQ\n").unwrap();
        let mut e = env();
        e.set("PROPEL_HOME", d.path());
        e.set("PROPEL_FAKE_OS", "windows");
        e.set("PROPEL_FAKE_ARCH", "x86_64");
        e.set("PROPEL_FAKE_EUID", "0");
        e.set("PROPEL_FAKE_RELEASES", "http://127.0.0.1:1");
        e.set("PROPEL_FAKE_PUBKEY", &key);
        e.set("PROPEL_FAKE_SYSROOT", d.path());
        e.set("PROPEL_FAKE_VERSION", "9.9.9");
        e.set("CI", "true");
        let probe = Probe {
            stdout_tty: true,
            stderr_tty: true,
            stdin_tty: true,
            exe: Some("/x/propel".into()),
            euid: Some(1000),
        };
        let c = Ctx::from_parts(e.clone(), probe.clone(), true).unwrap();
        assert_eq!(c.platform.os, Os::Windows);
        assert!(c.is_root());
        assert_eq!(c.releases, "http://127.0.0.1:1");
        assert_eq!(c.system_uid, 1000, "a fake sysroot is the user's own");
        assert!(c.pubkey.starts_with("untrusted comment: test"));
        assert_eq!(c.version, "9.9.9");
        assert_eq!(
            c.system_path("/usr/local/lib/x"),
            d.path().join("usr/local/lib/x")
        );
        assert!(c.color && c.color_err && c.tty && c.interactive && c.ci);
        assert!(format!("{c:?}").contains("Ctx"));

        let c = Ctx::from_parts(e.clone(), probe.clone(), false).unwrap();
        assert_eq!(c.platform, Platform::current());
        assert!(!c.is_root());
        assert_eq!(c.releases, RELEASES);
        assert_eq!(c.pubkey, RELEASE_PUBKEY);
        assert_eq!(c.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(c.sysroot, PathBuf::from("/"));
        assert_eq!(c.system_uid, 0);

        e.set("NO_COLOR", "1");
        e.set("CI", "false");
        let c = Ctx::from_parts(e.clone(), probe.clone(), false).unwrap();
        assert!(!c.color && !c.color_err && !c.ci);

        // Each stream for itself: `propel … > file` still shows progress and colours on the terminal.
        e.set("NO_COLOR", "");
        let piped = Probe {
            stdout_tty: false,
            ..probe.clone()
        };
        let c = Ctx::from_parts(e.clone(), piped, false).unwrap();
        assert_eq!((c.color, c.color_err, c.tty), (false, true, true));

        for (k, v) in [("PROPEL_FAKE_OS", "plan9"), ("PROPEL_FAKE_EUID", "root")] {
            let mut bad = e.clone();
            bad.set(k, v);
            assert_eq!(
                Ctx::from_parts(bad, probe.clone(), true).unwrap_err().code,
                "invalid_argument"
            );
        }
        let mut bad = e.clone();
        bad.set("PROPEL_FAKE_PUBKEY", d.path().join("missing"));
        assert!(Ctx::from_parts(bad, probe, true).is_err());
    }
}
