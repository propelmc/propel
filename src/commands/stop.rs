//! `propel stop NAME | --all [--yes] [--json]`: ends servers, whoever started them.
//!
//! `NAME` is a server's name or id. A box ends without a question, as with `propel box stop`; a server that
//! somebody else works with (a `propel dev` session, another program) only after one. `--all` ends those of
//! Propel's modules, also of one that isn't installed any more, and leaves other programs' alone. It never
//! wakes a runtime: where none is awake, nothing runs.
//!
//! While the question is open, a reload or a reset may put another server in the place of one. The answer was
//! meant for that one too, so it ends in its stead, once. A session's older server isn't meant: it was there
//! all along, and its next one couldn't be made.
//!
//! `--json` prints `{"schema": "propel.stop/v1", "stopped": [{"id", "name", "owner"}], "left": [...]}`, `left`
//! being the servers of other programs that `--all` met. If one can't be stopped, the error's `details` have
//! `stopped` too.

use super::Run;
use crate::cli::StopArgs;
use crate::error::{Error, Result, code};
use crate::servers::{self, BOX, DEV, Runtime, Server};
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
        None => all.into_iter().partition(Server::is_ours),
    };
    if let Some(n) = a.name.as_ref().filter(|_| go.is_empty()) {
        return Err(Error::not_found(format!("No server is called '{n}'"))
            .with_hint("'propel status' shows what is running"));
    }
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
        match end(rt, s) {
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
        }));
        return Ok(0);
    }
    if go.is_empty() {
        r.ui.status(if left.is_empty() {
            "No servers are running"
        } else {
            "No servers of Propel's modules are running"
        });
    }
    if !left.is_empty() {
        let names: Vec<&str> = left.iter().map(Server::name).collect();
        r.ui.hint(&format!(
            "Left alone, as other programs started them: {}. 'propel stop NAME' ends one",
            names.join(", ")
        ));
    }
    r.ui.end_view();
    Ok(0)
}

/// Ends `s`, or what has taken its place; `None` if neither is there any more.
fn end(rt: &Runtime, s: &Server) -> Result<Option<Server>> {
    let one = |s: &Server| {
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
    let mut others = go.iter().filter(|s| s.owner() != Some(BOX));
    let first = others.next()?;
    let who = match first.owner() {
        Some(DEV) => "A 'propel dev' session runs on it".to_owned(),
        Some(o) => format!("'{o}' started it"),
        None => "Another program started it".to_owned(),
    };
    let mut q = if go.len() == 1 {
        format!("Stop {}? {who}.", first.name())
    } else {
        let names: Vec<&str> = go.iter().map(Server::name).collect();
        format!("Stop {} servers ({})?", go.len(), names.join(", "))
    };
    if let Some(l) = servers::loss(go) {
        q = format!("{q} {l}");
    }
    Some(q)
}

#[cfg(test)]
mod tests;
