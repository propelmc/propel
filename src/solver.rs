//! The single-engine compatibility solver (spec §4.3). One engine serves every module on a
//! machine, so the modules together decide which engine versions fit:
//!
//! 1. [`requirement`]: every module must speak the same API major `A`
//!    (else [`Conflict`], naming both modules); the lowest engine version is the highest
//!    `engine.min` among them.
//! 2. [`plan`] with [`Policy::KeepIfSatisfied`] (`propel install`, `propel update <module>`):
//!    an active engine of API `A` at or above the minimum stays, so a module install never
//!    churns `assets_hash` (and with it every cached snapshot). Otherwise the latest engine
//!    release is fetched; it must speak `A` and meet the minimum, or the install is refused.
//! 3. [`plan`] with [`Policy::Newest`] (bare `propel update`, `propel update runtime`): the latest
//!    release, when it is newer and still fits.
//! 4. [`rollback`]: after a failed activation the previous engine becomes active again.
//!
//! Modules still check `api` and `features` at run time (`connect`): a `PROPEL_ENGINE` build or
//! a gVisor host can differ from what the manifests promise.

use crate::error::{Error, Result};
use crate::state::EngineState;
use semver::Version;

/// What module `module` needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need {
    pub module: String,
    pub api: u32,
    pub min: Version,
}

/// What the modules together need: API `api`, version at least `min` (set by module `by`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement {
    pub api: u32,
    pub min: Version,
    pub by: String,
}

/// An engine: installed and active, or a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Engine {
    pub version: Version,
    pub api: u32,
}

impl Engine {
    pub fn satisfies(&self, req: Option<&Requirement>) -> bool {
        req.is_none_or(|r| self.api == r.api && self.version >= r.min)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    KeepIfSatisfied,
    Newest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// The active engine stays.
    Keep,
    /// This release becomes the active engine.
    Install(Engine),
}

/// `a` and `b` need different APIs: the one on the older API is updated first.
fn conflict(a: &Need, b: &Need) -> Error {
    let older = if a.api <= b.api { a } else { b };
    Error::invalid(format!(
        "{} needs Propel runtime API {}, but {} needs API {}: they can't be installed together",
        crate::manifest::title(&a.module),
        a.api,
        crate::manifest::title(&b.module),
        b.api
    ))
    .with_hint(format!(
        "Run 'propel update {}' first, then this again",
        older.module
    ))
}

/// The requirement of `needs` together; `None` without modules.
pub fn requirement(needs: &[Need]) -> Result<Option<Requirement>> {
    let Some(first) = needs.first() else {
        return Ok(None);
    };
    if let Some(other) = needs.iter().find(|n| n.api != first.api) {
        return Err(conflict(first, other));
    }
    let top = needs.iter().max_by(|a, b| a.min.cmp(&b.min)).unwrap_or(first);
    Ok(Some(Requirement {
        api: first.api,
        min: top.min.clone(),
        by: top.module.clone(),
    }))
}

fn unsatisfiable(req: &Requirement, latest: &Engine) -> Error {
    let who = crate::manifest::title(&req.by);
    if latest.api != req.api {
        Error::invalid(format!(
            "{who} needs Propel runtime API {}, and the newest runtime ({}) speaks API {}",
            req.api, latest.version, latest.api
        ))
        .with_hint(format!("Run 'propel update {}' to update {who}", req.by))
    } else {
        Error::not_found(format!(
            "{who} needs Propel runtime {} or newer, and the newest released is {}",
            req.min, latest.version
        ))
        .with_hint("Try again once that runtime is released")
    }
}

/// What to do with the engine, given the modules' requirement, the active engine and the
/// latest release (fetched only when needed).
pub fn plan(
    req: Option<&Requirement>,
    active: Option<&Engine>,
    policy: Policy,
    latest: &mut dyn FnMut() -> Result<Engine>,
) -> Result<Plan> {
    let fits = active.filter(|a| a.satisfies(req));
    if policy == Policy::KeepIfSatisfied && fits.is_some() {
        return Ok(Plan::Keep);
    }
    let l = latest()?;
    if !l.satisfies(req) {
        return match (policy, fits) {
            // The active engine still fits: the newest just can't replace it yet.
            (Policy::Newest, Some(_)) => Ok(Plan::Keep),
            _ => Err(unsatisfiable(
                req.expect("only a requirement can be unsatisfied"),
                &l,
            )),
        };
    }
    match fits {
        Some(a) if a.version >= l.version => Ok(Plan::Keep),
        _ => Ok(Plan::Install(l)),
    }
}

/// The engine state with `previous` active again; `None` when there is none to go back to.
pub fn rollback(s: &EngineState, previous_api: u32) -> Option<EngineState> {
    let prev = s.previous.clone()?;
    Some(EngineState {
        active: prev,
        previous: None,
        api: previous_api,
        linux_system_installed: s.linux_system_installed,
        provisioned: None,
        extra: s.extra.clone(),
    })
}

/// The engine state once `version` (API `api`) is active: the old active becomes `previous`
/// (at most one kept).
pub fn activate(s: Option<&EngineState>, version: &str, api: u32) -> EngineState {
    match s {
        None => EngineState::new(version, api),
        Some(s) if s.active == version => EngineState { api, ..s.clone() },
        Some(s) => EngineState {
            active: version.to_owned(),
            previous: Some(s.active.clone()),
            api,
            linux_system_installed: s.linux_system_installed,
            provisioned: s.provisioned.clone(),
            extra: s.extra.clone(),
        },
    }
}

/// Which of the engine directories `dirs` to delete: all but the active and previous.
pub fn prune<'a>(dirs: &'a [String], s: Option<&EngineState>) -> Vec<&'a str> {
    dirs.iter()
        .map(String::as_str)
        .filter(|d| s.is_none_or(|s| *d != s.active && Some(*d) != s.previous.as_deref()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    fn need(m: &str, api: u32, min: &str) -> Need {
        Need {
            module: m.into(),
            api,
            min: v(min),
        }
    }

    fn eng(ver: &str, api: u32) -> Engine {
        Engine { version: v(ver), api }
    }

    fn never() -> impl FnMut() -> Result<Engine> {
        || panic!("the latest release was fetched")
    }

    #[test]
    fn requirement_of_nothing_is_none() {
        assert_eq!(requirement(&[]).unwrap(), None);
    }

    #[test]
    fn shared_compatible_engine_takes_the_highest_minimum() {
        let r = requirement(&[
            need("dev", 1, "0.2.0"),
            need("host", 1, "0.3.1"),
            need("x", 1, "0.2.5"),
        ])
        .unwrap()
        .unwrap();
        assert_eq!(
            r,
            Requirement {
                api: 1,
                min: v("0.3.1"),
                by: "host".into()
            }
        );
    }

    #[test]
    fn api_conflict_names_both_modules() {
        let e = requirement(&[need("dev", 1, "0.2.0"), need("host", 2, "1.0.0")]).unwrap_err();
        assert_eq!(e.code, "invalid_argument");
        assert!(
            e.message.contains("Propel Dev needs Propel runtime API 1"),
            "{}",
            e.message
        );
        assert!(e.message.contains("Propel Host needs API 2"), "{}", e.message);
        // The module on the older API is the one to update.
        assert_eq!(
            e.hint.as_deref(),
            Some("Run 'propel update dev' first, then this again")
        );
        let e = requirement(&[need("host", 2, "1.0.0"), need("dev", 1, "0.2.0")]).unwrap_err();
        assert_eq!(
            e.hint.as_deref(),
            Some("Run 'propel update dev' first, then this again")
        );
    }

    #[test]
    fn fresh_install_takes_the_latest() {
        let r = requirement(&[need("dev", 1, "0.2.0")]).unwrap();
        let p = plan(r.as_ref(), None, Policy::KeepIfSatisfied, &mut || {
            Ok(eng("0.2.3", 1))
        })
        .unwrap();
        assert_eq!(p, Plan::Install(eng("0.2.3", 1)));
        // No modules at all (update runtime on a bare install).
        let p = plan(None, None, Policy::Newest, &mut || Ok(eng("0.2.3", 1))).unwrap();
        assert_eq!(p, Plan::Install(eng("0.2.3", 1)));
    }

    #[test]
    fn keep_if_satisfied_never_fetches() {
        let r = requirement(&[need("dev", 1, "0.2.0")]).unwrap();
        let a = eng("0.2.0", 1);
        assert_eq!(
            plan(r.as_ref(), Some(&a), Policy::KeepIfSatisfied, &mut never()).unwrap(),
            Plan::Keep
        );
        assert_eq!(
            plan(None, Some(&a), Policy::KeepIfSatisfied, &mut never()).unwrap(),
            Plan::Keep
        );
    }

    #[test]
    fn required_upgrade() {
        let r = requirement(&[need("dev", 1, "0.3.0")]).unwrap();
        let a = eng("0.2.0", 1);
        let p = plan(r.as_ref(), Some(&a), Policy::KeepIfSatisfied, &mut || {
            Ok(eng("0.3.2", 1))
        })
        .unwrap();
        assert_eq!(p, Plan::Install(eng("0.3.2", 1)));
        // The active one speaks another API: replaced too.
        let a = eng("0.9.0", 0);
        let p = plan(r.as_ref(), Some(&a), Policy::KeepIfSatisfied, &mut || {
            Ok(eng("0.3.2", 1))
        })
        .unwrap();
        assert_eq!(p, Plan::Install(eng("0.3.2", 1)));
    }

    #[test]
    fn unsatisfied_minimum_is_refused() {
        let r = requirement(&[need("dev", 1, "0.5.0")]).unwrap();
        let e = plan(r.as_ref(), None, Policy::KeepIfSatisfied, &mut || {
            Ok(eng("0.4.0", 1))
        })
        .unwrap_err();
        assert_eq!(e.code, "not_found");
        assert!(
            e.message
                .contains("Propel Dev needs Propel runtime 0.5.0 or newer"),
            "{}",
            e.message
        );
        assert!(e.message.contains("0.4.0"));
        let a = eng("0.2.0", 1);
        assert!(plan(r.as_ref(), Some(&a), Policy::Newest, &mut || Ok(eng("0.4.0", 1))).is_err());
    }

    #[test]
    fn latest_of_another_api_is_refused() {
        let r = requirement(&[need("dev", 1, "0.2.0")]).unwrap();
        let e = plan(r.as_ref(), None, Policy::KeepIfSatisfied, &mut || {
            Ok(eng("1.0.0", 2))
        })
        .unwrap_err();
        assert!(e.message.contains("speaks API 2"), "{}", e.message);
        assert!(e.hint.unwrap().contains("propel update dev"));
    }

    #[test]
    fn newest_upgrades_when_newer_and_compatible() {
        let r = requirement(&[need("dev", 1, "0.2.0")]).unwrap();
        let a = eng("0.2.0", 1);
        let p = plan(r.as_ref(), Some(&a), Policy::Newest, &mut || Ok(eng("0.2.1", 1))).unwrap();
        assert_eq!(p, Plan::Install(eng("0.2.1", 1)));
        // Already the newest, or newer than the release (a downgrade is never planned).
        assert_eq!(
            plan(r.as_ref(), Some(&a), Policy::Newest, &mut || Ok(eng("0.2.0", 1))).unwrap(),
            Plan::Keep
        );
        let ahead = eng("0.3.0", 1);
        assert_eq!(
            plan(r.as_ref(), Some(&ahead), Policy::Newest, &mut || Ok(eng(
                "0.2.9", 1
            )))
            .unwrap(),
            Plan::Keep
        );
        // A newest release of another API leaves a fitting active engine alone.
        assert_eq!(
            plan(r.as_ref(), Some(&a), Policy::Newest, &mut || Ok(eng("1.0.0", 2))).unwrap(),
            Plan::Keep
        );
    }

    #[test]
    fn fetch_failures_propagate() {
        let e = plan(None, None, Policy::KeepIfSatisfied, &mut || {
            Err(Error::download("u", "offline"))
        })
        .unwrap_err();
        assert_eq!(e.code, "download_failed");
    }

    #[test]
    fn rollback_restores_previous() {
        let mut s = EngineState::new("0.3.0", 1);
        assert_eq!(rollback(&s, 1), None);
        s.previous = Some("0.2.0".into());
        s.provisioned = Some("0.3.0".into());
        s.linux_system_installed = true;
        let r = rollback(&s, 1).unwrap();
        assert_eq!(
            (r.active.as_str(), r.previous, r.provisioned),
            ("0.2.0", None, None)
        );
        assert!(r.linux_system_installed);
    }

    #[test]
    fn activation_keeps_one_previous() {
        let a = activate(None, "0.2.0", 1);
        assert_eq!((a.active.as_str(), a.previous.as_deref()), ("0.2.0", None));
        let mut a2 = activate(Some(&a), "0.3.0", 1);
        assert_eq!(
            (a2.active.as_str(), a2.previous.as_deref()),
            ("0.3.0", Some("0.2.0"))
        );
        a2.provisioned = Some("0.3.0".into());
        let a3 = activate(Some(&a2), "0.4.0", 1);
        assert_eq!(
            (a3.active.as_str(), a3.previous.as_deref()),
            ("0.4.0", Some("0.3.0"))
        );
        assert_eq!(a3.provisioned.as_deref(), Some("0.3.0"));
        let same = activate(Some(&a3), "0.4.0", 1);
        assert_eq!(same, a3);
    }

    #[test]
    fn pruning_keeps_active_and_previous() {
        let dirs: Vec<String> = ["0.1.0", "0.2.0", "0.3.0", "junk"].map(String::from).to_vec();
        let mut s = EngineState::new("0.3.0", 1);
        s.previous = Some("0.2.0".into());
        assert_eq!(prune(&dirs, Some(&s)), ["0.1.0", "junk"]);
        s.previous = None;
        assert_eq!(prune(&dirs, Some(&s)), ["0.1.0", "0.2.0", "junk"]);
        assert_eq!(prune(&dirs, None).len(), 4);
    }
}
