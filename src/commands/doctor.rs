//! `propel doctor [--json]` (spec §3.4): one check list over three layers. Exit 0 when nothing
//! fails (warnings included), 1 when a check fails, and if the runtime can't be reached, the exit code that
//! every module ends with then (13; 14 if `--host` or `PROPEL_HOST` isn't an address).
//!
//! 1. **Platform:** `installed.json` reads; `<root>/bin` is on `PATH` (however spelled: symlinks
//!    resolved); on Unix with `<root>/bin/propel` there (a custom home too: paths.rs), a new
//!    non-interactive `$SHELL` finds this `propel` (`profiles::fresh_shell`: `zsh -c`, `fish -c`
//!    (with `XDG_CONFIG_HOME`), or `-l -c` for bash, sh, dash and ksh, with a minimal environment
//!    and the system PATH; no row for another shell or without `SHELL`), else
//!    a warning with the line for the file that shell reads (also when it finds another `propel`
//!    first, doesn't answer within 5 s or can't start); the active engine satisfies every
//!    module's `(api, min)`; `PROPEL_ENGINE` and the `PROPEL_MODULE_*` overrides dispatch honors
//!    (not `PROPEL_MODULE_ENGINE`, a built-in's or an invalid name's), as info.
//! 2. **Runtime:** `<engine> doctor --json` (its rows, remedies in `propel` terms) and
//!    `<engine> connect --no-start --json`, which never wakes a sleeping VM or daemon. It asks the runtime
//!    that every module will: the one that `--host` or `PROPEL_HOST` names, if any. Nothing starts that one,
//!    so it has to run (servers.rs `look`). One reached over the network is on another machine, or in a VM,
//!    so what `<engine> doctor` says of this machine doesn't count for it.
//! 3. **Modules:** each module installed with `"doctor": true` runs `<entry> --doctor --json`
//!    (10 s at most, with the handoff environment). Its stdout is `{"checks": [...]}` of rows
//!    shaped as the engine's: `{id, title, status: pass|warn|fail|skip, summary, fix?, detail?}`
//!    (`docs/module-contract.md`).
//!
//! Every text a row takes from the engine or a module (summary, fix, detail) is put in `propel`
//! terms (`engine::translate`).
//!
//! `--json` prints `{"schema": "propel.cli-doctor/v1", "ok", "checks": [{layer, id, title,
//! status, summary, fix?, detail?}]}`; `status` adds `info` to the engine's values.

use super::Run;
use crate::ctx::Os;
use crate::dispatch::{self, EngineSource, ModuleBin, resolve_engine, resolve_module};
use crate::engine::{self, Engine, translate};
use crate::error::{Error, Result, code};
use crate::fsx;
use crate::manifest;
use crate::paths::validate_version;
use crate::process::Cmd;
use crate::profiles;
use crate::servers;
use crate::solver;
use crate::state::Installed;
use serde::Serialize;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pass,
    Warn,
    Fail,
    Info,
    Skip,
}

impl Status {
    fn parse(s: &str) -> Status {
        match s {
            "pass" => Status::Pass,
            "warn" => Status::Warn,
            "fail" => Status::Fail,
            "info" => Status::Info,
            _ => Status::Skip,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub layer: String,
    pub id: String,
    pub title: String,
    pub status: Status,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

fn row(layer: &str, id: &str, title: &str, status: Status, summary: impl Into<String>) -> Row {
    Row {
        layer: layer.to_owned(),
        id: id.to_owned(),
        title: title.to_owned(),
        status,
        summary: summary.into(),
        fix: None,
        detail: None,
    }
}

impl Row {
    fn fix(mut self, f: impl Into<String>) -> Row {
        self.fix = Some(f.into());
        self
    }
}

/// A row from another layer's `{id, title, status, summary, fix?, detail?}`.
fn foreign(layer: &str, v: &Value) -> Row {
    let s = |k: &str| v.get(k).and_then(Value::as_str);
    Row {
        layer: layer.to_owned(),
        id: s("id").unwrap_or("check").to_owned(),
        title: s("title").or(s("id")).unwrap_or("Check").to_owned(),
        status: Status::parse(s("status").unwrap_or("")),
        summary: translate(s("summary").unwrap_or("")),
        fix: s("fix").map(translate),
        detail: s("detail").map(translate),
    }
}

fn platform(r: &Run, state: &Result<Installed>) -> Vec<Row> {
    let ctx = r.ctx;
    let mut rows = Vec::new();
    let st = match state {
        Ok(s) => {
            let n = s.modules.len();
            rows.push(row(
                "platform",
                "state",
                "Install state",
                Status::Pass,
                match n {
                    0 => "no modules installed".to_owned(),
                    1 => "1 module installed".to_owned(),
                    n => format!("{n} modules installed"),
                },
            ));
            Some(s)
        }
        Err(e) => {
            rows.push(
                row(
                    "platform",
                    "state",
                    "Install state",
                    Status::Fail,
                    e.message.clone(),
                )
                .fix(e.hint.clone().unwrap_or_default()),
            );
            None
        }
    };
    let bin = ctx.root.bin();
    if bin.is_dir() {
        // However PATH spells it: `<root>` found from this `propel` is spelled as its link was.
        let real = std::fs::canonicalize(&bin).ok();
        let on_path = ctx
            .env
            .get("PATH")
            .is_some_and(|p| std::env::split_paths(p).any(|d| fsx::same_path(&d, &bin, real.as_deref())));
        rows.push(if on_path {
            row(
                "platform",
                "path",
                "PATH",
                Status::Pass,
                format!("{} is on PATH", bin.display()),
            )
        } else {
            row(
                "platform",
                "path",
                "PATH",
                Status::Warn,
                format!("{} is not on PATH", bin.display()),
            )
            .fix(format!(
                "add {} to PATH (the installer does it for new shells)",
                bin.display()
            ))
        });
        if ctx.platform.os != Os::Windows {
            rows.extend(new_shell_row(r, &bin));
        }
    }
    if let Some(s) = st
        && !s.modules.is_empty()
    {
        rows.push(compat(r, s));
    }
    if let Some(p) = ctx.env.non_empty("PROPEL_ENGINE") {
        rows.push(row(
            "platform",
            "override.engine",
            "PROPEL_ENGINE",
            Status::Info,
            format!("the runtime is {}", std::path::Path::new(p).display()),
        ));
    }
    let overrides = dispatch::module_overrides(&ctx.env);
    for o in overrides {
        rows.push(row(
            "platform",
            "override.module",
            &o.var,
            Status::Info,
            format!("runs {}", o.program),
        ));
    }
    rows
}

/// Whether a new non-interactive `$SHELL` finds `<bin>/propel`.
fn new_shell_row(r: &Run, bin: &Path) -> Option<Row> {
    let ctx = r.ctx;
    let ours = bin.join("propel");
    if !fsx::is_executable(&ours) {
        return None;
    }
    let shell = profiles::fresh_shell(&ctx.env, bin)?;
    let how = &shell.how;
    let row = |status, summary: String| row("platform", "path.shell", "Scripts and agents", status, summary);
    let o = match ctx.runner.run(&shell.cmd, &mut |_| {}) {
        Ok(o) if o.timed_out => {
            let secs = profiles::FRESH_SHELL_TIMEOUT.as_secs();
            return Some(row(
                Status::Warn,
                format!("a new `{how}` didn't answer within {secs}s"),
            ));
        }
        Ok(o) => o,
        Err(e) => return Some(row(Status::Warn, format!("couldn't start a new `{how}`: {e}"))),
    };
    // `command -v`'s answer: a path, or the name for an alias or a function; a profile may print
    // other lines around it.
    let stdout = o.stdout_str();
    let found = if o.success() {
        stdout
            .lines()
            .map(str::trim)
            .rfind(|l| *l == "propel" || l.ends_with("/propel") || l.starts_with("alias propel="))
    } else {
        None
    };
    Some(match found {
        None => row(
            Status::Warn,
            format!("a new `{how}` doesn't find propel, so scripts and coding agents can't run it"),
        )
        .fix(shell.fix),
        Some(p)
            if Path::new(p).is_absolute()
                && std::fs::canonicalize(p).ok() != std::fs::canonicalize(&ours).ok() =>
        {
            row(
                Status::Warn,
                format!("a new `{how}` runs {p}, not {}", ours.display()),
            )
            .fix(shell.fix)
        }
        Some(_) => row(Status::Pass, format!("a new `{how}` finds propel")),
    })
}

/// The active engine against every module's needs.
fn compat(r: &Run, s: &Installed) -> Row {
    let title = "Compatibility";
    if r.ctx.env.non_empty("PROPEL_ENGINE").is_some() {
        return row(
            "platform",
            "compat",
            title,
            Status::Info,
            "not checked: PROPEL_ENGINE replaces the runtime",
        );
    }
    let Some(e) = &s.engine else {
        return row(
            "platform",
            "compat",
            title,
            Status::Fail,
            "no Propel runtime is installed",
        )
        .fix("propel update runtime");
    };
    let checked = crate::commands::install::needs(s, None, None)
        .and_then(|n| solver::requirement(&n))
        .and_then(|req| Ok((req, validate_version(&e.active)?)));
    let (req, version) = match checked {
        Ok(x) => x,
        Err(err) => return row("platform", "compat", title, Status::Fail, err.message).fix("propel update"),
    };
    let active = solver::Engine { version, api: e.api };
    match req.filter(|q| !active.satisfies(Some(q))) {
        None => row(
            "platform",
            "compat",
            title,
            Status::Pass,
            format!("Propel runtime {} serves every module", e.active),
        ),
        Some(req) => row(
            "platform",
            "compat",
            title,
            Status::Fail,
            format!(
                "{} needs Propel runtime {} or newer (API {}); {} (API {}) is active",
                manifest::title(&req.by),
                req.min,
                req.api,
                e.active,
                e.api
            ),
        )
        .fix("propel update"),
    }
}

/// The runtime's rows, and the exit code of what is wrong if it can't be reached.
fn runtime(r: &Run, state: &Result<Installed>) -> (Vec<Row>, Option<u8>) {
    let ctx = r.ctx;
    let host = r.global.host.as_deref();
    let Some(bin) = resolve_engine(ctx, state.as_ref().ok()) else {
        let not = |status, what: String| row("runtime", "installed", "Propel runtime", status, what);
        return match host {
            None => {
                let what = "not installed (it comes with the first module)".to_owned();
                (vec![not(Status::Info, what)], None)
            }
            Some(h) => {
                let from = r.global.host_from();
                let what = format!("not installed here, and without it nothing can ask {h} (from {from})");
                let e = Error::unsupported(what);
                let code = e.exit_code();
                let fix = "propel install dev, or propel install box";
                (vec![not(Status::Fail, e.message).fix(fix)], Some(code))
            }
        };
    };
    if bin.source == EngineSource::Managed && !bin.path.is_file() {
        let rows = vec![
            row(
                "runtime",
                "installed",
                "Propel runtime",
                Status::Fail,
                format!("{} is missing", bin.path.display()),
            )
            .fix("propel update runtime"),
        ];
        return (rows, None);
    }
    let engine = || Engine::new(ctx, &bin.path).host(host);
    let found = servers::look(r, engine());
    let mut rows = Vec::new();
    // What the runtime needs of a machine, it needs of its own.
    let elsewhere = host.filter(|h| !h.starts_with("unix:"));
    let checks = elsewhere.is_none().then(|| engine().doctor());
    match checks {
        // An address that isn't one is said below.
        None if found.as_ref().is_err_and(|e| e.code == code::INVALID_ARGUMENT) => {}
        None => rows.push(row(
            "runtime",
            "doctor",
            "Runtime checks",
            Status::Skip,
            "not run, as they are about this machine and the runtime is reached over the network",
        )),
        Some(Err(e)) if e.code == code::INVALID_ARGUMENT && found.is_err() => {}
        Some(Ok(rep)) => {
            for c in rep["checks"].as_array().into_iter().flatten() {
                rows.push(foreign("runtime", c));
            }
        }
        Some(Err(err)) => rows.push(
            row(
                "runtime",
                "doctor",
                "Runtime checks",
                Status::Fail,
                format!("couldn't run: {}", err.message),
            )
            .fix(err.hint.unwrap_or_else(|| "propel update runtime".to_owned())),
        ),
    }
    let unusable = found.as_ref().err().map(Error::exit_code);
    rows.push(match found {
        Ok(c) if c.running => row(
            "runtime",
            "connect",
            "Propel runtime",
            Status::Pass,
            format!(
                "{} running ({})",
                c.engine.version,
                c.backend.unwrap_or_else(|| "unknown backend".to_owned())
            ),
        ),
        Ok(c) => row(
            "runtime",
            "connect",
            "Propel runtime",
            Status::Pass,
            format!("{} asleep: it starts when needed", c.engine.version),
        ),
        Err(err) => {
            let status = match err.code.as_str() {
                // An update can bring the one on this machine in step, but not one that was named.
                code::VERSION_MISMATCH | "unauthorized" if host.is_none() => Status::Warn,
                _ => Status::Fail,
            };
            // Who reads this has just run what `DOCTOR` says.
            let hint = err.hint.filter(|h| h != engine::DOCTOR);
            let fix = hint.unwrap_or_else(|| {
                let fix = if err.message.starts_with(engine::HANGS) {
                    "propel runtime stop (it starts again when needed; 'propel runtime logs' may show why)"
                } else {
                    "propel update runtime"
                };
                fix.to_owned()
            });
            row("runtime", "connect", "Propel runtime", status, err.message).fix(fix)
        }
    });
    let failed = rows.last().is_some_and(|x| x.status == Status::Fail);
    (rows, unusable.filter(|_| failed))
}

/// Module `name`'s own checks.
fn module(r: &Run, state: &Result<Installed>, name: &str) -> Vec<Row> {
    let ctx = r.ctx;
    let layer = format!("module:{name}");
    let title = manifest::title(name);
    let bin = match resolve_module(ctx, state, name) {
        Ok(Some(ModuleBin::Installed { path, .. } | ModuleBin::Override(path) | ModuleBin::OnPath(path))) => {
            path
        }
        Ok(None) => {
            return vec![
                row(&layer, "installed", &title, Status::Fail, "not found")
                    .fix(format!("propel install {name}")),
            ];
        }
        Err(e) => {
            return vec![
                row(&layer, "installed", &title, Status::Fail, e.message)
                    .fix(e.hint.unwrap_or_else(|| format!("propel install {name}"))),
            ];
        }
    };
    let engine = resolve_engine(ctx, state.as_ref().ok());
    let mut cmd = Cmd::new(&bin)
        .args(["--doctor", "--json"])
        .timeout(ctx.module_timeout);
    for (k, v) in dispatch::handoff_env(ctx, r.global, engine.as_ref().map(|e| e.path.as_path())) {
        cmd = cmd.env(k, v);
    }
    let secs = ctx.module_timeout.as_secs();
    let out = match ctx.runner.run(&cmd, &mut |_| {}) {
        Ok(o) if o.timed_out => {
            return vec![row(
                &layer,
                "doctor",
                &title,
                Status::Fail,
                format!("its checks didn't finish within {secs}s"),
            )];
        }
        Ok(o) => o,
        Err(e) => {
            return vec![
                row(
                    &layer,
                    "doctor",
                    &title,
                    Status::Fail,
                    format!("can't run {}: {e}", bin.display()),
                )
                .fix(format!("propel install {name}")),
            ];
        }
    };
    let checks = serde_json::from_slice::<Value>(&out.stdout)
        .ok()
        .and_then(|v| v.get("checks").and_then(Value::as_array).cloned());
    match checks {
        Some(cs) if !cs.is_empty() => cs.iter().map(|c| foreign(&layer, c)).collect(),
        Some(_) if out.success() => vec![row(&layer, "doctor", &title, Status::Pass, "ready")],
        _ => vec![
            row(
                &layer,
                "doctor",
                &title,
                Status::Warn,
                match out.code {
                    Some(c) => format!("its checks gave no report (exit {c})"),
                    None => "its checks gave no report".to_owned(),
                },
            )
            .fix(format!("propel update {name}")),
        ],
    }
}

fn render(r: &mut Run, heading: &str, rows: &[Row]) {
    if rows.is_empty() {
        return;
    }
    r.ui.subtitle(heading);
    let style = r.ui.style;
    for x in rows {
        let line = if x.summary.is_empty() {
            x.title.clone()
        } else {
            // Its other lines, if it has any, under the title.
            let summary = x.summary.split('\n').map(|l| style.dim(l));
            format!("{}  {}", x.title, summary.collect::<Vec<_>>().join("\n     "))
        };
        match x.status {
            Status::Pass => r.ui.row(&style.success(&line, None)),
            Status::Warn => r.ui.row(&style.warning(&line)),
            Status::Fail => r.ui.row(&style.error(&line)),
            Status::Info => r.ui.info(&x.title, &x.summary),
            Status::Skip => r.ui.status(&format!("{}: {}", x.title, x.summary)),
        }
        if matches!(x.status, Status::Warn | Status::Fail)
            && let Some(f) = &x.fix
            && !f.is_empty()
        {
            r.ui.status(f);
        }
        if r.global.verbose > 0
            && let Some(d) = &x.detail
        {
            r.ui.status(d);
        }
    }
}

pub fn run(r: &mut Run, state: &Result<Installed>) -> Result<u8> {
    r.ui.header(&r.ctx.version);
    let sp = r.ui.spin("Checking…");
    let plat = platform(r, state);
    let (rt, unusable) = runtime(r, state);
    let mut mods: Vec<(String, Vec<Row>)> = Vec::new();
    if let Ok(s) = state {
        for (n, m) in &s.modules {
            if m.doctor {
                mods.push((n.clone(), module(r, state, n)));
            }
        }
    }
    sp.finish();
    let all: Vec<&Row> = plat
        .iter()
        .chain(&rt)
        .chain(mods.iter().flat_map(|(_, m)| m))
        .collect();
    let failed = all.iter().filter(|x| x.status == Status::Fail).count();
    if r.global.json {
        r.json(&json!({ "schema": "propel.cli-doctor/v1", "ok": failed == 0, "checks": all }));
    } else {
        render(r, "Platform", &plat);
        render(r, "Runtime", &rt);
        for (n, rows) in &mods {
            render(r, &manifest::title(n), rows);
        }
        r.ui.end_block();
        let style = r.ui.style;
        r.ui.row(&match failed {
            0 => style.success("Propel is ready", None),
            1 => style.error("1 check failed"),
            n => style.error(&format!("{n} checks failed")),
        });
        r.ui.end_view();
    }
    Ok(match failed {
        0 => 0,
        _ => unusable.unwrap_or(1),
    })
}

#[cfg(test)]
mod tests;
