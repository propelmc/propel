//! `propel uninstall <module> [--all] [--force] [--yes]` (spec §3.4).
//!
//! Removing a module deletes `<root>/modules/<name>/` and its `installed.json` entry; projects
//! (`propel.toml`, `.propel/`) are never touched. When no module remains (or with `--all`),
//! `propel` asks (unless `--yes`) whether to remove the runtime and its cached snapshots too:
//! then `<engine> uninstall --purge [--force] --json` runs (on Linux through `sudo` unless root,
//! with the root-owned system copy of the engine when there is one) and `<root>/engine/` goes.
//! `--all` also removes `<root>/bin/` and `installed.json` (on Windows the running
//! `propel.exe` can't be deleted: it is left, and said so).
//!
//! Without a terminal and without `--yes`, a last module's runtime stays (and the output says
//! how to remove it); `--all` refuses before removing anything.

use super::Run;
use super::install::{SYSTEM_ENGINES, Txn};
use crate::cli::UninstallArgs;
use crate::ctx::Os;
use crate::dispatch::{EngineSource, resolve_engine};
use crate::engine::Engine;
use crate::error::{Error, Result};
use crate::fsx;
use crate::manifest;
use serde_json::{Value, json};
use std::path::PathBuf;

/// Removes the runtime: the engine's own uninstall, then `<root>/engine/`.
fn remove_runtime(r: &mut Run, txn: &mut Txn, force: bool) -> Result<Option<Value>> {
    let ctx = r.ctx;
    let Some(bin) = resolve_engine(ctx, Some(&txn.state)) else {
        r.ui.status("No Propel runtime to remove");
        return Ok(None);
    };
    let linux = ctx.platform.os == Os::Linux;
    let sudo = linux && !ctx.is_root();
    // Root runs a root-owned binary when there is one (never one a user could replace).
    let system: Option<PathBuf> = SYSTEM_ENGINES
        .iter()
        .map(|p| ctx.system_path(p))
        .find(|p| p.is_file());
    let exe = match (sudo || ctx.is_root(), system, bin.source) {
        (true, Some(s), EngineSource::Managed | EngineSource::Path) => s,
        _ => bin.path.clone(),
    };
    let report = if bin.source == EngineSource::Managed && !exe.is_file() {
        // The managed engine is already gone: nothing can uninstall what it set up.
        r.ui.warning("The Propel runtime's files are missing; removing what is left of it");
        Value::Null
    } else {
        let sp = r.ui.spin("Removing the Propel runtime and its cached snapshots…");
        let res = Engine::new(ctx, &exe)
            .sudo(sudo)
            .host(r.global.host.as_deref())
            .verbose(r.global.verbose > 0)
            .uninstall(force, &mut |l| sp.substatus(l));
        sp.finish();
        res.map_err(|e| match e.code.as_str() {
            crate::error::code::IN_USE => Error::new(&e.code, "Propel servers are still running")
                .with_hint("stop them first, or run this again with --force to stop them")
                .with_details(*e.details),
            crate::error::code::DAEMON_UNREACHABLE => Error::new(
                &e.code,
                "The Propel runtime doesn't answer, so it can't tell whether servers are running",
            )
            .with_hint("run this again with --force to remove it anyway")
            .with_details(*e.details),
            _ => e,
        })?
    };
    txn.state.engine = None;
    fsx::remove_all(&ctx.root.engines())?;
    txn.save(ctx)?;
    r.ui.success("Removed the Propel runtime and its cached snapshots", None);
    Ok(Some(report))
}

pub fn run(r: &mut Run, a: &UninstallArgs) -> Result<u8> {
    let ctx = r.ctx;
    let mut txn = Txn::begin(ctx)?;
    let targets: Vec<String> = if a.all {
        txn.state.modules.keys().cloned().collect()
    } else {
        let name = a.module.clone().unwrap_or_default();
        if !txn.state.modules.contains_key(&name) {
            return Err(
                Error::not_found(format!("{} isn't installed", manifest::title(&name)))
                    .with_hint("see what is: `propel version`"),
            );
        }
        vec![name]
    };
    let last = a.all || targets.len() == txn.state.modules.len();
    // Asked before anything is removed.
    let remove_runtime_too = if !last {
        false
    } else if a.yes {
        true
    } else {
        let question = if a.all {
            "Remove Propel completely, with its runtime and cached snapshots?"
        } else {
            "No Propel modules remain. Remove the Propel runtime and cached snapshots too?"
        };
        match ctx
            .interactive
            .then(|| ctx.prompt.confirm(question, !a.all, r.ui.style))
            .flatten()
        {
            Some(answer) => answer,
            None if a.all => {
                return Err(Error::invalid(
                    "`propel uninstall --all` needs confirmation, and can't ask here",
                )
                .with_hint("run it again with --yes"));
            }
            None => false,
        }
    };
    if a.all && !remove_runtime_too {
        return Err(Error::invalid("Cancelled: nothing was removed"));
    }
    r.ui.header(&ctx.version);
    for n in &targets {
        fsx::remove_all(&ctx.root.module_dir(n))?;
        txn.state.modules.remove(n);
        txn.save(ctx)?;
        r.ui.success(&format!("Removed {}", manifest::title(n)), None);
    }
    let runtime = if remove_runtime_too {
        remove_runtime(r, &mut txn, a.force)?
    } else {
        if last && txn.state.engine.is_some() {
            r.ui.status("The Propel runtime stays; remove it with 'propel uninstall --all'");
        }
        None
    };
    let mut kept = Vec::new();
    if a.all {
        let bin = ctx.root.bin();
        for p in [
            ctx.root.installed_json(),
            ctx.root.modules(),
            ctx.root.staging(),
            bin.clone(),
        ] {
            if let Err(e) = fsx::remove_all(&p) {
                kept.push(e.message);
            }
        }
        if bin.exists() {
            r.ui.warning(&format!(
                "{} is in use; delete it once this command ends",
                bin.display()
            ));
        } else {
            r.ui.success("Removed propel", None);
            r.ui.status(&format!(
                "{} may still be on your PATH in your shell profile",
                bin.display()
            ));
        }
    }
    if r.global.json {
        r.json(&json!({
            "schema": "propel.uninstall/v1",
            "modules": targets,
            "runtime": runtime,
            "all": a.all,
            "kept": kept,
        }));
    } else {
        r.ui.end_view();
    }
    Ok(0)
}

#[cfg(test)]
mod tests;
