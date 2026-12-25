//! `propel <module> <args...>`: finds the module's program and hands the process over to it
//! (spec §3.3).
//!
//! **Resolution**, for a name of `[a-z0-9_-]` that is no built-in command:
//! 1. `PROPEL_MODULE_<NAME>` (upper case, `-` as `_`): a developer's build; it must be an
//!    executable file.
//! 2. The installed module (`installed.json`): `<root>/modules/<name>/<version>/<entry>`.
//! 3. `propel-<name>` in an absolute `PATH` entry ([`search_dirs`]: empty and relative entries
//!    such as `.` are skipped, so the working directory never decides what runs; on Windows
//!    `.exe`, `.cmd` and `.bat` only).
//! 4. Otherwise: a first-party module gets "not installed, run 'propel install <name>'" (or,
//!    before its first release, "isn't available yet"); any other name the closest command as
//!    a suggestion.
//!
//! **`run` is an alias** ([`RUN`]): `propel run <args...>` is `propel box run <args...>`, the
//! `box` module ([`RUN_MODULE`], resolved as above) run with `run` put before the arguments,
//! which are passed on untouched (`--help`, `--json` and `-- <cmd>` included: only global flags
//! given *before* `run` are `propel`'s, as for any module). Without a `box` module it is
//! "`propel run` requires the `box` module, run 'propel install box'". `run` is reserved: no
//! module, `PROPEL_MODULE_RUN` or `propel-run` on `PATH` is ever run for it.
//!
//! **`engine` is blocked**: `propel engine ...` is `invalid_argument` ("unrecognized
//! subcommand") whatever is on `PATH` or in `<root>/engine/`. The engine is an implementation
//! detail, never a command.
//!
//! **Engine resolution** (for the front door and the `PROPEL_ENGINE` modules get):
//! `PROPEL_ENGINE`, else the active engine in `installed.json`, else `propel-engine` on `PATH`
//! (only when no managed engine is installed).
//!
//! [`module_overrides`] lists the `PROPEL_MODULE_*` variables resolution would honor (for
//! `doctor`): not `PROPEL_MODULE_ENGINE`, a built-in's, or one that names no module.
//!
//! **Handoff** (through [`Ctx::exec`], which tests replace): on Unix the module replaces `propel`
//! (`exec`): its signals, terminal and exit status are its own. On Windows `propel` ignores Ctrl-C
//! (`SetConsoleCtrlHandler`), waits, and exits with the module's 32-bit exit code. The module's
//! environment is this one plus exactly [`HANDOFF_VARS`] (`PROPEL_BIN`, `PROPEL_ENGINE`,
//! `PROPEL_HOME`, `PROPEL_HOST`, `PROPEL_JSON`, `PROPEL_QUIET` and `PROPEL_VERBOSE`), each removed
//! when it has no value, so a module that runs `propel` again doesn't pass its own flags on.
//! `PROPEL_HOST` is `--host`, else the one in the environment.

use crate::cli::Global;
use crate::ctx::{Ctx, Env, Os};
use crate::error::{Error, Result};
use crate::manifest;
use crate::paths::{join_entry, valid_module_name, validate_version};
use crate::state::Installed;
use clap::error::{ContextKind, ContextValue};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The top-level commands `propel` owns: no module can have their names.
pub const BUILTINS: &[&str] = &[
    "install",
    "update",
    "uninstall",
    "config",
    "doctor",
    "version",
    "status",
    "stop",
    "prune",
    "help",
    RUN,
];
/// `propel run …`: the alias for `propel box run …`.
pub const RUN: &str = "run";
/// The module `propel run` runs (as `<module> run …`).
pub const RUN_MODULE: &str = "box";
/// The name no module may have.
pub const BLOCKED: &str = "engine";

/// Whether `name` is `propel`'s own (a built-in, `run`, `engine`): never a module, an override
/// (`PROPEL_MODULE_<NAME>`) or an entry of `installed.json`.
pub fn reserved(name: &str) -> bool {
    name == BLOCKED || BUILTINS.contains(&name)
}

/// The variables a module gets (and nothing else from `propel`).
pub const HANDOFF_VARS: [&str; 7] = [
    "PROPEL_BIN",
    "PROPEL_ENGINE",
    "PROPEL_HOME",
    "PROPEL_HOST",
    "PROPEL_JSON",
    "PROPEL_QUIET",
    "PROPEL_VERBOSE",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineSource {
    /// `PROPEL_ENGINE`.
    Override,
    /// The active engine under `<root>/engine/`.
    Managed,
    /// `propel-engine` on `PATH`.
    Path,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineBin {
    pub path: PathBuf,
    pub source: EngineSource,
}

/// The engine `propel` and its modules use; `None` when there is none.
pub fn resolve_engine(ctx: &Ctx, state: Option<&Installed>) -> Option<EngineBin> {
    if let Some(p) = ctx.env.non_empty("PROPEL_ENGINE") {
        return Some(EngineBin {
            path: PathBuf::from(p),
            source: EngineSource::Override,
        });
    }
    if let Some(e) = state.and_then(|s| s.engine.as_ref()) {
        return Some(EngineBin {
            path: ctx.root.engine_exe(&e.active, &ctx.platform),
            source: EngineSource::Managed,
        });
    }
    find_on_path(ctx, "propel-engine").map(|path| EngineBin {
        path,
        source: EngineSource::Path,
    })
}

/// The directories of `PATH` value `path` a program is looked up in: its absolute entries.
pub fn search_dirs(path: &OsStr) -> impl Iterator<Item = PathBuf> + '_ {
    std::env::split_paths(path).filter(|d| d.is_absolute())
}

/// The first runnable `program` in an absolute `PATH` entry.
pub fn find_on_path(ctx: &Ctx, program: &str) -> Option<PathBuf> {
    let path = ctx.env.get("PATH")?;
    let names: Vec<String> = match ctx.platform.os {
        Os::Windows => ["exe", "cmd", "bat"]
            .iter()
            .map(|e| format!("{program}.{e}"))
            .collect(),
        _ => vec![program.to_owned()],
    };
    search_dirs(path).find_map(|d| {
        names
            .iter()
            .map(|n| d.join(n))
            .find(|p| crate::fsx::is_executable(p))
    })
}

/// Where module `name` came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModuleBin {
    Override(PathBuf),
    Installed { path: PathBuf, version: String },
    OnPath(PathBuf),
}

impl ModuleBin {
    pub fn path(&self) -> &Path {
        match self {
            ModuleBin::Override(p) | ModuleBin::OnPath(p) | ModuleBin::Installed { path: p, .. } => p,
        }
    }
}

const OVERRIDE_PREFIX: &str = "PROPEL_MODULE_";

/// `PROPEL_MODULE_<NAME>` for module `name`.
pub fn override_var(name: &str) -> String {
    format!("{OVERRIDE_PREFIX}{}", name.to_ascii_uppercase().replace('-', "_"))
}

/// The non-empty `PROPEL_MODULE_<NAME>` variables in `env` that some `propel <name>` would
/// honor, sorted: `(variable, value)`.
pub fn module_overrides(env: &Env) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = env
        .iter()
        .filter_map(|(k, v)| {
            let k = k.to_str()?;
            let upper = if cfg!(windows) {
                k.to_ascii_uppercase()
            } else {
                k.to_owned()
            };
            let name = upper.strip_prefix(OVERRIDE_PREFIX)?.to_ascii_lowercase();
            let honored = valid_module_name(&name) && !reserved(&name) && override_var(&name) == upper;
            (honored && !v.is_empty()).then(|| (k.to_owned(), v.to_string_lossy().into_owned()))
        })
        .collect();
    out.sort();
    out
}

/// The installed module `name`'s program (validated: a tampered state can't point outside).
pub fn installed_path(ctx: &Ctx, state: &Installed, name: &str) -> Result<Option<(PathBuf, String)>> {
    let Some(m) = state.modules.get(name) else {
        return Ok(None);
    };
    validate_version(&m.version)?;
    let path = join_entry(&ctx.root.module_version_dir(name, &m.version), &m.entry)?;
    Ok(Some((path, m.version.clone())))
}

/// The program `propel <name>` runs; `None` when no module is called that.
pub fn resolve_module(ctx: &Ctx, state: &Result<Installed>, name: &str) -> Result<Option<ModuleBin>> {
    let var = override_var(name);
    if let Some(p) = ctx.env.non_empty(&var) {
        let p = PathBuf::from(p);
        if !crate::fsx::is_executable(&p) {
            return Err(
                Error::unsupported(format!("{var}={} is not an executable file", p.display()))
                    .with_hint(format!("fix it, or unset {var} to use the installed module")),
            );
        }
        return Ok(Some(ModuleBin::Override(p)));
    }
    let state = state.as_ref().map_err(Clone::clone)?;
    if let Some((path, version)) = installed_path(ctx, state, name)? {
        if !path.is_file() {
            return Err(Error::not_found(format!(
                "{} {version} is installed, but {} is missing",
                manifest::title(name),
                path.display()
            ))
            .with_hint(format!("Reinstall it: 'propel install {name}'")));
        }
        return Ok(Some(ModuleBin::Installed { path, version }));
    }
    Ok(find_on_path(ctx, &format!("propel-{name}")).map(ModuleBin::OnPath))
}

/// The handoff environment for a module (`None`: removed).
pub fn handoff_env(
    ctx: &Ctx,
    global: &Global,
    engine: Option<&Path>,
) -> [(&'static str, Option<OsString>); 7] {
    HANDOFF_VARS.map(|k| {
        let v: Option<OsString> = match k {
            "PROPEL_BIN" => ctx.exe.clone().map(Into::into),
            "PROPEL_ENGINE" => engine.map(|p| p.as_os_str().to_owned()),
            "PROPEL_HOME" => Some(ctx.root.path().as_os_str().to_owned()),
            "PROPEL_HOST" => global.host.as_ref().map(Into::into),
            "PROPEL_JSON" => global.json.then(|| "1".into()),
            "PROPEL_QUIET" => global.quiet.then(|| "1".into()),
            "PROPEL_VERBOSE" => (global.verbose > 0).then(|| global.verbose.to_string().into()),
            other => unreachable!("{other} is a handoff variable without a value"),
        };
        (k, v)
    })
}

/// The command that runs `program` with `args` as module.
pub fn command(
    ctx: &Ctx,
    global: &Global,
    engine: Option<&Path>,
    program: &Path,
    args: &[OsString],
) -> Command {
    let mut c = Command::new(program);
    c.args(args);
    for (k, v) in handoff_env(ctx, global, engine) {
        match v {
            Some(v) => c.env(k, v),
            None => c.env_remove(k),
        };
    }
    c
}

/// No command is called `name`: the closest built-in or installed module as the hint.
pub fn unrecognized(name: &str, state: Option<&Installed>) -> Error {
    let modules = state
        .map(|s| s.modules.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    let names: std::collections::BTreeSet<String> = BUILTINS
        .iter()
        .map(|b| (*b).to_owned())
        .chain(modules)
        .chain(manifest::released_names().into_iter().map(str::to_owned))
        .collect();
    let similar = clap::Command::new("propel")
        .disable_help_subcommand(true)
        .subcommands(names.into_iter().map(clap::Command::new))
        .try_get_matches_from([OsStr::new("propel"), OsStr::new(name)])
        .err()
        .and_then(|e| match e.get(ContextKind::SuggestedSubcommand) {
            Some(ContextValue::Strings(s)) => s.last().cloned(),
            _ => None,
        });
    let hint = similar.map_or_else(
        || "see `propel --help`".to_owned(),
        |s| format!("did you mean `propel {s}`?"),
    );
    Error::invalid(format!("unrecognized subcommand '{name}'")).with_hint(hint)
}

/// What `propel <args...>` runs, ready to go: the module's command.
pub fn prepare(ctx: &Ctx, global: &Global, state: &Result<Installed>, args: &[OsString]) -> Result<Command> {
    let (name, rest) = args
        .split_first()
        .ok_or_else(|| Error::internal("a module without a name"))?;
    if name == RUN {
        let Some(bin) = resolve_module(ctx, state, RUN_MODULE)? else {
            return Err(
                Error::invalid(format!("`propel {RUN}` requires the `{RUN_MODULE}` module"))
                    .with_hint(format!("Run 'propel install {RUN_MODULE}' to install it")),
            );
        };
        // `args` is already `run <args...>`, as `propel-box` takes it.
        return Ok(module_command(ctx, global, state, &bin, args));
    }
    let lossy = name.to_string_lossy();
    let name = match name.to_str() {
        Some(n) if valid_module_name(n) && !reserved(n) => n,
        _ => return Err(unrecognized(&lossy, state.as_ref().ok())),
    };
    let Some(bin) = resolve_module(ctx, state, name)? else {
        if let Some(k) = manifest::known(name) {
            k.available()?;
            return Err(Error::invalid(format!("`propel {name}` is not installed"))
                .with_hint(format!("Run 'propel install {name}' to install it")));
        }
        return Err(unrecognized(name, state.as_ref().ok()));
    };
    Ok(module_command(ctx, global, state, &bin, rest))
}

/// `bin` run with `args`, handed the engine and the handoff environment.
fn module_command(
    ctx: &Ctx,
    global: &Global,
    state: &Result<Installed>,
    bin: &ModuleBin,
    args: &[OsString],
) -> Command {
    let engine = resolve_engine(ctx, state.as_ref().ok());
    command(
        ctx,
        global,
        engine.as_ref().map(|e| e.path.as_path()),
        bin.path(),
        args,
    )
}

/// Runs the module `args` names in place of this process. Returns only when it can't.
pub fn run(ctx: &Ctx, global: &Global, state: &Result<Installed>, args: &[OsString]) -> Error {
    match prepare(ctx, global, state, args) {
        Ok(mut c) => {
            let e = (ctx.exec)(&mut c);
            Error::unsupported(format!("can't run {}: {e}", Path::new(c.get_program()).display()))
        }
        Err(e) => e,
    }
}

/// Replaces this process with `c` (Unix); returns only when it can't.
#[cfg(unix)]
pub fn exec(c: &mut Command) -> std::io::Error {
    use std::io::Write;
    use std::os::unix::process::CommandExt;
    let _ = std::io::stdout().flush();
    c.exec()
}

/// Runs `c` and exits with its exit code, Ctrl-C left to it (Windows); returns only when it
/// can't start.
#[cfg(windows)]
pub fn exec(c: &mut Command) -> std::io::Error {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(handler: Option<unsafe extern "system" fn(u32) -> i32>, add: i32) -> i32;
    }
    /// Handled, so this process outlives a Ctrl-C the module gets too.
    unsafe extern "system" fn leave_to_module(_: u32) -> i32 {
        1
    }
    // SAFETY: the handler only returns, and lives as long as the program. Children don't
    // inherit it.
    unsafe {
        SetConsoleCtrlHandler(Some(leave_to_module), 1);
    }
    match c.status() {
        // Not through `run`'s `u8`: a Windows exit code has 32 bits.
        #[allow(
            clippy::disallowed_methods,
            reason = "the module's own 32-bit exit code, passed through"
        )]
        Ok(s) => std::process::exit(s.code().unwrap_or(1)),
        Err(e) => e,
    }
}

#[cfg(test)]
mod tests;
