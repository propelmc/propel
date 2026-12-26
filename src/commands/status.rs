//! `propel status [--json]`: every server in the runtime, whoever started it, the memory promised to
//! them, and the snapshots on the disk (servers.rs says whose they are).
//!
//! It looks and never wakes a runtime. None installed and one that sleeps are answers, exit 0; one that
//! doesn't answer, or that nothing will start (servers.rs `look`), is `daemon_unreachable`. A server that sleeps or has stopped has no memory promised.
//!
//! A snapshot's owner is the module that can make it again; `runtime` is that of the runtime's own, `null` that
//! of any other.
//!
//! A session of `propel dev` has a line of its own, by its project's folder (sessions.rs), also while it has no
//! server. Its servers are in that line and not among the others.
//!
//! `--json` prints `{"schema": "propel.status/v1", "runtime": {"version", "running"} | null, "memory_mib",
//! "servers": [{"id", "name", "owner", "project", "state", "memory_mib", "address", "created_at"}],
//! "sessions": [{"project", "entry", "runs", "state", "doing", "problem": {"code", "message"} | null, "server", "address"}],
//! "snapshots": [{"owner", "count", "bytes"}]}`; what isn't known is `null`. A session's `state` is `ready`,
//! `working` or `failed`, and its `server` one of `servers`, which has the session's `project`. `runs` is `true`,
//! or `null` if that can't be told: then `entry` is the file to delete if it doesn't.

use super::Run;
use crate::error::Result;
use crate::servers::{self, BOX, RUNTIME, Server, Snapshot};
use crate::sessions::{self, Session, State, printable};
use crate::state::{self, Installed};
use serde_json::{Value, json};

/// What a server's row says, besides its name.
struct Row<'a> {
    server: &'a Server,
    memory_mib: Option<u64>,
    /// Whose server it is.
    session: Option<&'a Session>,
}

pub fn run(r: &mut Run, state: &Result<Installed>) -> Result<u8> {
    let rt = servers::find_usable(r, state)?;
    let servers = rt.as_ref().map_or_else(|| Ok(Vec::new()), |rt| rt.servers())?;
    // Right after them: a session's server comes and goes with each reload.
    let sessions = sessions::find(&r.ctx.root);
    let snapshots = rt.as_ref().map_or_else(|| Ok(Vec::new()), |rt| rt.snapshots())?;
    let memory = |s: &Server| {
        let of = snapshots.iter().find(|x| x.id == s.snapshot);
        of.map(Snapshot::memory_mib)
    };
    let rows: Vec<Row> = (servers.iter())
        .map(|server| Row {
            server,
            memory_mib: memory(server),
            session: sessions.iter().find(|x| x.has(server)),
        })
        .collect();
    let promised = promised(rows.iter());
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
                "project": x.session.and_then(|s| s.project.as_ref()),
                "state": x.server.state,
                "memory_mib": x.memory_mib,
                "address": x.server.address(),
                "created_at": x.server.created_at,
            })).collect::<Vec<_>>(),
            "sessions": sessions.iter().map(|s| session_json(s, &servers)).collect::<Vec<_>>(),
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
        show_sessions(r, &sessions, &servers, &rows);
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
    let others: Vec<&Row> = rows.iter().filter(|x| x.session.is_none()).collect();
    if !others.is_empty() {
        table(r, others.iter().map(|x| line(x)), SERVERS);
        r.ui.end_block();
        r.ui.hint("'propel stop NAME' ends any of them");
    } else if rt.awake && sessions.is_empty() {
        r.ui.status("No servers are running");
    }
    show_sessions(r, &sessions, &servers, &rows);
    r.ui.end_view();
    Ok(0)
}

/// The memory promised to the servers of `rows`, in MiB.
fn promised<'a>(rows: impl Iterator<Item = &'a Row<'a>>) -> u64 {
    rows.filter(|x| x.server.is_up())
        .filter_map(|x| x.memory_mib)
        .sum()
}

const SERVERS: [&str; 6] = ["NAME", "FROM", "MEMORY", "ADDRESS", "UP", "STOP IT WITH"];

fn line(x: &Row) -> [String; 6] {
    let s = x.server;
    let up = state::parse_rfc3339(&s.created_at).map(|t| age(state::now().saturating_sub(t)));
    let stop = match s.owner() {
        Some(BOX) => format!("propel box stop {}", s.name()),
        _ => format!("propel stop {}", s.name()),
    };
    [
        s.name().to_owned(),
        s.owner().unwrap_or("-").to_owned(),
        x.memory_mib.map_or_else(none, mib),
        // One that isn't ready has no use for its address yet.
        match s.address().filter(|_| s.state == "ready") {
            Some(a) => a.to_owned(),
            None => s.state.clone(),
        },
        up.unwrap_or_else(none),
        stop,
    ]
}

/// The last one is long at times.
const SESSIONS: [&str; 4] = ["DEV SESSION IN", "ADDRESS", "MEMORY", "STATE"];

fn show_sessions(r: &mut Run, sessions: &[Session], servers: &[Server], rows: &[Row]) {
    if sessions.is_empty() {
        return;
    }
    r.ui.end_block();
    let line = |s: &Session| {
        // Also the server that is to be the next one.
        let own = rows
            .iter()
            .filter(|x| x.session.is_some_and(|o| o.entry == s.entry));
        let state = match s.state(servers) {
            State::Ready => "ready".to_owned(),
            State::Working(None) => "working".to_owned(),
            State::Working(Some(doing)) => format!("working: {}", first_line(doing)),
            State::Failed(p) => format!("failed: {}", first_line(&p.message)),
            State::Unknown => "not known".to_owned(),
        };
        [
            s.place(),
            s.address(servers).map_or_else(none, printable),
            Some(promised(own)).filter(|m| *m > 0).map_or_else(none, mib),
            state,
        ]
    };
    table(r, sessions.iter().map(line), SESSIONS);
    r.ui.end_block();
    if sessions
        .iter()
        .any(|s| s.runs && s.state(servers) == State::Unknown)
    {
        r.ui.hint(
            "Not known: it has only just begun, is of another version, or runs in a container, on another \
             machine or with another runtime",
        );
    }
    for s in sessions.iter().filter(|s| !s.runs) {
        r.ui.hint(&format!(
            "Whether one still runs in {} can't be told. If none does, delete {}",
            s.place(),
            s.file()
        ));
    }
    r.ui.hint("'propel dev stop' in a session's folder saves its world and ends it");
}

fn first_line(text: &str) -> String {
    printable(text.lines().next().unwrap_or_default())
}

fn session_json(s: &Session, servers: &[Server]) -> Value {
    let (mut doing, mut problem) = (None, None);
    let state = match s.state(servers) {
        State::Ready => Some("ready"),
        State::Working(d) => {
            doing = d;
            Some("working")
        }
        State::Failed(p) => {
            problem = Some(json!({ "code": p.code, "message": p.message }));
            Some("failed")
        }
        State::Unknown => None,
    };
    json!({
        "project": s.project,
        "entry": s.entry.to_string_lossy(),
        "runs": s.runs.then_some(true),
        "state": state,
        "doing": doing,
        "problem": problem,
        "server": s.server(servers).map(|x| &x.id),
        "address": s.address(servers),
    })
}

fn none() -> String {
    "-".to_owned()
}

fn table<const N: usize>(r: &mut Run, rows: impl Iterator<Item = [String; N]>, head: [&str; N]) {
    let lines: Vec<[String; N]> = std::iter::once(head.map(str::to_owned)).chain(rows).collect();
    let mut width = [0; N];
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
