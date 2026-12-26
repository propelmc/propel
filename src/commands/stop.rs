//! `propel stop NAME | --all [--yes] [--json]`: ends servers, whoever started them.
//!
//! `NAME` is a server's name or id. A box ends without a question, as with `propel box stop`; a server that
//! somebody else works with (another program) only after one. `--all` ends those of Propel's modules, also of
//! one that isn't installed any more, and leaves other programs' alone. It never wakes a runtime: where none
//! is awake, nothing runs.
//!
//! **No server ends under a `propel dev` session**: only the session can save its world, and `propel dev stop`
//! has it do that. So `--all` leaves every server of `propel dev` and names the sessions, and `NAME` is refused
//! while its session runs or may (`in_use`; sessions.rs), looked up once more right before the end. A server
//! that no session is listed for ends by its name, after a question that says what is lost: a killed session
//! left it, or an older version runs on it.
//!
//! While the question is open, a reload or a reset may put another server in the place of one. The answer was
//! meant for that one too, so it ends in its stead, once. A session's older server isn't meant: it was there
//! all along, and its next one couldn't be made.
//!
//! `--json` prints `{"schema": "propel.stop/v1", "stopped": [{"id", "name", "owner"}], "left": [...],
//! "sessions": [...]}`: `left` are the servers that `--all` met and left, `sessions` the folders where
//! `propel dev` runs, also without a server. If one can't be stopped, the error's `details` have `stopped` too.

use super::Run;
use crate::cli::StopArgs;
use crate::error::{Error, Result, code};
use crate::paths::Root;
use crate::servers::{self, BOX, DEV, Runtime, Server};
use crate::sessions;
use crate::state::Installed;
use serde_json::{Value, json};

pub fn run(r: &mut Run, a: &StopArgs, state: &Result<Installed>) -> Result<u8> {
    let rt = servers::find(r, state)?;
    let all = rt.as_ref().map_or_else(|| Ok(Vec::new()), |rt| rt.servers())?;
    let (go, left): (Vec<Server>, Vec<Server>) = match &a.name {
        Some(n) => (
            all.into_iter().filter(|s| s.name() == n || s.id == *n).collect(),
            Vec::new(),
        ),
        None => (all.into_iter()).partition(|s| s.is_ours() && s.owner() != Some(DEV)),
    };
    if let Some(n) = a.name.as_ref().filter(|_| go.is_empty()) {
        return Err(Error::not_found(format!("No server is called '{n}'"))
            .with_hint("'propel status' shows what is running"));
    }
    go.iter().try_for_each(|s| not_in_session(&r.ctx.root, s))?;
    let sessions = match a.name {
        Some(_) => Vec::new(),
        // Of one that only may run, the server is named below.
        None => (sessions::find(&r.ctx.root).into_iter())
            .filter(|s| s.runs)
            .collect(),
    };
    r.ui.header(&r.ctx.version);
    if !a.yes
        && let Some(q) = question(&go)
    {
        r.confirm_stop(&q, "--yes")?;
    }
    let mut failed = None;
    let mut stopped = Vec::new();
    for s in &go {
        let Some(rt) = &rt else { break };
        // In the place of one before it.
        if stopped.iter().any(|x: &Server| x.id == s.id) {
            continue;
        }
        match end(&r.ctx.root, rt, s) {
            Ok(Some(s)) => {
                r.ui.success(&format!("Stopped {}", s.name()), None);
                stopped.push(s);
            }
            Ok(None) => r.ui.status(&format!("{} had already ended", s.name())),
            // The others still go.
            Err(e) => {
                failed.get_or_insert(e);
            }
        }
    }
    let list = |v: &[Server]| v.iter().map(view).collect::<Vec<_>>();
    if let Some(e) = failed {
        return Err(e.with_field("stopped", json!(list(&stopped))));
    }
    if r.global.json {
        r.json(&json!({
            "schema": "propel.stop/v1",
            "stopped": list(&stopped),
            "left": list(&left),
            "sessions": sessions.iter().map(|s| &s.project).collect::<Vec<_>>(),
        }));
        return Ok(0);
    }
    if go.is_empty() {
        r.ui.status(if left.is_empty() && sessions.is_empty() {
            "No servers are running"
        } else {
            "Nothing was stopped"
        });
    }
    if let Some(s) = sessions::sentence(&sessions) {
        r.ui.hint(&format!(
            "{s}. 'propel dev stop' there saves its world and ends it"
        ));
    }
    let of_no_session = left.iter().filter(|s| !sessions.iter().any(|x| x.has(s)));
    let (dev, others): (Vec<&Server>, Vec<&Server>) = of_no_session.partition(|s| s.owner() == Some(DEV));
    for (servers, why) in [
        (dev, "a 'propel dev' may still run on them"),
        (others, "other programs started them"),
    ] {
        if !servers.is_empty() {
            let names: Vec<&str> = servers.iter().map(|s| s.name()).collect();
            r.ui.hint(&format!(
                "Left alone, as {why}: {}. 'propel stop NAME' ends one",
                names.join(", ")
            ));
        }
    }
    r.ui.end_view();
    Ok(0)
}

/// An error if a session runs on `s`, or if that can't be told of the one that did.
fn not_in_session(root: &Root, s: &Server) -> Result<()> {
    if s.owner() != Some(DEV) {
        return Ok(());
    }
    let Some(of) = sessions::find(root).into_iter().find(|x| x.has(s)) else {
        return Ok(());
    };
    let (name, place) = (s.name(), of.place());
    let e = if of.runs {
        let m = format!("'propel dev' runs on {name} in {place}, and only it can save the world");
        Error::new(code::IN_USE, m).with_hint("Run 'propel dev stop' in that folder")
    } else {
        let m = format!("'propel dev' may still run on {name} in {place}, and only it can save the world");
        Error::new(code::IN_USE, m).with_hint(format!(
            "If it does, end it with 'propel dev stop'. If not, delete {} and run this again",
            sessions::printable(&of.entry.to_string_lossy())
        ))
    };
    Err(e
        .with_field("project", json!(of.project))
        .with_field("entry", json!(of.entry.to_string_lossy())))
}

/// Ends `s`, or what has taken its place; `None` if neither is there any more.
fn end(root: &Root, rt: &Runtime, s: &Server) -> Result<Option<Server>> {
    let one = |s: &Server| {
        // It may have begun while the question was open.
        not_in_session(root, s)?;
        rt.end(&s.id).map_err(|e| {
            if e.code != code::FLUSH_FAILED {
                return e;
            }
            // In brackets the runtime advises an option that `propel` doesn't have. Why comes after them.
            let why = e.message.split_once("): ").map_or(&*e.message, |(_, why)| why);
            Error::new(
                &e.code,
                format!("{}'s world can't be saved, so it still runs: {why}", s.name()),
            )
        })
    };
    if one(s)? {
        return Ok(Some(s.clone()));
    }
    // Of two the session has the older one, and the other is only being made.
    let now = rt.servers()?.into_iter().filter(|n| n.replaces(s));
    let Some(next) = now.min_by(|a, b| a.since().cmp(b.since())) else {
        return Ok(None);
    };
    Ok(one(&next)?.then_some(next))
}

fn view(s: &Server) -> Value {
    json!({ "id": s.id, "name": s.name(), "owner": s.owner() })
}

/// What to ask before `go` end; nothing if they are all boxes.
fn question(go: &[Server]) -> Option<String> {
    let first = go.iter().find(|s| s.owner() != Some(BOX))?;
    let q = if go.len() == 1 {
        format!("Stop {}?", first.name())
    } else {
        let names: Vec<&str> = go.iter().map(Server::name).collect();
        format!("Stop {} servers ({})?", go.len(), names.join(", "))
    };
    Some(match (servers::loss(go), first.owner()) {
        (Some(l), _) => {
            format!(
                "{q} {l} If a 'propel dev' still runs on it, 'propel dev stop' in its project saves that."
            )
        }
        (None, _) if go.len() > 1 => q,
        (None, Some(o)) => format!("{q} '{o}' started it."),
        (None, None) => format!("{q} Another program started it."),
    })
}

#[cfg(test)]
mod tests;
