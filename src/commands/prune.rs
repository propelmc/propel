//! `propel prune [--all] [--json]`: removes the snapshots of Propel's modules that can't be used any more
//! (expired, or made for another machine), and what interrupted work left; with `--all` every one that no
//! server uses. All of it can be made again, so it asks nothing. The worlds in volumes can't, and stay.
//!
//! `propel` does it itself and asks no module: the rule is the same for each, and it also reaches what a
//! removed module left. Another program's snapshots stay. The runtime's own sweep makes no difference
//! between owners, so it first says what it would take: with another program's snapshot in that, it doesn't
//! run.
//!
//! The runtime is woken, as only it can tell and remove.
//!
//! `--json` prints `{"schema": "propel.prune/v1", "removed": [ids], "freed_bytes" (of the disk), "in_use": [ids]}`.

use super::Run;
use crate::cli::PruneArgs;
use crate::error::{Error, Result, code};
use crate::servers::{self, Snapshot};
use crate::state::Installed;
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::json;
use std::time::{Duration, Instant};

/// What `snapshots prune` removed, or would.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Sweep {
    freed_bytes: u64,
    details: Vec<Dead>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Dead {
    /// A snapshot's id, or a file.
    what: String,
    reason: String,
}

pub fn run(r: &mut Run, a: &PruneArgs, state: &Result<Installed>) -> Result<u8> {
    r.ui.header(&r.ctx.version);
    let sp = r.ui.spin("Looking for what can go…");
    let done = prune(r, a, state);
    sp.finish();
    let Some(d) = done? else {
        if r.global.json {
            r.json(&json!({ "schema": "propel.prune/v1", "removed": [], "freed_bytes": 0, "in_use": [] }));
        }
        r.ui.status("Nothing to remove: the Propel runtime isn't installed");
        r.ui.end_view();
        return Ok(0);
    };
    if r.global.json {
        r.json(&json!({
            "schema": "propel.prune/v1",
            "removed": d.removed,
            "freed_bytes": d.freed_bytes,
            "in_use": d.in_use,
        }));
        return Ok(0);
    }
    if d.freed_bytes == 0 && d.removed.is_empty() {
        r.ui.status("Nothing to remove");
    } else {
        let freed = servers::size(d.freed_bytes);
        let what = match d.removed.len() {
            0 => "leftovers".to_owned(),
            n => count(n),
        };
        r.ui.success(&format!("Removed {what} ({freed})"), None);
    }
    if !d.in_use.is_empty() {
        r.ui.hint(&format!("Servers still use {}", count(d.in_use.len())));
    }
    if d.spare.0 > 0 {
        r.ui.hint(&format!(
            "'propel prune --all' also removes the {} that can be made again ({})",
            count(d.spare.0),
            servers::size(d.spare.1)
        ));
    }
    if let Some(s) = d.blocked {
        r.ui.warning(&format!(
            "Leftovers stay: with them would go the snapshot {s} of another program, which is broken"
        ));
    }
    r.ui.end_view();
    Ok(0)
}

/// How long to wait for the runtime to finish a snapshot: it removes nothing meanwhile. After a server
/// started from a new one it still writes it to the disk.
const PATIENCE: Duration = Duration::from_secs(30);

/// `ask`, until the runtime isn't at work on a snapshot any more.
fn patiently<T>(patience: Duration, ask: impl Fn() -> Result<T>) -> Result<T> {
    let end = Instant::now() + patience;
    loop {
        match ask() {
            Err(e) if e.code == code::IN_USE && e.details["kind"] == "store" => {
                if Instant::now() >= end {
                    return Err(Error::new(&e.code, "Propel is still making or saving a snapshot")
                        .with_hint("Try again when it is done: 'propel status' shows what is running"));
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            r => return r,
        }
    }
}

fn count(n: usize) -> String {
    format!("{n} snapshot{}", if n == 1 { "" } else { "s" })
}

#[derive(Default)]
struct Done {
    removed: Vec<String>,
    freed_bytes: u64,
    /// With `--all`: what servers run from.
    in_use: Vec<String>,
    /// Without it: how many more it would remove, and their size.
    spare: (usize, u64),
    /// The other program's snapshot that kept the sweep from running.
    blocked: Option<String>,
}

fn prune(r: &Run, a: &PruneArgs, state: &Result<Installed>) -> Result<Option<Done>> {
    let Some(rt) = servers::wake(r, state)? else {
        return Ok(None);
    };
    let mut done = Done::default();
    let snapshots = rt.snapshots()?;
    let servers = rt.servers()?;
    let would: Sweep = patiently(PATIENCE, || {
        rt.ask(&["snapshots", "prune", "--dry-run", "--json"])
    })?;
    let dead = |s: &Snapshot| would.details.iter().any(|d| d.what == s.id);
    let used = |s: &Snapshot| servers.iter().any(|x| x.snapshot == s.id);
    for s in snapshots.iter().filter(|s| s.owner().is_some()) {
        if used(s) {
            if a.all {
                done.in_use.push(s.id.clone());
            }
            continue;
        }
        if !a.all && !dead(s) {
            done.spare = (done.spare.0 + 1, done.spare.1 + s.disk_bytes());
            continue;
        }
        let rm = ["snapshots", "rm", &s.id, "--json"];
        match patiently(PATIENCE, || rt.ask::<IgnoredAny>(&rm)) {
            // What it says was freed counts the copy in memory too.
            Ok(_) => {
                done.freed_bytes += s.disk_bytes();
                done.removed.push(s.id.clone());
            }
            // A server started from it just now, or somebody else removed it.
            Err(e) if e.code == code::IN_USE && e.details["kind"] == "snapshot" => {
                done.in_use.push(s.id.clone())
            }
            Err(e) if e.code == code::NOT_FOUND => {}
            Err(e) => return Err(e),
        }
    }
    // The sweep is told to keep these two kinds.
    let kept = ["expired", "stale"];
    let other = |s: &&Snapshot| {
        let mut taken = would
            .details
            .iter()
            .filter(|d| !kept.contains(&d.reason.as_str()));
        s.owner().is_none() && taken.any(|d| d.what == s.id)
    };
    if let Some(s) = snapshots.iter().find(other) {
        done.blocked = Some(s.name().to_owned());
    } else {
        let sweep = ["snapshots", "prune", "--keep-expired", "--keep-stale", "--json"];
        done.freed_bytes += patiently(PATIENCE, || rt.ask::<Sweep>(&sweep))?.freed_bytes;
    }
    Ok(Some(done))
}

#[cfg(test)]
mod tests;
