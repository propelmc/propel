//! `<root>/installed.json` (spec §3.2): what is installed. Schema version 1:
//!
//! ```json
//! {"schema_version": 1, "cli": {"version": "0.1.0"},
//!  "engine": {"active": "0.2.0", "previous": null, "api": 1, "linux_system_installed": true},
//!  "modules": {"dev": {"version": "0.1.0", "summary": "...", "entry": "bin/propel-dev",
//!              "doctor": true, "engine": {"api": 1, "min": "0.2.0"},
//!              "installed_at": "2026-12-17T15:00:00Z"}}}
//! ```
//!
//! `engine.provisioned` (additive) is the engine version host setup last succeeded with.
//!
//! - **Forward-compatible:** fields this build doesn't know are kept (`extra`) and written back.
//!   A `schema_version` above 1 is refused (a newer `propel` wrote it): never rewritten.
//! - **Atomic:** written through a temp file in `<root>`, fsync, rename ([`crate::fsx::write_atomic`]).
//! - **Corruption** fails cleanly, naming the file, with a repair hint ([`load`]). That
//!   includes a name or version that would be joined into a path but isn't one `propel`
//!   writes ([`check`]): a module key that isn't a module name (or is reserved: `engine`,
//!   `run`, a built-in), a version that isn't semver, an entry that isn't a plain relative path. A hand-edited state can't
//!   make `install` or `uninstall` remove, or `propel` run, anything outside `<root>`.
//! - [`clean_staging`] removes `<root>/staging/` leftovers of an interrupted command (called
//!   under the root lock).

use crate::error::{Error, Result};
use crate::fsx;
use crate::paths::Root;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Installed {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli: Option<CliState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<EngineState>,
    #[serde(default)]
    pub modules: BTreeMap<String, ModuleState>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Installed {
    fn default() -> Installed {
        Installed {
            schema_version: SCHEMA_VERSION,
            cli: None,
            engine: None,
            modules: BTreeMap::new(),
            extra: Map::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CliState {
    pub version: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineState {
    pub active: String,
    pub previous: Option<String>,
    pub api: u32,
    #[serde(default)]
    pub linux_system_installed: bool,
    /// The engine version whose host setup last succeeded (`None`: never).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provisioned: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl EngineState {
    pub fn new(active: &str, api: u32) -> EngineState {
        EngineState {
            active: active.to_owned(),
            previous: None,
            api,
            linux_system_installed: false,
            provisioned: None,
            extra: Map::new(),
        }
    }
}

/// What a module needs of the engine: its API major and lowest version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineReq {
    pub api: u32,
    pub min: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModuleState {
    pub version: String,
    #[serde(default)]
    pub summary: String,
    pub entry: String,
    #[serde(default)]
    pub doctor: bool,
    pub engine: EngineReq,
    #[serde(default)]
    pub installed_at: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// The state under `root`: empty when there is none yet.
pub fn load(root: &Root) -> Result<Installed> {
    let path = root.installed_json();
    let bytes = match std::fs::read(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Installed::default()),
        Err(e) => return Err(Error::io(path.display(), &e)),
        Ok(b) => b,
    };
    let corrupt = |why: String| {
        Error::internal(format!("{} is corrupt: {why}", path.display())).with_hint(format!(
            "Run 'propel doctor'; to start over, remove {} and install your modules again",
            path.display()
        ))
    };
    let v: Value = serde_json::from_slice(&bytes).map_err(|e| corrupt(e.to_string()))?;
    match v.get("schema_version").and_then(Value::as_u64) {
        Some(n) if n > u64::from(SCHEMA_VERSION) => {
            return Err(Error::unsupported(format!(
                "{} was written by a newer propel (schema version {n})",
                path.display()
            ))
            .with_hint("Update propel: run the installer again (https://github.com/propelmc/propel)"));
        }
        _ => {}
    }
    let state: Installed = serde_json::from_value(v).map_err(|e| corrupt(e.to_string()))?;
    check(&state).map_err(|e| corrupt(e.message))?;
    Ok(state)
}

/// Every name and version in `state` that becomes a path is one `propel` could have written.
pub fn check(state: &Installed) -> Result<()> {
    use crate::paths::{valid_module_name, validate_entry, validate_version};
    if let Some(e) = &state.engine {
        let versions = [Some(&e.active), e.previous.as_ref(), e.provisioned.as_ref()];
        for v in versions.into_iter().flatten() {
            validate_version(v)?;
        }
    }
    for (name, m) in &state.modules {
        if !valid_module_name(name) || crate::dispatch::reserved(name) {
            return Err(Error::invalid(format!("{name:?} is not a module name")));
        }
        validate_version(&m.version)?;
        validate_version(&m.engine.min)?;
        validate_entry(&m.entry)?;
    }
    Ok(())
}

/// Writes `state` under `root` atomically, recording this build as the front door's version.
pub fn save(root: &Root, state: &Installed, cli_version: &str) -> Result<()> {
    let mut state = state.clone();
    match &mut state.cli {
        Some(c) => c.version = cli_version.to_owned(),
        None => {
            state.cli = Some(CliState {
                version: cli_version.to_owned(),
                extra: Map::new(),
            })
        }
    }
    let mut bytes = serde_json::to_vec_pretty(&state).map_err(|e| Error::internal(e.to_string()))?;
    bytes.push(b'\n');
    fsx::write_atomic(&root.installed_json(), &bytes)
}

/// Removes what an interrupted command left in `<root>/staging/`.
pub fn clean_staging(root: &Root) -> Result<()> {
    fsx::remove_all(&root.staging())
}

/// A fresh staging directory, `<root>/staging/<unique>/`.
pub fn staging_dir(root: &Root) -> Result<std::path::PathBuf> {
    let d = root.staging().join(fsx::unique_name());
    std::fs::create_dir_all(&d).map_err(|e| Error::io(d.display(), &e))?;
    Ok(d)
}

/// `t` (seconds since the Unix epoch) as RFC 3339 UTC (`2026-12-17T15:00:00Z`).
pub fn rfc3339(t: u64) -> String {
    let days = (t / 86_400) as i64;
    let secs = t % 86_400;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

/// The seconds since the Unix epoch at `t`, an RFC 3339 time in UTC (fractions of a second don't count).
pub fn parse_rfc3339(t: &str) -> Option<u64> {
    let t = t.strip_suffix('Z')?;
    let (date, time) = t.split_once('T')?;
    let numbers = |s: &str, by| -> Option<Vec<i64>> { s.split(by).map(|n| n.parse().ok()).collect() };
    let [y, m, d] = numbers(date, '-')?[..] else {
        return None;
    };
    let [hour, min, sec] = numbers(time.split('.').next()?, ':')?[..] else {
        return None;
    };
    // The inverse of the above: days_from_civil.
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    u64::try_from(days * 86_400 + hour * 3600 + min * 60 + sec).ok()
}

/// Now, in seconds since the Unix epoch.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Now, as [`rfc3339`].
pub fn now_rfc3339() -> String {
    rfc3339(now())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = r#"{
  "schema_version": 1,
  "cli": {"version": "0.1.0"},
  "engine": {"active": "0.2.0", "previous": null, "api": 1, "linux_system_installed": true},
  "modules": {
    "dev": {
      "version": "0.1.0",
      "summary": "Live development for Minecraft plugins",
      "entry": "bin/propel-dev",
      "doctor": true,
      "engine": {"api": 1, "min": "0.2.0"},
      "installed_at": "2026-12-17T15:00:00Z"
    }
  }
}"#;

    fn root() -> (tempfile::TempDir, Root) {
        let d = tempfile::tempdir().unwrap();
        let r = Root::new(d.path());
        (d, r)
    }

    #[test]
    fn missing_state_is_empty() {
        let (_d, r) = root();
        let s = load(&r).unwrap();
        assert_eq!(s, Installed::default());
        assert_eq!(s.schema_version, 1);
    }

    #[test]
    fn reads_the_spec_example() {
        let (_d, r) = root();
        std::fs::write(r.installed_json(), SPEC).unwrap();
        let s = load(&r).unwrap();
        let e = s.engine.as_ref().unwrap();
        assert_eq!(
            (e.active.as_str(), e.previous.as_deref(), e.api),
            ("0.2.0", None, 1)
        );
        assert!(e.linux_system_installed);
        let m = &s.modules["dev"];
        assert_eq!(m.entry, "bin/propel-dev");
        assert!(m.doctor);
        assert_eq!(m.engine.min, "0.2.0");
    }

    #[test]
    fn unknown_fields_round_trip() {
        let (_d, r) = root();
        let text = SPEC
            .replace(
                r#""schema_version": 1,"#,
                r#""schema_version": 1, "future": {"x": 1},"#,
            )
            .replace(r#""api": 1, "linux"#, r#""api": 1, "channel": "beta", "linux"#)
            .replace(r#""doctor": true,"#, r#""doctor": true, "tags": ["a"],"#);
        std::fs::write(r.installed_json(), text).unwrap();
        let s = load(&r).unwrap();
        save(&r, &s, "0.3.0").unwrap();
        let v: Value = serde_json::from_slice(&std::fs::read(r.installed_json()).unwrap()).unwrap();
        assert_eq!(v["future"]["x"], 1);
        assert_eq!(v["engine"]["channel"], "beta");
        assert_eq!(v["engine"]["previous"], Value::Null);
        assert_eq!(v["modules"]["dev"]["tags"][0], "a");
        assert_eq!(v["cli"]["version"], "0.3.0");
        assert!(v["engine"].get("provisioned").is_none());
    }

    #[test]
    fn save_creates_the_cli_entry() {
        let (_d, r) = root();
        let s = Installed {
            engine: Some(EngineState::new("0.2.0", 1)),
            ..Default::default()
        };
        save(&r, &s, "0.1.0").unwrap();
        let back = load(&r).unwrap();
        assert_eq!(back.cli.unwrap().version, "0.1.0");
        assert_eq!(back.engine.unwrap().active, "0.2.0");
    }

    #[test]
    fn corrupt_state_fails_with_a_hint() {
        let (_d, r) = root();
        std::fs::write(r.installed_json(), "{not json").unwrap();
        let e = load(&r).unwrap_err();
        assert_eq!(e.code, "internal");
        assert!(e.message.contains("is corrupt"));
        assert!(e.hint.unwrap().contains("propel doctor"));
        std::fs::write(r.installed_json(), r#"{"schema_version": 1, "modules": 5}"#).unwrap();
        assert!(load(&r).unwrap_err().message.contains("is corrupt"));
    }

    #[test]
    fn paths_in_the_state_are_checked() {
        let (_d, r) = root();
        for (from, to, why) in [
            (r#""dev": {"#, r#""..": {"#, "not a module name"),
            (r#""dev": {"#, r#""engine": {"#, "not a module name"),
            (r#""dev": {"#, r#""run": {"#, "not a module name"),
            (r#""dev": {"#, r#""help": {"#, "not a module name"),
            (
                r#""version": "0.1.0","#,
                r#""version": "../../..","#,
                "not a version",
            ),
            (r#""version": "0.1.0","#, r#""version": "/","#, "not a version"),
            (r#""active": "0.2.0""#, r#""active": "../x""#, "not a version"),
            (r#""previous": null"#, r#""previous": "/tmp""#, "not a version"),
            (
                r#""previous": null"#,
                r#""previous": null, "provisioned": "x""#,
                "not a version",
            ),
            (r#""min": "0.2.0""#, r#""min": "soon""#, "not a version"),
            (
                r#""entry": "bin/propel-dev""#,
                r#""entry": "../../bin/sh""#,
                "leaves its directory",
            ),
        ] {
            assert!(SPEC.contains(from), "{from}");
            std::fs::write(r.installed_json(), SPEC.replacen(from, to, 1)).unwrap();
            let e = load(&r).unwrap_err();
            assert_eq!(e.code, "internal", "{to}");
            assert!(e.message.contains("is corrupt"), "{to}: {}", e.message);
            assert!(e.message.contains(why), "{to}: {}", e.message);
        }
    }

    #[test]
    fn newer_schema_is_refused() {
        let (_d, r) = root();
        std::fs::write(r.installed_json(), r#"{"schema_version": 2, "modules": {}}"#).unwrap();
        let e = load(&r).unwrap_err();
        assert_eq!(e.code, "env_unsupported");
        assert!(e.message.contains("newer propel"));
        assert_eq!(
            e.hint.as_deref(),
            Some("Update propel: run the installer again (https://github.com/propelmc/propel)")
        );
    }

    #[test]
    fn unreadable_state() {
        let (_d, r) = root();
        std::fs::create_dir_all(r.installed_json()).unwrap();
        assert_eq!(load(&r).unwrap_err().code, "internal");
    }

    #[test]
    fn staging_is_cleaned() {
        let (_d, r) = root();
        let s = staging_dir(&r).unwrap();
        std::fs::write(s.join("partial"), b"x").unwrap();
        assert!(s.starts_with(r.staging()));
        clean_staging(&r).unwrap();
        assert!(!r.staging().exists());
        clean_staging(&r).unwrap();
    }

    #[test]
    fn timestamps() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(1_797_519_600), "2026-12-17T15:00:00Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(4_107_542_399), "2100-02-28T23:59:59Z");
        for t in [0, 951_782_400, 1_797_519_600, 4_107_542_399] {
            assert_eq!(parse_rfc3339(&rfc3339(t)), Some(t));
        }
        assert_eq!(parse_rfc3339("1970-01-01T00:00:09.25Z"), Some(9));
        for bad in [
            "",
            "1970-01-01",
            "1970-01T00:00:00Z",
            "1970-01-01T00:00Z",
            "1970-01-01T00:00:00+02:00",
        ] {
            assert_eq!(parse_rfc3339(bad), None, "{bad}");
        }
        assert_eq!(now_rfc3339().len(), 20);
    }
}
