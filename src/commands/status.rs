//! `propel status [--json]`: every server in the runtime, whoever started it, the memory promised to
//! them, and the snapshots on the disk (servers.rs says whose they are).
//!
//! It looks and never wakes a runtime. None installed and one that sleeps are answers, exit 0; one that
//! doesn't answer is `daemon_unreachable`. A server that sleeps or has stopped has no memory promised.
//!
//! A snapshot's owner is the module that can make it again; `runtime` is that of the runtime's own, `null` that
//! of any other.
//!
//! `--json` prints `{"schema": "propel.status/v1", "runtime": {"version", "running"} | null, "memory_mib",
//! "servers": [{"id", "name", "owner", "state", "memory_mib", "address", "created_at"}], "snapshots":
//! [{"owner", "count", "bytes"}]}`; what isn't known is `null`.

use super::Run;
use crate::error::Result;
use crate::servers::{self, BOX, DEV, RUNTIME, Server, Snapshot};
use crate::state::{self, Installed};
use serde_json::json;

/// What a server's row says, besides its name.
struct Row<'a> {
    server: &'a Server,
    memory_mib: Option<u64>,
}

pub fn run(r: &mut Run, state: &Result<Installed>) -> Result<u8> {
    let rt = servers::find(r, state)?;
    let (servers, snapshots) = match &rt {
        Some(rt) => (rt.servers()?, rt.snapshots()?),
        None => (Vec::new(), Vec::new()),
    };
    let memory = |s: &Server| {
        let of = snapshots.iter().find(|x| x.id == s.snapshot);
        of.map(Snapshot::memory_mib)
    };
    let rows: Vec<Row> = (servers.iter())
        .map(|server| Row {
            server,
            memory_mib: memory(server),
        })
        .collect();
    let promised: u64 = (rows.iter())
        .filter(|x| x.server.is_up())
        .filter_map(|x| x.memory_mib)
        .sum();
    let kept = servers::by_owner(&snapshots);
    if r.global.json {
        r.json(&json!({
            "schema": "propel.status/v1",
            "runtime": rt.as_ref().map(|rt| json!({ "version": rt.version, "running": rt.awake })),
            "memory_mib": promised,
            "servers": rows.iter().map(|x| json!({
                "id": x.server.id,
                "name": x.server.name(),
                "owner": x.server.owner(),
                "state": x.server.state,
                "memory_mib": x.memory_mib,
                "address": x.server.address(),
                "created_at": x.server.created_at,
            })).collect::<Vec<_>>(),
            "snapshots": kept.iter().map(|(owner, (count, bytes))| {
                json!({ "owner": owner, "count": count, "bytes": bytes })
            }).collect::<Vec<_>>(),
        }));
        return Ok(0);
    }
    r.ui.header(&r.ctx.version);
    let Some(rt) = rt else {
        r.ui.info("Runtime", "not installed");
        r.ui.hint("It comes with the first module: 'propel install dev' or 'propel install box'");
        r.ui.end_view();
        return Ok(0);
    };
    let state = match (rt.awake, promised) {
        (false, _) => "asleep: it starts when needed".to_owned(),
        (true, 0) => "awake".to_owned(),
        (true, m) => format!("awake, {} promised to servers", mib(m)),
    };
    r.ui.info("Runtime", &format!("{}, {state}", rt.version));
    if !kept.is_empty() {
        let of = |(owner, (n, bytes)): (&Option<&str>, &(usize, u64))| {
            let of = match *owner {
                Some(RUNTIME) => "of the runtime".to_owned(),
                Some(o) => format!("of {o}"),
                None => "other".to_owned(),
            };
            format!("{n} {of} ({})", servers::size(*bytes))
        };
        // The others last.
        let (known, other): (Vec<_>, Vec<_>) = kept.iter().partition(|(owner, _)| owner.is_some());
        let line: Vec<String> = known.into_iter().chain(other).map(of).collect();
        r.ui.info("Snapshots", &line.join(", "));
    }
    r.ui.end_block();
    if rows.is_empty() {
        if rt.awake {
            r.ui.status("No servers are running");
        }
    } else {
        table(r, &rows);
        r.ui.end_block();
        r.ui.hint("'propel stop NAME' ends any of them");
    }
    r.ui.end_view();
    Ok(0)
}

fn table(r: &mut Run, rows: &[Row]) {
    let now = state::now();
    let mut lines = vec![["NAME", "FROM", "MEMORY", "ADDRESS", "UP", "STOP IT WITH"].map(str::to_owned)];
    lines.extend(rows.iter().map(|x| {
        let s = x.server;
        let up = state::parse_rfc3339(&s.created_at).map(|t| age(now.saturating_sub(t)));
        let stop = match s.owner() {
            Some(DEV) => "Ctrl-C in its terminal".to_owned(),
            Some(BOX) => format!("propel box stop {}", s.name()),
            _ => format!("propel stop {}", s.name()),
        };
        [
            s.name().to_owned(),
            s.owner().unwrap_or("-").to_owned(),
            x.memory_mib.map_or_else(|| "-".to_owned(), mib),
            // One that isn't ready has no use for its address yet.
            match s.address().filter(|_| s.state == "ready") {
                Some(a) => a.to_owned(),
                None => s.state.clone(),
            },
            up.unwrap_or_else(|| "-".to_owned()),
            stop,
        ]
    }));
    let mut width = [0; 6];
    for l in &lines {
        for (w, c) in width.iter_mut().zip(l) {
            *w = c.chars().count().max(*w);
        }
    }
    for (i, l) in lines.iter().enumerate() {
        let cells = l.iter().zip(width).map(|(c, w)| format!("{c:w$}"));
        let line = cells.collect::<Vec<_>>().join("  ");
        let line = line.trim_end();
        if i == 0 {
            r.ui.status(line);
        } else {
            r.ui.row(&format!("  {line}"));
        }
    }
}

fn mib(m: u64) -> String {
    servers::size(m << 20)
}

/// `45 s`, `5 min`, `2 h`, `3 d`.
fn age(s: u64) -> String {
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min", s / 60),
        3600..86_400 => format!("{} h", s / 3600),
        _ => format!("{} d", s / 86_400),
    }
}

#[cfg(test)]
mod tests;
