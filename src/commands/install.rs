//! `propel install <module>[@<version>]... [--yes]` (spec §3.4), and the lifecycle steps
//! `propel update` shares:
//!
//! 1. The module must be a released first-party one (`dev`, `box`; `host` is reserved and says
//!    it isn't available yet); its `module.json` (latest, or tag `v<version>`) is fetched and its
//!    signature verified.
//! 2. The solver (solver.rs) checks it against the installed modules and decides about the
//!    engine: an active engine that fits stays (keep-if-satisfied); else the latest release is
//!    downloaded, checked against its SHA-256 and placed in `<root>/engine/<version>/`. The old
//!    active engine becomes `previous` (one is kept; older ones are pruned).
//! 3. The module's archive for this platform is downloaded into `<root>/staging/<unique>/`,
//!    checked, unpacked (archive.rs) and moved to `<root>/modules/<name>/<version>/`.
//! 4. Host provisioning, when the engine is new or not set up: `<engine> setup --json` (`--ci`
//!    in CI). On Linux setup needs root: as root it just runs; otherwise `propel` explains why,
//!    asks (unless `--yes`; a no is `cancelled`), runs `sudo -v` on the terminal, then
//!    `sudo <engine> setup --json`. Linux counts as set up when a root-owned
//!    `/usr/local/lib/propel/propel-engine` (or `/usr/local/bin/propel-engine`,
//!    [`system_engines`]) is the active version and `propel.socket` is enabled; macOS and
//!    Windows when `engine.provisioned` is the active version. `propel update runtime` sets the
//!    host up again whatever it looks like (`force`): the engine's own remedies point there.
//! 5. A new engine is checked (`version --json`, `connect --no-start --json`). Any failure in 3–5
//!    removes what this install created and leaves `installed.json` as it was, so the previous
//!    engine stays active; when the new engine's setup ran (even if it failed part way) and the
//!    previous engine had been set up, the previous engine's setup runs again to put the host
//!    back, with the root permission already granted (never a second question).
//! 6. `installed.json` is committed atomically, then the module's superseded version is pruned.
//!
//! With `PROPEL_ENGINE` set, the engine is the developer's: steps 2, 4 and 5 are skipped.

use super::Run;
use crate::archive;
use crate::cli::InstallArgs;
use crate::ctx::{Ctx, Os};
use crate::dispatch::find_on_path;
use crate::engine::Engine;
use crate::error::{Error, Result};
use crate::fsx::{self, RootLock};
use crate::http::{Http, sha256_file};
use crate::manifest::{self, EngineManifest, Known, ModuleManifest, Releases};
use crate::old_vm;
use crate::paths::{join_entry, validate_version};
use crate::process::Cmd;
use crate::solver::{self, Need, Policy, Requirement};
use crate::state::{self, EngineState, Installed, ModuleState};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Where the Linux service's root-owned engine may live.
pub const SYSTEM_ENGINES: [&str; 2] = [
    "/usr/local/lib/propel/propel-engine",
    "/usr/local/bin/propel-engine",
];
/// `systemctl enable propel.socket`'s link.
pub const SOCKET_ENABLED: &str = "/etc/systemd/system/sockets.target.wants/propel.socket";

/// `<module>[@<version>]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub known: &'static Known,
    pub version: Option<String>,
}

/// The refusal for `engine` and `run`, which name no module (install, update and uninstall).
pub fn not_a_module(name: &str) -> Option<Error> {
    use crate::dispatch::{BLOCKED, RUN, RUN_MODULE};
    if name == BLOCKED {
        return Some(
            Error::invalid("`engine` is not a module: Propel installs its runtime by itself")
                .with_hint("Run 'propel update runtime' to get its newest version"),
        );
    }
    (name == RUN).then(|| {
        Error::invalid(format!(
            "`{RUN}` is not a module: `propel {RUN}` is short for `propel {RUN_MODULE} {RUN}`"
        ))
        .with_hint(format!("Run 'propel install {RUN_MODULE}' to install it"))
    })
}

pub fn parse_spec(s: &str) -> Result<Spec> {
    let (name, version) = match s.split_once('@') {
        Some((n, v)) => (n, Some(v.strip_prefix('v').unwrap_or(v))),
        None => (s, None),
    };
    if let Some(e) = not_a_module(name) {
        return Err(e);
    }
    let known = manifest::known(name)
        .ok_or_else(|| {
            Error::invalid(format!("there is no Propel module called {name:?}")).with_hint(format!(
                "The modules you can install: {}",
                manifest::released_names().join(", ")
            ))
        })?
        .available()?;
    if let Some(v) = version {
        validate_version(v)?;
    }
    Ok(Spec {
        known,
        version: version.map(str::to_owned),
    })
}

/// A change to `<root>` in progress: the lock, the state being changed, the downloader.
pub struct Txn {
    _lock: RootLock,
    pub state: Installed,
    pub http: Http,
}

impl Txn {
    /// Locks `<root>`, removes staging leftovers and reads the state.
    pub fn begin(ctx: &Ctx) -> Result<Txn> {
        let lock = RootLock::acquire(&ctx.root.lock_file())?;
        state::clean_staging(&ctx.root)?;
        Ok(Txn {
            _lock: lock,
            state: state::load(&ctx.root)?,
            http: Http::for_ctx(ctx),
        })
    }

    pub fn releases<'a>(&'a self, ctx: &'a Ctx) -> Releases<'a> {
        Releases {
            base: &ctx.releases,
            pubkey: &ctx.pubkey,
            http: &self.http,
        }
    }

    pub fn save(&self, ctx: &Ctx) -> Result<()> {
        state::save(&ctx.root, &self.state, &ctx.version)
    }
}

/// What the installed modules (but `except`) and `extra` need of the engine.
pub fn needs(state: &Installed, except: Option<&str>, extra: Option<&ModuleManifest>) -> Result<Vec<Need>> {
    let mut out = Vec::new();
    for (name, m) in &state.modules {
        if Some(name.as_str()) == except {
            continue;
        }
        out.push(Need {
            module: name.clone(),
            api: m.engine.api,
            min: validate_version(&m.engine.min)?,
        });
    }
    if let Some(m) = extra {
        out.push(Need {
            module: m.name.clone(),
            api: m.engine.api,
            min: m.min(),
        });
    }
    Ok(out)
}

/// The engine part of an install or update, before it is committed.
#[derive(Debug, Clone, Default)]
pub struct EngineStep {
    pub before: Option<EngineState>,
    pub after: Option<EngineState>,
    /// The version this step downloaded and activates.
    pub installed: Option<String>,
    /// The engine directory this step created (removed on failure).
    pub created: Option<PathBuf>,
    /// `PROPEL_ENGINE`, which replaces the managed engine.
    pub overridden: Option<PathBuf>,
    /// The newest release, when it was looked up.
    pub latest: Option<String>,
    pub setup: Option<Value>,
}

impl EngineStep {
    pub fn json(&self) -> Value {
        json!({
            "version": self.after.as_ref().map(|e| e.active.clone()),
            "previous": self.before.as_ref().map(|e| e.active.clone()),
            "changed": self.installed.is_some(),
            "override": self.overridden,
            "setup": self.setup,
        })
    }
}

/// Places `m`'s binary for this platform in `<root>/engine/<version>/`; returns the directory
/// when this call created it. An intact copy already there is kept.
pub fn place_engine(r: &mut Run, txn: &Txn, m: &EngineManifest) -> Result<Option<PathBuf>> {
    let ctx = r.ctx;
    let t = manifest::target(&m.targets, &ctx.platform.static_target()?, "The Propel runtime")?;
    let dir = ctx.root.engine_dir(&m.version);
    let exe = ctx.root.engine_exe(&m.version, &ctx.platform);
    if exe.is_file() && sha256_file(&exe)? == t.sha256 {
        return Ok(None);
    }
    let t0 = Instant::now();
    let sp =
        r.ui.spin(&format!("Downloading the Propel runtime {}…", m.version));
    let staged = (|| {
        let stage = state::staging_dir(&ctx.root)?;
        let file = stage.join(&t.file);
        txn.releases(ctx)
            .fetch(manifest::ENGINE_REPO, &m.version, t, &file)?;
        fsx::make_executable(&file)?;
        Ok::<_, Error>((stage, file))
    })();
    sp.finish();
    let (stage, file) = staged?;
    let existed = dir.exists();
    fsx::remove_all(&dir)?;
    std::fs::create_dir_all(&dir).map_err(|e| Error::io(dir.display(), &e))?;
    std::fs::rename(&file, &exe).map_err(|e| Error::io(exe.display(), &e))?;
    let _ = fsx::remove_all(&stage);
    r.ui.success(&format!("Propel runtime {}", m.version), Some(t0.elapsed()));
    Ok((!existed).then_some(dir))
}

/// Decides about the engine for `req` under `policy` and downloads it when it changes.
pub fn ensure_engine(
    r: &mut Run,
    txn: &Txn,
    req: Option<&Requirement>,
    policy: Policy,
) -> Result<EngineStep> {
    let ctx = r.ctx;
    if let Some(p) = ctx.env.non_empty("PROPEL_ENGINE") {
        r.ui.warning(&format!(
            "PROPEL_ENGINE is set: using {} and leaving Propel's own runtime alone",
            Path::new(p).display()
        ));
        return Ok(EngineStep {
            overridden: Some(PathBuf::from(p)),
            ..EngineStep::default()
        });
    }
    let before = txn.state.engine.clone();
    let active = match &before {
        Some(e) => Some(solver::Engine {
            version: validate_version(&e.active)?,
            api: e.api,
        }),
        None => None,
    };
    let mut fetched: Option<EngineManifest> = None;
    let plan = {
        let rel = txn.releases(ctx);
        solver::plan(req, active.as_ref(), policy, &mut || {
            let m = rel.engine(None)?;
            let e = solver::Engine {
                version: m.semver(),
                api: m.api,
            };
            fetched = Some(m);
            Ok(e)
        })?
    };
    let mut step = EngineStep {
        before: before.clone(),
        after: before.clone(),
        latest: fetched.as_ref().map(|m| m.version.clone()),
        ..EngineStep::default()
    };
    match plan {
        solver::Plan::Keep => {
            // The active engine's binary is gone: the same version again.
            if let Some(b) = &before
                && !ctx.root.engine_exe(&b.active, &ctx.platform).is_file()
            {
                let m = txn.releases(ctx).engine(Some(&b.active))?;
                place_engine(r, txn, &m)?;
            }
        }
        solver::Plan::Install(_) => {
            let m = fetched.expect("Install comes from the fetched release");
            step.created = place_engine(r, txn, &m)?;
            step.after = Some(solver::activate(before.as_ref(), &m.version, m.api));
            step.installed = Some(m.version.clone());
        }
    }
    Ok(step)
}

/// The root-owned system copies of the engine the Linux service may run, in order of
/// preference: only files root owns and no one else can write ([`Ctx::trusted_system_file`]),
/// so root never runs a binary a user could replace.
pub fn system_engines(ctx: &Ctx) -> impl Iterator<Item = PathBuf> + '_ {
    SYSTEM_ENGINES
        .iter()
        .map(|p| ctx.system_path(p))
        .filter(|p| ctx.trusted_system_file(p))
}

/// The system copy root runs ([`system_engines`]' first).
pub fn system_engine(ctx: &Ctx) -> Option<PathBuf> {
    system_engines(ctx).next()
}

/// Whether the host must be (re)provisioned for `e` (always when `changed`: a new engine, or
/// `propel update runtime` asking for it).
pub fn needs_setup(ctx: &Ctx, e: &EngineState, changed: bool) -> bool {
    if changed {
        return true;
    }
    if ctx.platform.os != Os::Linux {
        return e.provisioned.as_deref() != Some(e.active.as_str());
    }
    if !e.linux_system_installed || std::fs::symlink_metadata(ctx.system_path(SOCKET_ENABLED)).is_err() {
        return true;
    }
    !system_engines(ctx).any(|p| {
        Engine::new(ctx, &p)
            .version()
            .is_ok_and(|v| v.version == e.active)
    })
}

/// Has `sudo` check the password on the terminal (before any spinner draws), so the `sudo` runs
/// after it don't ask. `why` says what root is for.
pub fn sudo_validate(ctx: &Ctx, why: &str) -> Result<()> {
    let sudo = find_on_path(ctx, "sudo").ok_or_else(|| {
        Error::unsupported(format!("{why}, and sudo isn't installed"))
            .with_hint("Run the same command as root")
    })?;
    let ok = ctx
        .runner
        .run(&Cmd::new(sudo).arg("-v").inherit(), &mut |_| {})
        .is_ok_and(|o| o.success());
    if !ok {
        return Err(Error::unsupported(format!("{why}, and sudo didn't grant it")));
    }
    Ok(())
}

/// Root for Linux setup: asks (unless `yes`) and has `sudo` check the password on the terminal.
/// `Ok(true)`: run through sudo.
fn root_for_setup(r: &mut Run, yes: bool) -> Result<bool> {
    let ctx = r.ctx;
    if ctx.platform.os != Os::Linux || ctx.is_root() {
        return Ok(false);
    }
    let why = "Propel needs root permission once to set up its Linux service and KVM access";
    if !yes {
        if !r.can_ask() {
            return Err(Error::invalid(format!("{why}, and can't ask here"))
                .with_hint("Run it again with --yes to set it up with sudo"));
        }
        r.ui.hint(&format!("{why}."));
        if ctx.prompt.confirm("Continue with sudo?", true) != Some(true) {
            return Err(Error::cancelled("The Propel runtime is not set up")
                .with_hint("Run the same command again when you're ready"));
        }
    }
    sudo_validate(ctx, why)?;
    Ok(true)
}

/// Runs `<exe> setup --json`, through `sudo` when `sudo` (already granted). `first`: nothing that an engine
/// has set up here helps this one, so there is more to wait for: on macOS the downloads, on Windows its VM
/// too.
fn run_setup(r: &mut Run, exe: &Path, sudo: bool, first: bool) -> Result<Value> {
    let ctx = r.ctx;
    let t0 = Instant::now();
    let message = match ctx.platform.os {
        Os::Macos if first => "Setting up the Propel runtime (the first time downloads about 200 MB)…",
        Os::Windows if first => "Setting up the Propel runtime (the first time takes a few minutes)…",
        _ => "Setting up the Propel runtime…",
    };
    let sp = r.ui.spin(message);
    let res = Engine::new(ctx, exe)
        .sudo(sudo)
        .host(r.global.host.as_deref())
        .verbose(r.global.verbose > 0)
        .setup(ctx.ci, &mut |l| sp.substatus(l));
    sp.finish();
    let report = res?;
    r.ui.success("Propel runtime set up", Some(t0.elapsed()));
    if report.pointer("/system/restart_pending") == Some(&Value::Bool(true)) {
        r.ui.warning(
            "Propel's service switches to the new runtime once its servers stop: 'propel status' shows them",
        );
    }
    Ok(report)
}

/// Checks a newly activated engine: it reports its version and answers `connect --no-start`.
pub fn verify_engine(r: &Run, exe: &Path, version: &str) -> Result<()> {
    let e = Engine::new(r.ctx, exe).host(r.global.host.as_deref());
    let v = e.version()?;
    if v.version != version {
        return Err(Error::internal(format!(
            "the Propel runtime {version} reports version {}",
            v.version
        )));
    }
    e.connect_no_start().map(drop)
}

/// Whether an engine of this state's was ever set up on this host.
fn was_set_up(e: &EngineState) -> bool {
    e.provisioned.is_some() || e.linux_system_installed
}

/// Undoes `step`: its engine directory goes, and when setup ran with it (`setup_ran`: through
/// `sudo` or not) and the previous engine had been set up, the previous engine's setup runs
/// again the same way (best effort).
fn roll_back(r: &mut Run, step: &EngineStep, setup_ran: Option<bool>) -> Option<String> {
    if let Some(d) = &step.created {
        let _ = fsx::remove_all(d);
    }
    let prev = step.before.as_ref()?;
    if let Some(sudo) = setup_ran
        && was_set_up(prev)
    {
        let exe = r.ctx.root.engine_exe(&prev.active, &r.ctx.platform);
        if let Err(e) = run_setup(r, &exe, sudo, false) {
            r.ui.warning(&format!(
                "Couldn't set Propel runtime {} up again: {}",
                prev.active, e.message
            ));
        }
    }
    Some(prev.active.clone())
}

/// Provisions and checks `step`'s engine when needed (always when `force`); on failure rolls
/// it back.
pub fn activate_engine(r: &mut Run, step: &mut EngineStep, yes: bool, force: bool) -> Result<()> {
    if step.overridden.is_some() {
        return Ok(());
    }
    let Some(after) = step.after.clone() else {
        return Ok(());
    };
    let changed = step.installed.is_some();
    if !needs_setup(r.ctx, &after, changed || force) {
        return Ok(());
    }
    let exe = r.ctx.root.engine_exe(&after.active, &r.ctx.platform);
    let rolled = |prev: Option<String>, e: Error| match prev {
        Some(p) if changed => e.with_detail(format!(
            "Propel runtime {} was rolled back: {p} stays active",
            after.active
        )),
        _ => e,
    };
    let sudo = match root_for_setup(r, yes) {
        Ok(s) => s,
        Err(e) => {
            let prev = if changed { roll_back(r, step, None) } else { None };
            return Err(rolled(prev, e));
        }
    };
    // What one that ran in its VM has downloaded is in there.
    let in_vm = |v: &str| old_vm::runs(r.ctx, v);
    let first =
        !(step.before.as_ref()).is_some_and(|b| was_set_up(b) && (in_vm(&after.active) || !in_vm(&b.active)));
    let report = match run_setup(r, &exe, sudo, first) {
        Ok(rep) => rep,
        Err(e) => {
            // Setup may have changed the host before it failed.
            let prev = if changed {
                roll_back(r, step, Some(sudo))
            } else {
                None
            };
            return Err(rolled(prev, e));
        }
    };
    if changed && let Err(e) = verify_engine(r, &exe, &after.active) {
        let prev = roll_back(r, step, Some(sudo));
        return Err(rolled(prev, e));
    }
    let a = step.after.as_mut().expect("checked above");
    a.provisioned = Some(a.active.clone());
    if r.ctx.platform.os == Os::Linux {
        a.linux_system_installed = true;
    }
    step.setup = Some(report);
    Ok(())
}

/// Removes engine directories but the active and previous ones.
pub fn prune_engines(ctx: &Ctx, s: &Installed) {
    let Ok(rd) = std::fs::read_dir(ctx.root.engines()) else {
        return;
    };
    let dirs: Vec<String> = rd
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    for d in solver::prune(&dirs, s.engine.as_ref()) {
        let _ = fsx::remove_all(&ctx.root.engine_dir(d));
    }
}

/// Downloads and unpacks `m` into `<root>/modules/<name>/<version>/`; returns that directory
/// and the module's entry point.
pub fn place_module(r: &mut Run, txn: &Txn, m: &ModuleManifest) -> Result<(PathBuf, String)> {
    let ctx = r.ctx;
    let targets = ctx.platform.module_targets()?;
    let (t, entry) = m.target(&targets)?;
    let kind = archive::Kind::of(&t.file)?;
    let repo = manifest::known(&m.name).map_or("", |k| k.repo);
    let sp = r.ui.spin(&format!(
        "Downloading {} {}…",
        manifest::title(&m.name),
        m.version
    ));
    let unpacked = (|| {
        let stage = state::staging_dir(&ctx.root)?;
        let file = stage.join(&t.file);
        txn.releases(ctx).fetch(repo, &m.version, t, &file)?;
        let x = stage.join("x");
        std::fs::create_dir(&x).map_err(|e| Error::io(x.display(), &e))?;
        archive::extract(&file, kind, &x)?;
        let program = join_entry(&x, entry)?;
        if !program.is_file() {
            return Err(Error::invalid(format!(
                "the release of {} {} is broken: its archive has no {entry}",
                manifest::title(&m.name),
                m.version
            )));
        }
        Ok::<_, Error>((stage, x))
    })();
    sp.finish();
    let (stage, x) = unpacked?;
    let dest = ctx.root.module_version_dir(&m.name, &m.version);
    fsx::remove_all(&dest)?;
    std::fs::create_dir_all(ctx.root.module_dir(&m.name)).map_err(|e| Error::io(dest.display(), &e))?;
    std::fs::rename(&x, &dest).map_err(|e| Error::io(dest.display(), &e))?;
    let _ = fsx::remove_all(&stage);
    Ok((dest, entry.to_owned()))
}

/// What an install or update did to one module.
#[derive(Debug, Clone)]
pub struct ModuleReport {
    pub name: String,
    pub version: String,
    pub previous: Option<String>,
    pub unchanged: bool,
    pub engine: EngineStep,
}

impl ModuleReport {
    pub fn json(&self) -> Value {
        json!({
            "name": self.name,
            "version": self.version,
            "previous": self.previous,
            "unchanged": self.unchanged,
            "runtime": self.engine.json(),
            // Its name before.
            "engine": self.engine.json(),
        })
    }
}

/// Installs (or updates to) `m` under `policy`, committing the state.
pub fn install_module(
    r: &mut Run,
    txn: &mut Txn,
    m: &ModuleManifest,
    policy: Policy,
    yes: bool,
) -> Result<ModuleReport> {
    let ctx = r.ctx;
    let t0 = Instant::now();
    let title = manifest::title(&m.name);
    m.target(&ctx.platform.module_targets()?)?;
    let req = solver::requirement(&needs(&txn.state, Some(&m.name), Some(m))?)?;
    let current = txn.state.modules.get(&m.name).cloned();
    let unchanged = current.as_ref().is_some_and(|c| {
        c.version == m.version
            && crate::dispatch::installed_path(ctx, &txn.state, &m.name)
                .ok()
                .flatten()
                .is_some_and(|(p, _)| p.is_file())
    });
    let mut step = ensure_engine(r, txn, req.as_ref(), policy)?;
    let (created, entry) = if unchanged {
        (
            None,
            current.as_ref().map(|c| c.entry.clone()).unwrap_or_default(),
        )
    } else {
        match place_module(r, txn, m) {
            Ok((d, e)) => (Some(d), e),
            Err(e) => {
                if let Some(d) = &step.created {
                    let _ = fsx::remove_all(d);
                }
                return Err(e);
            }
        }
    };
    if let Err(e) = activate_engine(r, &mut step, yes, false) {
        if let Some(d) = &created {
            let _ = fsx::remove_all(d);
        }
        return Err(e);
    }
    txn.state.engine = step.after.clone().or(txn.state.engine.take());
    txn.state.modules.insert(
        m.name.clone(),
        ModuleState {
            version: m.version.clone(),
            summary: m.summary.clone(),
            entry,
            doctor: m.doctor,
            engine: state::EngineReq {
                api: m.engine.api,
                min: m.engine.min.clone(),
                extra: m.engine.extra.clone(),
            },
            installed_at: if unchanged {
                current
                    .as_ref()
                    .map(|c| c.installed_at.clone())
                    .unwrap_or_default()
            } else {
                state::now_rfc3339()
            },
            extra: current.as_ref().map(|c| c.extra.clone()).unwrap_or_default(),
        },
    );
    txn.save(ctx)?;
    let previous = current.map(|c| c.version);
    if let Some(p) = previous.as_deref().filter(|p| *p != m.version) {
        let _ = fsx::remove_all(&ctx.root.module_version_dir(&m.name, p));
    }
    prune_engines(ctx, &txn.state);
    if unchanged {
        r.ui.success(&format!("{title} {} is already installed", m.version), None);
    } else {
        let verb = match &previous {
            Some(p) => format!("updated from {p}"),
            None => "installed".to_owned(),
        };
        r.ui.success(&format!("{title} {} {verb}", m.version), Some(t0.elapsed()));
    }
    Ok(ModuleReport {
        name: m.name.clone(),
        version: m.version.clone(),
        previous,
        unchanged,
        engine: step,
    })
}

pub fn run(r: &mut Run, a: &InstallArgs) -> Result<u8> {
    let specs = a
        .modules
        .iter()
        .map(|s| parse_spec(s))
        .collect::<Result<Vec<_>>>()?;
    let mut txn = Txn::begin(r.ctx)?;
    r.ui.header(&r.ctx.version);
    let mut reports = Vec::new();
    for s in &specs {
        let sp = r.ui.spin(&format!("Looking up {}…", s.known.title));
        let m = txn.releases(r.ctx).module(s.known, s.version.as_deref());
        sp.finish();
        let m = m?;
        reports.push(install_module(r, &mut txn, &m, Policy::KeepIfSatisfied, a.yes)?);
    }
    if let Some(l) = old_vm::left(r.ctx, &txn.state) {
        r.ui.warning(&l);
    }
    if r.global.json {
        r.json(&json!({
            "schema": "propel.install/v1",
            "modules": reports.iter().map(ModuleReport::json).collect::<Vec<_>>(),
        }));
    } else {
        r.ui.end_block();
        for rep in &reports {
            r.ui.hint(&format!("Next: 'propel {} --help'", rep.name));
        }
        r.ui.end_view();
    }
    Ok(0)
}

#[cfg(test)]
mod tests;
