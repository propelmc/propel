//! `propel uninstall <module> [--all] [--force] [--yes]` (spec §3.4).
//!
//! `run` and `engine` are refused as `install` refuses them (`install::not_a_module`).
//! Removing a module deletes `<root>/modules/<name>/`, its cache (`Known::cache`) and its
//! `installed.json` entry; projects (`propel.toml`, `.propel/`) are never touched. When no module
//! remains (or with `--all`), `propel` asks (unless `--yes`; the answer defaults to no) whether to
//! remove the runtime too, with its cached snapshots and the worlds in its volumes, which are nowhere else.
//!
//! What a module keeps for the user that can't be made again (`Known::saved`: the servers saved with
//! `propel box snapshot`) stays, also with `--all`. If there is any, the output says where, and `kept` too.
//! If there is none, `--all` removes the directory for it, and what modules noted of their servers
//! (`Known::notes`), once no runtime is left where servers may still run.
//!
//! The worlds of `propel dev` stay too, in the projects: with Propel Dev removed, the output says so, and `kept`.
//! While a session runs or may (sessions.rs), nothing is asked or removed (`in_use`), as it needs its module and
//! only it can save its world. Released versions of Propel Dev list no sessions, so for theirs a runtime that is
//! awake is asked for servers. `--force` goes on, with a warning that says what is lost.
//!
//! The runtime goes first, so a refusal (servers running, without `--force`) leaves every module
//! in place. Only the runtime `propel` installed (`installed.json`'s `engine`) is removed: one
//! from `PROPEL_ENGINE` or `PATH` is someone else's and stays. On Linux, a non-root user's `sudo`
//! checks the password on the terminal (`sudo -v`) before anything is removed; then `<engine>
//! uninstall --purge [--force] --json` runs (through `sudo` unless root, with the root-owned
//! system copy of the engine when there is one). The state forgets the runtime before
//! `<root>/engine/` goes, so a directory that can't be removed (said so, in `kept`) never leaves
//! a state claiming a runtime that no longer runs. On macOS the VM of runtimes before 0.4 stays, which is
//! said and in `kept` (old_vm.rs).
//!
//! `--all` then removes what `propel` put in `<root>`, and nothing else there: `installed.json`,
//! `staging/`, any known module's cache, `bin/propel` and `bin/ppl` (with Windows' `.old` copies),
//! the `.lock` and, once no runtime is left to take them, the runtime's own locks; the `bin/`,
//! `modules/`, `engine/` and `lima/` directories and `<root>` itself only when that leaves them
//! empty (a `PROPEL_HOME` shared with other tools keeps their files). On Windows the running
//! `propel.exe` can't be deleted: it is left, and said so. On Unix it first takes out the PATH
//! entries `install.sh` made, and only those (`profiles::remove`: the profile lines for
//! `<root>/bin`, its entry in fish's universal `fish_user_paths`, the links to it in
//! `~/.local/bin`); one that can't be is a warning and goes in `kept`. `<root>` is the home this
//! `propel` is installed in when `PROPEL_HOME` isn't set (paths.rs), so a custom one's entries
//! come out from any shell. On Windows `<root>\bin` stays on the user's `Path`, and the output says so.
//!
//! `--json` prints `{"schema": "propel.uninstall/v1", "modules", "runtime", "all", "profiles",
//! "links", "kept"}`: `profiles` and `links` are what came off PATH.
//!
//! Where nobody can be asked (no terminal, `--json`) and without `--yes`, a last module's runtime stays: the
//! output says how to remove it, and `kept` that it is there. `--all` refuses before removing anything.
//! Declining `--all`'s question is `cancelled`.

use super::Run;
use super::install::{self, Txn};
use crate::cli::UninstallArgs;
use crate::ctx::Os;
use crate::dispatch::resolve_engine;
use crate::engine::Engine;
use crate::error::{Error, Result, code};
use crate::fsx;
use crate::manifest;
use crate::old_vm;
use crate::paths::is_saved;
use crate::profiles::{self, Removed};
use crate::servers::{self, DEV, Server};
use crate::sessions::{self, Session};
use crate::state::Installed;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// What stays of Propel Dev. Nobody knows in which projects, or whether there are any.
const WORLDS: &str = "The worlds of 'propel dev' stay in your projects, each in its folder '.propel'";

/// Removes the runtime `propel` installed: the engine's own uninstall, the state's `engine`,
/// then `<root>/engine/` (a failure there goes in `kept`).
fn remove_runtime(r: &mut Run, txn: &mut Txn, force: bool, kept: &mut Vec<String>) -> Result<Option<Value>> {
    let ctx = r.ctx;
    let Some(active) = txn.state.engine.as_ref().map(|e| e.active.clone()) else {
        match resolve_engine(ctx, None) {
            Some(b) => r.ui.hint(&format!(
                "The Propel runtime at {} wasn't installed by propel; it stays",
                b.path.display()
            )),
            None => r.ui.hint("No Propel runtime to remove"),
        }
        return Ok(None);
    };
    let linux = ctx.platform.os == Os::Linux;
    let sudo = linux && !ctx.is_root();
    let managed = ctx.root.engine_exe(&active, &ctx.platform);
    // Root runs a root-owned binary when there is one (never one a user could replace).
    let exe: PathBuf = if linux {
        install::system_engine(ctx).unwrap_or(managed)
    } else {
        managed
    };
    let report = if exe.is_file() {
        if sudo {
            install::sudo_validate(ctx, "Removing Propel's Linux service needs root permission")?;
        }
        let sp =
            r.ui.spin("Removing the Propel runtime, its snapshots and volumes…");
        let res = Engine::new(ctx, &exe)
            .sudo(sudo)
            .host(r.global.host.as_deref())
            .verbose(r.global.verbose > 0)
            .uninstall(force, &mut |l| sp.substatus(l));
        sp.finish();
        res.map_err(|e| match e.code.as_str() {
            code::IN_USE => Error::new(&e.code, "Propel servers are still running")
                .with_hint("'propel status' shows them. Stop them, or run this again with --force")
                .with_details(*e.details),
            code::DAEMON_UNREACHABLE => Error::new(
                &e.code,
                "The Propel runtime doesn't answer, so it can't tell whether servers are running",
            )
            .with_hint("Run this again with --force to remove it anyway")
            .with_details(*e.details),
            _ => e,
        })?
    } else {
        // The managed engine is already gone: nothing can uninstall what it set up.
        r.ui.warning("The Propel runtime's files are missing; removing what is left of it");
        Value::Null
    };
    txn.state.engine = None;
    txn.save(ctx)?;
    if let Err(e) = fsx::remove_all(&ctx.root.engines()) {
        r.ui.warning(&format!("Couldn't remove the runtime's files: {}", e.message));
        kept.push(e.message);
    }
    r.ui.success("Removed the Propel runtime, its snapshots and volumes", None);
    Ok(Some(report))
}

/// Removes `dir`, where a module keeps the user's things, if none is in it. File by file, so that one
/// which was saved only now stays.
fn remove_unused(dir: &Path) -> Result<()> {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if !is_saved(&e.file_name()) {
            fsx::remove_all(&e.path())?;
        }
    }
    let _ = std::fs::remove_dir(dir);
    Ok(())
}

/// `--all`'s last step: what `propel` put in `<root>`, and directories only when empty; the PATH
/// entries the installer made. `servers_gone`: no runtime is left that may have some.
fn remove_propel(r: &mut Run, servers_gone: bool, kept: &mut Vec<String>) -> Removed {
    let ctx = r.ctx;
    let root = &ctx.root;
    let bin = root.bin();
    let windows = ctx.platform.os == Os::Windows;
    // While <bin> is there: a line naming it through a symlink is found by resolving it.
    let mut path = if windows {
        Removed::default()
    } else {
        profiles::remove(&ctx.env, ctx.runner.as_ref(), &bin)
    };
    // Of modules removed earlier too.
    let caches = manifest::MODULES.iter().filter_map(|m| root.module_cache(m));
    for p in caches.chain([root.installed_json(), root.staging()]) {
        if let Err(e) = fsx::remove_all(&p) {
            kept.push(e.message);
        }
    }
    for m in manifest::MODULES.iter().filter(|_| servers_gone) {
        let notes = m.notes.map(|d| fsx::remove_all(&root.path().join(d)));
        let unused = m.saved.filter(|_| root.module_saved(m).is_none());
        let unused = unused.map(|s| remove_unused(&root.path().join(s.dir)));
        let failed = notes.into_iter().chain(unused).filter_map(Result::err);
        kept.extend(failed.map(|e| e.message));
    }
    if resolve_engine(ctx, None).is_none() {
        for p in root.runtime_locks() {
            let _ = std::fs::remove_file(p);
        }
    }
    let mut in_use = Vec::new();
    for n in crate::paths::front_doors(ctx.platform.os) {
        let exe = bin.join(n);
        let old = PathBuf::from(format!("{}.old", exe.display()));
        for f in [exe, old] {
            match std::fs::remove_file(&f) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    kept.push(Error::io(f.display(), &e).message);
                    in_use.push(f);
                }
                _ => {}
            }
        }
    }
    // Only empty: a shared PROPEL_HOME keeps other tools' files.
    for d in [&bin, &root.modules(), &root.engines(), &root.lima()] {
        let _ = std::fs::remove_dir(d);
    }
    if in_use.is_empty() {
        r.ui.success("Removed propel", None);
    } else {
        for f in &in_use {
            r.ui.warning(&format!(
                "{} is in use; delete it once this command ends",
                f.display()
            ));
        }
    }
    let listed = |ps: &[PathBuf]| {
        ps.iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };
    if !path.profiles.is_empty() {
        let line = format!(
            "Removed {} from PATH in {}",
            bin.display(),
            listed(&path.profiles)
        );
        r.ui.success(&line, None);
    }
    if !path.links.is_empty() {
        r.ui.success(&format!("Removed the links {}", listed(&path.links)), None);
    }
    for k in &path.kept {
        r.ui.warning(&format!("Couldn't take propel off PATH: {k}"));
    }
    kept.append(&mut path.kept);
    if windows {
        r.ui.hint(&format!("{} may still be on your PATH", bin.display()));
    }
    path
}

/// The names of the servers of `propel dev` that none of `sessions` has. An error if a runtime is there that
/// doesn't tell.
fn unlisted(r: &Run, state: &Installed, sessions: &[Session]) -> Result<Vec<String>> {
    let found = servers::find(r, &Ok(state.clone()));
    let servers = match found.and_then(|rt| rt.map_or(Ok(Vec::new()), |rt| rt.servers())) {
        // Its files are missing, or it can't run here.
        Err(e) if e.code == code::ENV_UNSUPPORTED => Vec::new(),
        Err(e) => {
            let m = format!("Can't tell whether a 'propel dev' still runs: {}", e.message);
            return Err(Error::new(&e.code, m).with_hint("Run this again with --force to remove it anyway"));
        }
        Ok(v) => v,
    };
    let of_none = |s: &&Server| s.owner() == Some(DEV) && !sessions.iter().any(|x| x.has(s));
    Ok(servers
        .iter()
        .filter(of_none)
        .map(|s| s.name().to_owned())
        .collect())
}

/// What still runs of Propel Dev, without a full stop: `sessions`, and `servers` of none of them.
fn running(sessions: &[Session], servers: &[String]) -> Option<String> {
    let on = (!servers.is_empty()).then(|| format!("'propel dev' may still run on {}", servers.join(", ")));
    let said: Vec<String> = sessions::sentence(sessions).into_iter().chain(on).collect();
    (!said.is_empty()).then(|| said.join(". "))
}

pub fn run(r: &mut Run, a: &UninstallArgs) -> Result<u8> {
    let ctx = r.ctx;
    let mut txn = Txn::begin(ctx)?;
    let targets: Vec<String> = if a.all {
        txn.state.modules.keys().cloned().collect()
    } else {
        let name = a.module.clone().unwrap_or_default();
        if let Some(e) = install::not_a_module(&name) {
            return Err(e);
        }
        if !txn.state.modules.contains_key(&name) {
            return Err(
                Error::not_found(format!("{} isn't installed", manifest::title(&name)))
                    .with_hint("Run 'propel version' to see what is"),
            );
        }
        vec![name]
    };
    let last = a.all || targets.len() == txn.state.modules.len();
    let of_dev = targets.iter().any(|t| t == DEV);
    // The last module's runtime may go too, which a session needs as well.
    let sessions = if of_dev || last {
        sessions::find(&ctx.root)
    } else {
        Vec::new()
    };
    let unlisted = if of_dev {
        unlisted(r, &txn.state, &sessions)
    } else {
        Ok(Vec::new())
    };
    let running = running(&sessions, unlisted.as_deref().unwrap_or_default());
    if !a.force {
        if let Some(m) = running {
            let places = sessions.iter().map(Session::place).collect::<Vec<_>>();
            let left = match unlisted.as_deref() {
                Ok([_, ..]) => ". If none runs, 'propel stop NAME' ends a server that is left",
                _ => "",
            };
            let files: Vec<_> = (sessions.iter().filter(|s| !s.runs)).map(Session::file).collect();
            let over = if files.is_empty() {
                String::new()
            } else {
                format!(". Where none runs any more, delete {}", files.join(", "))
            };
            return Err(Error::new(code::IN_USE, m)
                .with_hint(format!(
                    "End it with 'propel dev stop' there, or Ctrl-C in its terminal{over}{left}. Or run this again \
                     with --force: what changed in its world may be lost then"
                ))
                .with_field("sessions", json!(places))
                .with_field("servers", json!(unlisted.ok())));
        }
        unlisted?;
        r.ui.header(&ctx.version);
    } else {
        r.ui.header(&ctx.version);
        if let Some(m) = running {
            r.ui.warning(&format!("{m}. What changed in its world may be lost"));
        }
    }
    // Without an answer the runtime stays.
    if last
        && (a.yes || r.can_ask())
        && let Some(l) = old_vm::goes(ctx, &txn.state)
    {
        r.ui.warning(&l);
    }
    // Asked before anything is removed.
    let remove_runtime_too = if !last {
        false
    } else if a.yes {
        true
    } else {
        let question = if a.all {
            "Remove Propel completely, with its runtime, all snapshots and every world in its volumes?"
        } else {
            "No Propel modules remain. Remove the Propel runtime too, with all snapshots and every world in its volumes?"
        };
        match r.can_ask().then(|| ctx.prompt.confirm(question, false)).flatten() {
            Some(answer) => answer,
            None if a.all => {
                return Err(Error::invalid(
                    "'propel uninstall --all' needs confirmation, and can't ask here",
                )
                .with_hint("Run it again with --yes"));
            }
            None => false,
        }
    };
    if a.all && !remove_runtime_too {
        return Err(Error::cancelled("Nothing was removed"));
    }
    let mut kept = Vec::new();
    // The runtime first: when it refuses, every module is still there.
    let runtime = if remove_runtime_too {
        let report = remove_runtime(r, &mut txn, a.force, &mut kept)?;
        // Also without a runtime to remove.
        if let Some(l) = old_vm::left(ctx, &txn.state) {
            r.ui.warning(&l);
            kept.push(l);
        }
        report
    } else {
        None
    };
    for n in &targets {
        fsx::remove_all(&ctx.root.module_dir(n))?;
        txn.state.modules.remove(n);
        txn.save(ctx)?;
        let cache = manifest::known(n).and_then(|m| ctx.root.module_cache(m));
        // `--all` removes every module's, below.
        if let Some(c) = cache.filter(|_| !a.all)
            && let Err(e) = fsx::remove_all(&c)
        {
            r.ui.warning(&format!(
                "Couldn't remove what {} kept: {}",
                manifest::title(n),
                e.message
            ));
            kept.push(e.message);
        }
        r.ui.success(&format!("Removed {}", manifest::title(n)), None);
    }
    if last && !remove_runtime_too && txn.state.engine.is_some() {
        let stays = "The Propel runtime stays, with its snapshots and the worlds in its volumes";
        let yes = if r.can_ask() { "" } else { " --yes" };
        r.ui.status(&format!("{stays}. 'propel uninstall --all{yes}' removes it"));
        kept.push(stays.to_owned());
    }
    // With `--all` also of modules removed earlier.
    for m in manifest::MODULES {
        if (a.all || targets.iter().any(|n| n == m.name))
            && let (Some(saved), Some(dir)) = (m.saved, ctx.root.module_saved(m))
        {
            let stay = format!("The {} stay in {}", saved.what, dir.display());
            r.ui.status(&format!("{stay}. Delete that folder if you don't need them"));
            kept.push(stay);
        }
    }
    if of_dev {
        r.ui.status(WORLDS);
        kept.push(WORLDS.to_owned());
    }
    let path = if a.all {
        // Null: its files were missing, so nothing could stop it.
        let servers_gone = runtime != Some(Value::Null) && resolve_engine(ctx, None).is_none();
        let path = remove_propel(r, servers_gone, &mut kept);
        drop(txn);
        let _ = std::fs::remove_file(ctx.root.lock_file());
        let _ = std::fs::remove_dir(ctx.root.path());
        path
    } else {
        Removed::default()
    };
    if r.global.json {
        r.json(&json!({
            "schema": "propel.uninstall/v1",
            "modules": targets,
            "runtime": runtime,
            "all": a.all,
            "profiles": path.profiles,
            "links": path.links,
            "kept": kept,
        }));
    } else {
        r.ui.end_view();
    }
    Ok(0)
}

#[cfg(test)]
mod tests;
