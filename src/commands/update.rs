//! `propel update [target] [--check] [--yes]` (spec §3.4).
//!
//! - No target: every installed module, then the engine, then `propel` itself.
//! - A module: its latest release, through install's steps. The engine moves only when the
//!   new version's `engine.min` needs it (keep-if-satisfied: no `assets_hash` churn).
//! - `engine`: the newest engine every installed module accepts (solver.rs `Policy::Newest`),
//!   with a warning that cached snapshots may be rebuilt. A host that isn't set up for the
//!   active engine is set up again (the engine's error remedies point here).
//! - `cli`: `propel` itself (below).
//! - `--check`: what would change, touching nothing.
//!
//! A new engine that fails setup or its checks is rolled back (install.rs): the previous one
//! stays active.
//!
//! **Self-update** replaces `<root>/bin/propel` (and a `ppl` that is a copy, not a link) with
//! the release's binary, verified like every download. On Unix by an atomic rename. On Windows
//! a running `.exe` can't be replaced but can be renamed: `propel.exe` becomes
//! `propel.exe.old`, the new one takes its name, and the next `propel` run removes the `.old`
//! files ([`remove_old_binaries`]). A `propel` installed some other way (no `<root>/bin/propel`)
//! is left to whatever installed it.

use super::Run;
use super::install::{self, Txn};
use crate::cli::UpdateArgs;
use crate::ctx::{Ctx, Os};
use crate::error::{Error, Result};
use crate::fsx;
use crate::manifest;
use crate::solver::{self, Policy};
use crate::state;
use semver::Version;
use serde_json::{Value, json};
use std::path::Path;

/// What `propel update` is asked to update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    All,
    Cli,
    Engine,
    Module(String),
}

pub fn parse_target(t: Option<&str>, state: &state::Installed) -> Result<Target> {
    match t {
        None => Ok(Target::All),
        Some("cli") => Ok(Target::Cli),
        Some("engine") => Ok(Target::Engine),
        Some(name) => {
            let spec = install::parse_spec(name)?;
            if spec.version.is_some() {
                return Err(Error::invalid("`propel update` takes a module's name only")
                    .with_hint(format!("to install a given version: `propel install {name}`")));
            }
            if !state.modules.contains_key(name) {
                return Err(Error::not_found(format!("{} isn't installed", spec.known.title))
                    .with_hint(format!("install it: `propel install {name}`")));
            }
            Ok(Target::Module(name.to_owned()))
        }
    }
}

/// Removes what a Windows self-update renamed aside (`propel.exe.old`, `ppl.exe.old`).
pub fn remove_old_binaries(ctx: &Ctx) {
    if ctx.platform.os != Os::Windows {
        return;
    }
    for n in ["propel.exe.old", "ppl.exe.old"] {
        let _ = std::fs::remove_file(ctx.root.bin().join(n));
    }
}

/// Puts the binary `new` in place of `propel` (and of `ppl` when it is a copy) in `bin`.
pub fn replace_binaries(bin: &Path, new: &Path, os: Os) -> Result<()> {
    let names = match os {
        Os::Windows => ["propel.exe", "ppl.exe"],
        _ => ["propel", "ppl"],
    };
    for (i, n) in names.iter().enumerate() {
        let p = bin.join(n);
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            if i == 0 {
                return Err(Error::internal(format!("{} disappeared", p.display())));
            }
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let io = |e: std::io::Error| Error::io(p.display(), &e);
        if os == Os::Windows {
            let old = bin.join(format!("{n}.old"));
            let _ = std::fs::remove_file(&old);
            std::fs::rename(&p, &old).map_err(io)?;
            std::fs::copy(new, &p).map_err(io)?;
        } else {
            let tmp = bin.join(format!(".{n}.new-{}", fsx::unique_name()));
            std::fs::copy(new, &tmp).map_err(io)?;
            fsx::make_executable(&tmp)?;
            std::fs::rename(&tmp, &p).map_err(io)?;
        }
    }
    Ok(())
}

/// Updates `propel` itself.
pub fn self_update(r: &mut Run, txn: &Txn) -> Result<Value> {
    let ctx = r.ctx;
    let current = Version::parse(&ctx.version).map_err(|e| Error::internal(e.to_string()))?;
    let sp = r.ui.spin("Looking up propel…");
    let m = txn.releases(ctx).cli(None);
    sp.finish();
    let m = m?;
    let latest = Version::parse(&m.version).map_err(|e| Error::internal(e.to_string()))?;
    if latest <= current {
        r.ui.success(&format!("propel {current} is up to date"), None);
        return Ok(json!({ "version": ctx.version, "previous": null, "changed": false }));
    }
    let bin = ctx.root.bin();
    let exe = bin.join(ctx.platform.exe("propel"));
    if !exe.is_file() {
        return Err(Error::unsupported(format!(
            "propel {latest} is out, but this propel wasn't installed by Propel's installer (there is no {})",
            exe.display()
        ))
        .with_hint("update it the way you installed it"));
    }
    let t = manifest::target(&m.targets, &ctx.platform.static_target()?, "propel")?;
    let sp = r.ui.spin(&format!("Downloading propel {latest}…"));
    let staged = (|| {
        let stage = state::staging_dir(&ctx.root)?;
        let file = stage.join(&t.file);
        txn.releases(ctx)
            .fetch(manifest::CLI_REPO, &m.version, t, &file)?;
        Ok::<_, Error>((stage, file))
    })();
    sp.finish();
    let (stage, file) = staged?;
    let replaced = replace_binaries(&bin, &file, ctx.platform.os);
    let _ = fsx::remove_all(&stage);
    replaced?;
    r.ui.success(&format!("propel updated from {current} to {latest}"), None);
    Ok(json!({ "version": m.version, "previous": ctx.version, "changed": true }))
}

/// Moves the engine to the newest release the installed modules accept (or sets the host up
/// again for the active one), committing the state.
pub fn update_engine(r: &mut Run, txn: &mut Txn, yes: bool, explicit: bool) -> Result<install::EngineStep> {
    let ctx = r.ctx;
    if !explicit && txn.state.engine.is_none() && txn.state.modules.is_empty() {
        // Nothing uses a runtime: a bare `propel update` doesn't bring one.
        return Ok(install::EngineStep::default());
    }
    let req = solver::requirement(&install::needs(&txn.state, None, None)?)?;
    let mut step = install::ensure_engine(r, txn, req.as_ref(), Policy::Newest)?;
    if step.overridden.is_some() {
        return Ok(step);
    }
    if let (Some(new), Some(old)) = (&step.installed, &step.before) {
        r.ui.warning(&format!(
            "Propel runtime {} → {new}: cached servers may be rebuilt the first time they start",
            old.active
        ));
    }
    install::activate_engine(r, &mut step, yes)?;
    if step.after != txn.state.engine {
        txn.state.engine = step.after.clone();
        txn.save(ctx)?;
        install::prune_engines(ctx, &txn.state);
    }
    if step.installed.is_none()
        && let Some(a) = &step.after
    {
        r.ui.success(&format!("Propel runtime {} is up to date", a.active), None);
    }
    Ok(step)
}

/// Updates module `name` to its latest release.
fn update_module(r: &mut Run, txn: &mut Txn, name: &str, yes: bool) -> Result<install::ModuleReport> {
    let known =
        manifest::known(name).ok_or_else(|| Error::invalid(format!("{name} is not a Propel module")))?;
    let sp = r.ui.spin(&format!("Looking up {}…", known.title));
    let m = txn.releases(r.ctx).module(known, None);
    sp.finish();
    let m = m?;
    let current = txn
        .state
        .modules
        .get(name)
        .map(|c| c.version.clone())
        .unwrap_or_default();
    let newer = Version::parse(&current).is_ok_and(|c| m.semver() > c);
    if !newer {
        r.ui.success(&format!("{} {current} is up to date", known.title), None);
        return Ok(install::ModuleReport {
            name: name.to_owned(),
            version: current.clone(),
            previous: Some(current),
            unchanged: true,
            engine: install::EngineStep::default(),
        });
    }
    install::install_module(r, txn, &m, Policy::KeepIfSatisfied, yes)
}

/// One line of `--check`.
fn check_row(component: &str, current: Option<&str>, latest: Result<String>) -> Value {
    match latest {
        Ok(l) => {
            let available = match current {
                None => true,
                Some(c) => matches!((Version::parse(&l), Version::parse(c)), (Ok(l), Ok(c)) if l > c),
            };
            json!({ "component": component, "current": current, "latest": l, "available": available })
        }
        Err(e) => {
            json!({ "component": component, "current": current, "latest": null, "available": false, "error": e.message })
        }
    }
}

fn check(r: &mut Run, target: &Target, st: &state::Installed) -> Result<u8> {
    let ctx = r.ctx;
    let http = crate::http::Http::new(&ctx.version);
    let rel = manifest::Releases {
        base: &ctx.releases,
        pubkey: &ctx.pubkey,
        http: &http,
    };
    let sp = r.ui.spin("Checking for updates…");
    let mut rows = Vec::new();
    if matches!(target, Target::All | Target::Module(_)) {
        for name in st.modules.keys() {
            if matches!(target, Target::Module(n) if n != name) {
                continue;
            }
            let latest = manifest::known(name)
                .ok_or_else(|| Error::invalid(format!("{name} is not a Propel module")))
                .and_then(|k| rel.module(k, None))
                .map(|m| m.version);
            rows.push(check_row(
                name,
                st.modules.get(name).map(|m| m.version.as_str()),
                latest,
            ));
        }
    }
    if matches!(target, Target::All | Target::Engine) {
        let active = st.engine.as_ref().map(|e| e.active.as_str());
        let latest = (|| {
            let req = solver::requirement(&install::needs(st, None, None)?)?;
            let m = rel.engine(None)?;
            let fits = solver::Engine {
                version: m.semver(),
                api: m.api,
            }
            .satisfies(req.as_ref());
            // A release the modules can't use isn't an update for them.
            Ok(if fits {
                m.version
            } else {
                active.unwrap_or("").to_owned()
            })
        })();
        rows.push(check_row("engine", active, latest));
    }
    if matches!(target, Target::All | Target::Cli) {
        rows.push(check_row(
            "cli",
            Some(&ctx.version),
            rel.cli(None).map(|m| m.version),
        ));
    }
    sp.finish();
    if r.global.json {
        r.json(&json!({ "schema": "propel.update/v1", "check": true, "updates": rows }));
        return Ok(0);
    }
    r.ui.header(&ctx.version);
    let mut any = false;
    for row in &rows {
        let name = match row["component"].as_str().unwrap_or("") {
            "engine" => "Propel runtime".to_owned(),
            "cli" => "propel".to_owned(),
            n => manifest::title(n),
        };
        let current = row["current"].as_str().unwrap_or("not installed");
        if let Some(e) = row["error"].as_str() {
            r.ui.warning(&format!("{name}: {e}"));
        } else if row["available"] == true {
            any = true;
            r.ui.info(
                &name,
                &format!("{current} → {}", row["latest"].as_str().unwrap_or("")),
            );
        } else {
            r.ui.success(&format!("{name} {current} is up to date"), None);
        }
    }
    if any {
        r.ui.blank();
        r.ui.status("Run 'propel update' to install them");
    }
    r.ui.end_view();
    Ok(0)
}

pub fn run(r: &mut Run, a: &UpdateArgs) -> Result<u8> {
    if a.check {
        let st = state::load(&r.ctx.root)?;
        let target = parse_target(a.target.as_deref(), &st)?;
        return check(r, &target, &st);
    }
    let mut txn = Txn::begin(r.ctx)?;
    let target = parse_target(a.target.as_deref(), &txn.state)?;
    r.ui.header(&r.ctx.version);
    let mut modules = Vec::new();
    let mut engine = None;
    let mut cli = None;
    let names: Vec<String> = match &target {
        Target::All => txn.state.modules.keys().cloned().collect(),
        Target::Module(n) => vec![n.clone()],
        _ => Vec::new(),
    };
    for n in names {
        modules.push(update_module(r, &mut txn, &n, a.yes)?);
    }
    if matches!(target, Target::All | Target::Engine) {
        engine = Some(update_engine(r, &mut txn, a.yes, target == Target::Engine)?);
    }
    if matches!(target, Target::All | Target::Cli) {
        cli = Some(self_update(r, &txn)?);
    }
    if r.global.json {
        r.json(&json!({
            "schema": "propel.update/v1",
            "check": false,
            "modules": modules.iter().map(install::ModuleReport::json).collect::<Vec<_>>(),
            "engine": engine.as_ref().map(install::EngineStep::json),
            "cli": cli,
        }));
    } else {
        r.ui.end_view();
    }
    Ok(0)
}

#[cfg(test)]
mod tests;
