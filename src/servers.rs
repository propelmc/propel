//! What runs in the Propel runtime and what it keeps, whoever made it: what `propel status`, `stop`,
//! `prune` and `runtime stop` go by.
//!
//! [`find`] looks for the runtime and never wakes it (`connect --no-start`). What is asked of it then goes
//! to the address that it gave, so nothing starts or replaces a daemon in between either.
//!
//! **Whose is it?** A server says so itself (`owner`: the module's name). Without that it goes by names:
//! `box-…` is the snapshot of a box, `dev-` and 12 hex digits is the server of a `propel dev` session and
//! `dev-l1-…` a snapshot of one. Propel Dev's other snapshots have no name, but the port that its companion
//! plugin listens on ([`COMPANION_PORT`]), which it lets nobody else use. What is nobody's of these is
//! another program's, for whom Propel is only the runtime.

use crate::commands::Run;
use crate::ctx::Ctx;
use crate::dispatch::resolve_engine;
use crate::engine::{Connect, Engine};
use crate::error::Result;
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

/// The installed runtime.
pub struct Runtime<'a> {
    pub version: String,
    pub awake: bool,
    ctx: &'a Ctx,
    exe: PathBuf,
    endpoint: String,
    verbose: bool,
}

/// The runtime as it is, never woken; `None` if there is none. An error if it doesn't answer.
pub fn find<'a>(r: &Run<'a>, state: &Result<Installed>) -> Result<Option<Runtime<'a>>> {
    reach(r, state, |e| e.within(LOOK).connect_no_start())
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

    pub fn snapshots(&self) -> Result<Vec<Snapshot>> {
        self.look(&["snapshots", "ls", "--json"])
    }

    fn look<T: DeserializeOwned>(&self, args: &[&str]) -> Result<Vec<T>> {
        if !self.awake {
            return Ok(Vec::new());
        }
        self.engine().within(LOOK).typed(args, &mut |_| {})
    }

    /// Ends the server `id`, which may have ended meanwhile.
    pub fn end(&self, id: &str) -> Result<()> {
        self.ask::<IgnoredAny>(&["kill", id, "--ignore-missing", "--json"])
            .map(drop)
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
        let of_session = || self.name.as_deref().filter(|n| is_session(n)).map(|_| DEV);
        self.owner.as_deref().or_else(of_session).or_else(of_snapshot)
    }

    /// Whether one of Propel's modules started it, installed or not.
    pub fn is_ours(&self) -> bool {
        self.owner().is_some_and(|o| manifest::known(o).is_some())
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

/// `dev-` and 12 hex digits of the project's path, and then maybe what it is for (`-next`).
fn is_session(name: &str) -> bool {
    let id = name.strip_prefix("dev-").and_then(|n| n.split('-').next());
    id.is_some_and(|id| id.len() == 12 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn owner_by_name(snapshot: &str) -> Option<&'static str> {
    if snapshot.starts_with("box-") {
        Some(BOX)
    } else {
        snapshot.starts_with("dev-l1-").then_some(DEV)
    }
}

/// A snapshot, as the runtime's API describes it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    pub id: String,
    name: Option<String>,
    fingerprint: Fingerprint,
    guest: Guest,
    artifacts: Artifacts,
    hot_state: Option<String>,
    bytes: u64,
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
}

impl Snapshot {
    pub fn name(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }

    /// The module that made it. `None`: another program's.
    pub fn owner(&self) -> Option<&'static str> {
        match &self.name {
            Some(n) => owner_by_name(n),
            None => (self.guest.ports.iter())
                .any(|p| p.guest == COMPANION_PORT)
                .then_some(DEV),
        }
    }

    /// The memory of each server from it, in MiB.
    pub fn memory_mib(&self) -> u64 {
        self.fingerprint.memory_mib
    }

    /// What it takes of the disk: not its copy in memory, which `bytes` counts too.
    pub fn disk_bytes(&self) -> u64 {
        let hot = self.hot_state.as_deref() == Some("present");
        self.bytes
            .saturating_sub(if hot { self.artifacts.mem.bytes } else { 0 })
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
