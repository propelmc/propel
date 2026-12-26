//! What runs in the Propel runtime and what it keeps, whoever made it: what `propel status`, `stop`,
//! `prune` and `runtime stop` go by.
//!
//! [`find`] looks for the runtime and never wakes it (`connect --no-start`). What is asked of it then goes
//! to the address that it gave, so nothing starts or replaces a daemon in between either.
//!
//! **Whose is it?** A server says so itself (`owner`: the module's name). Without that it goes by names:
//! `box-…` is the snapshot of a box, `dev-` and 12 hex digits is the server of a `propel dev` session, and
//! `dev-` and 16 hex digits, or `dev-l1-…`, a snapshot of one. Up to Propel Dev 0.2.1 only the latter had a
//! name. The others have the port that its companion plugin listens on ([`COMPANION_PORT`]), which it lets
//! nobody else use. What is nobody's of these is another program's, for whom Propel is only the runtime.
//!
//! **A snapshot is a module's only if that module can make it again** ([`Snapshot::owner`]), as `prune` goes
//! by it. One that somebody took of a server they played on, or that holds a sleeping server's memory, isn't,
//! whatever its name says, and neither is one of a kind that `propel` doesn't know.

use crate::commands::{Run, runtime};
use crate::ctx::Ctx;
use crate::dispatch::resolve_engine;
use crate::engine::{Connect, Engine};
use crate::error::{Error, Result, code};
use crate::manifest;
use crate::state::Installed;
use serde::Deserialize;
use serde::de::{DeserializeOwned, IgnoredAny};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

/// How long to wait for a runtime that is only looked at. An awake one answers at once.
pub const LOOK: Duration = Duration::from_secs(10);
/// In every server that Propel Dev starts.
const COMPANION_PORT: u16 = 7173;

pub const BOX: &str = "box";
pub const DEV: &str = "dev";
/// Of the snapshots that the runtime made for itself: it also removes them.
pub const RUNTIME: &str = "runtime";
/// It makes some, the bases that builds start from, and shows them when asked.
const BASES: &str = "snapshots.layers";

/// The installed runtime.
pub struct Runtime<'a> {
    pub version: String,
    pub awake: bool,
    ctx: &'a Ctx,
    exe: PathBuf,
    endpoint: String,
    bases: bool,
    verbose: bool,
}

/// The runtime as it is, never woken; `None` if there is none. An error if it doesn't answer.
pub fn find<'a>(r: &Run<'a>, state: &Result<Installed>) -> Result<Option<Runtime<'a>>> {
    reach(r, state, |e| e.within(LOOK).connect_no_start())
}

/// [`find`], but an error also if the runtime can't be reached and won't start when it is needed ([`look`]).
pub fn find_usable<'a>(r: &Run<'a>, state: &Result<Installed>) -> Result<Option<Runtime<'a>>> {
    reach(r, state, |e| look(r, e))
}

/// The runtime that `e` reaches, as it is, never woken. The runtime's own client also says that one is only
/// not running where nothing will ever start it: at an address that somebody named (`--host`, `PROPEL_HOST`)
/// and nobody listens at, or as a service that has failed. That is an error here, which says where the address
/// comes from, or why the service doesn't start.
pub fn look(r: &Run, e: Engine) -> Result<Connect> {
    let found = e.within(LOOK).connect_no_start();
    if found.as_ref().is_ok_and(|c| c.running) {
        return found;
    }
    let code = found.as_ref().err().map(|e| e.code.as_str());
    let service = runtime::is_service(r);
    if service
        && matches!(code, None | Some(code::DAEMON_UNREACHABLE))
        && let Some(e) = runtime::service_trouble(r.ctx, found.is_err())
    {
        return Err(e);
    }
    let Some(host) = &r.global.host else {
        return found;
    };
    let from = r.global.host_from();
    let without = if r.global.host_in_env {
        "unset PROPEL_HOST"
    } else {
        "leave out --host"
    };
    let start = format!("Start the runtime there, or {without} to use the one on this machine");
    Err(match found {
        Ok(c) if service => return Ok(c),
        Ok(_) => Error::new(
            code::DAEMON_UNREACHABLE,
            format!("No Propel runtime answers at {host} (from {from})"),
        )
        .with_hint(start),
        Err(e) if e.code == code::INVALID_ARGUMENT => Error::invalid(format!(
            "'{host}' (from {from}) isn't the address of a runtime: that is unix:PATH or http://HOST:PORT"
        ))
        .with_hint(format!(
            "Correct it, or {without} to use the runtime on this machine"
        )),
        Err(mut e) => {
            e.message = if e.message.contains(host.as_str()) {
                format!("{} (the address is from {from})", e.message)
            } else {
                format!("{} at {host} (from {from})", e.message)
            };
            if e.code == code::DAEMON_UNREACHABLE {
                e.hint = Some(start);
            }
            e
        }
    })
}

/// The runtime, awake.
pub fn wake<'a>(r: &Run<'a>, state: &Result<Installed>) -> Result<Option<Runtime<'a>>> {
    reach(r, state, |e| e.connect())
}

fn reach<'a>(
    r: &Run<'a>,
    state: &Result<Installed>,
    connect: impl FnOnce(Engine<'a>) -> Result<Connect>,
) -> Result<Option<Runtime<'a>>> {
    let Some(bin) = resolve_engine(r.ctx, Some(state.as_ref().map_err(Clone::clone)?)) else {
        return Ok(None);
    };
    let verbose = r.global.verbose > 0;
    let e = Engine::new(r.ctx, &bin.path)
        .host(r.global.host.as_deref())
        .verbose(verbose);
    let c = connect(e)?;
    Ok(Some(Runtime {
        version: c.engine.version,
        awake: c.running,
        ctx: r.ctx,
        exe: bin.path,
        endpoint: c.endpoint,
        bases: c.features.iter().any(|f| f == BASES),
        verbose,
    }))
}

impl<'a> Runtime<'a> {
    fn engine(&self) -> Engine<'a> {
        Engine::new(self.ctx, &self.exe)
            .host(Some(&self.endpoint))
            .verbose(self.verbose)
    }

    /// What `args` answer, `T` in JSON.
    pub fn ask<T: DeserializeOwned>(&self, args: &[&str]) -> Result<T> {
        self.engine().typed(args, &mut |_| {})
    }

    /// The servers that run, or can go on: none in a runtime that sleeps.
    pub fn servers(&self) -> Result<Vec<Server>> {
        self.look(&["ls", "--json"])
    }

    /// Every snapshot, with those that the runtime made for itself.
    pub fn snapshots(&self) -> Result<Vec<Snapshot>> {
        if self.bases {
            match self.look(&["snapshots", "ls", "--bases", "--json"]) {
                // A runtime elsewhere can be newer than what asks it here.
                Err(e) if e.code == code::INVALID_ARGUMENT => {}
                r => return r,
            }
        }
        self.look(&["snapshots", "ls", "--json"])
    }

    fn look<T: DeserializeOwned>(&self, args: &[&str]) -> Result<Vec<T>> {
        if !self.awake {
            return Ok(Vec::new());
        }
        self.engine().within(LOOK).typed(args, &mut |_| {})
    }

    /// Ends the server `id`. `false`: there is none any more.
    pub fn end(&self, id: &str) -> Result<bool> {
        let ended: Vec<IgnoredAny> = self.ask(&["kill", id, "--ignore-missing", "--json"])?;
        Ok(!ended.is_empty())
    }
}

/// An instance, as the runtime's API describes it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Server {
    pub id: String,
    name: Option<String>,
    pub snapshot: String,
    snapshot_name: Option<String>,
    owner: Option<String>,
    pub state: String,
    ports: Vec<Port>,
    /// RFC 3339, UTC.
    pub created_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct Port {
    guest: u16,
    host: Option<String>,
}

impl Server {
    pub fn name(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }

    /// The module (or other program) that started it, if there is any telling.
    pub fn owner(&self) -> Option<&str> {
        let of_snapshot = || self.snapshot_name.as_deref().and_then(owner_by_name);
        let of_session = || self.session().map(|_| DEV);
        self.owner.as_deref().or_else(of_session).or_else(of_snapshot)
    }

    /// Whether one of Propel's modules started it, installed or not.
    pub fn is_ours(&self) -> bool {
        self.owner().is_some_and(|o| manifest::known(o).is_some())
    }

    /// The `propel dev` session whose server this is, by its name.
    pub fn session(&self) -> Option<&str> {
        self.name.as_deref().and_then(session)
    }

    /// Whether this one took the place of `old`: of the same owner, under the same name, and not older. The
    /// servers of a session take turns with two names, and the one it has stays if the next can't be made.
    /// After a checkpoint a server goes on under another id, as old as it was.
    pub fn replaces(&self, old: &Server) -> bool {
        let same_name = || self.name.is_some() && self.name == old.name;
        let same_session = || self.session().is_some() && self.session() == old.session();
        self.id != old.id
            && self.owner() == old.owner()
            && self.since() >= old.since()
            && (same_name() || same_session())
    }

    /// When it was made, only to compare: the runtime leaves out zeros at the end, so `Z` would count.
    pub fn since(&self) -> &str {
        self.created_at.trim_end_matches('Z')
    }

    /// Whether it uses memory. One that sleeps or has stopped only keeps its world.
    pub fn is_up(&self) -> bool {
        !matches!(self.state.as_str(), "asleep" | "stopped")
    }

    /// Where players connect.
    pub fn address(&self) -> Option<&str> {
        self.ports.first()?.host.as_deref()
    }
}

/// What ends with the servers `v`, for a question; `None` if there is nothing to lose.
pub fn loss(v: &[Server]) -> Option<String> {
    let dev = v.iter().filter(|s| s.owner() == Some(DEV));
    let names: Vec<&str> = dev.map(Server::name).collect();
    let whose = match names[..] {
        [] => return None,
        [_] if v.len() == 1 => "its world".to_owned(),
        _ => format!("the world of {}", names.join(" and ")),
    };
    Some(format!("What changed in {whose} since the last reload is lost."))
}

/// The session in a server's name: `dev-` and 12 hex digits of the project's path, and then maybe the project's
/// name and `-next`.
pub fn session(name: &str) -> Option<&str> {
    let id = name.strip_prefix("dev-")?.split('-').next()?;
    (id.len() == 12 && is_hex(id)).then_some(id)
}

fn is_hex(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The start of a digest, as Propel Dev has it in its snapshots' names.
fn is_digest(s: &str) -> bool {
    s.len() == 16 && is_hex(s)
}

fn owner_by_name(snapshot: &str) -> Option<&'static str> {
    if snapshot.starts_with("box-") {
        return Some(BOX);
    }
    let of_dev = |rest: &str| rest.starts_with("l1-") || is_digest(rest);
    snapshot.strip_prefix("dev-").is_some_and(of_dev).then_some(DEV)
}

/// A checkpoint that `propel dev` took itself: 16 hex digits and nothing after them. The runtime names one
/// that a person takes of a dev server `dev-l1-…-snap-1`.
fn is_dev_layer(name: &str) -> bool {
    name.strip_prefix("dev-l1-").is_some_and(is_digest)
}

/// A snapshot, as the runtime's API describes it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    pub id: String,
    name: Option<String>,
    fingerprint: Fingerprint,
    guest: Guest,
    artifacts: Artifacts,
    hot_state: Option<String>,
    bytes: u64,
    /// `ephemeral`, or `durable`: it belongs to a volume.
    lifecycle: Option<String>,
    /// Only on one that was taken of a running server.
    lineage: Option<Lineage>,
    /// Only on one that the runtime made for itself.
    base: Option<IgnoredAny>,
    /// Why it can't be read.
    error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct Lineage {
    kind: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct Fingerprint {
    memory_mib: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct Guest {
    ports: Vec<Port>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct Artifacts {
    mem: Mem,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct Mem {
    bytes: u64,
    tiers: Tiers,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct Tiers {
    hot: Option<Hot>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct Hot {
    kind: String,
}

impl Snapshot {
    pub fn name(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }

    /// The module that made it and can make it again, or [`RUNTIME`]. `None`: another program's, or there is
    /// no telling.
    pub fn owner(&self) -> Option<&'static str> {
        if self.base.is_some() {
            return Some(RUNTIME);
        }
        let known = match (&self.lineage, &self.name) {
            (None, _) => true,
            (Some(l), Some(n)) => l.kind == "checkpoint" && is_dev_layer(n),
            (Some(_), None) => false,
        };
        if !known || self.lifecycle.as_deref() != Some("ephemeral") {
            return None;
        }
        match &self.name {
            Some(n) => owner_by_name(n),
            None => (self.guest.ports.iter())
                .any(|p| p.guest == COMPANION_PORT)
                .then_some(DEV),
        }
    }

    /// Whether it is what an interrupted removal left. The runtime clears those away by itself.
    pub fn is_remains(&self) -> bool {
        self.error.as_deref() == Some("no manifest")
    }

    /// The memory of each server from it, in MiB.
    pub fn memory_mib(&self) -> u64 {
        self.fingerprint.memory_mib
    }

    /// What it takes of the disk. `bytes` also counts the copy that waits in memory; on a Mac that is a file
    /// on the disk too.
    pub fn disk_bytes(&self) -> u64 {
        let mem = &self.artifacts.mem;
        let in_memory = self.hot_state.as_deref() == Some("present")
            && mem.tiers.hot.as_ref().is_none_or(|h| h.kind != "disk");
        self.bytes.saturating_sub(if in_memory { mem.bytes } else { 0 })
    }
}

/// How many snapshots of whom there are, and what they take of the disk.
pub fn by_owner<'s>(
    snapshots: impl IntoIterator<Item = &'s Snapshot>,
) -> BTreeMap<Option<&'static str>, (usize, u64)> {
    let mut m = BTreeMap::new();
    for s in snapshots {
        let (n, bytes) = m.entry(s.owner()).or_insert((0, 0));
        *n += 1;
        *bytes += s.disk_bytes();
    }
    m
}

/// `512 MiB`, `1.3 GiB`.
pub fn size(bytes: u64) -> String {
    let mib = bytes.div_ceil(1 << 20);
    if mib < 1024 {
        format!("{mib} MiB")
    } else {
        // Tenths, without floating point.
        let tenths = (mib * 10 + 512) / 1024;
        format!("{}.{} GiB", tenths / 10, tenths % 10)
    }
}

#[cfg(test)]
mod tests;
