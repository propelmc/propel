//! The sessions of `propel dev` on this machine, for `propel status`, `stop` and `uninstall`.
//!
//! Each leaves `<root>/dev-cache/sessions/NAME.json` with its project's folder. There `.propel/session.lock`
//! says whether it still runs, and `.propel/session.json` what it is at (docs/module-contract.md, "Borders").
//! [`find`] only reads. It asks no session, as one that is suspended never answers, and it leaves out a
//! folder that doesn't answer within [`PATIENCE`], as on a network disk.
//!
//! **It says only what is certain.** A file that is stale, can't be read or names a folder that isn't there is
//! no session. What `session.json` says counts only if the process that it names holds the lock: otherwise a
//! killed session may have left it, or the session runs in a container or on another machine, where its
//! address isn't this machine's. (Windows doesn't tell who holds a lock.) And a server is only one that the
//! runtime knows. All else is [`State::Unknown`].

use crate::paths::Root;
use crate::servers::{self, DEV, Server};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// In Propel's home.
const LIST: &str = "dev-cache/sessions";
/// For all folders together.
const PATIENCE: Duration = Duration::from_secs(2);
/// `propel dev` also takes the lock to see whether it is free, for a moment, and a session that begins has it
/// before it says anything.
const LOOKS: u32 = 5;
const PAUSE: Duration = Duration::from_millis(20);

/// A file of [`LIST`].
#[derive(Deserialize)]
struct Entry {
    project: PathBuf,
}

/// `session.json`. One with other types is of a version that this `propel` doesn't know.
#[derive(Debug, Clone, Deserialize)]
struct Record {
    working: bool,
    doing: Option<String>,
    server: Option<String>,
    address: Option<String>,
    problem: Option<Problem>,
    /// Only of a session in the background that is just ending.
    start_problem: Option<Problem>,
    #[cfg_attr(not(unix), allow(dead_code, reason = "Windows doesn't tell who holds a lock"))]
    pid: Option<i64>,
}

/// Why the last save is on no server.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Problem {
    pub code: String,
    pub message: String,
}

/// A session that runs.
#[derive(Debug, Clone)]
pub struct Session {
    pub project: PathBuf,
    /// Of its server.
    name: String,
    record: Option<Record>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum State<'a> {
    /// The plugin runs with what was last saved.
    Ready,
    /// It builds or starts a server. With what takes a while just now, if that is known.
    Working(Option<&'a str>),
    /// What was last saved is on no server. An older one may still run.
    Failed(Problem),
    Unknown,
}

/// Every session that runs, by its project's folder.
pub fn find(root: &Root) -> Vec<Session> {
    let (tx, rx) = mpsc::channel();
    let files = std::fs::read_dir(root.path().join(LIST));
    for file in files.into_iter().flatten().flatten().map(|e| e.path()) {
        if file.extension().is_some_and(|e| e == "json") {
            let tx = tx.clone();
            std::thread::spawn(move || {
                // Nobody waits any more.
                let _ = tx.send(look(&file));
            });
        }
    }
    drop(tx);
    let deadline = Instant::now() + PATIENCE;
    let mut found = BTreeMap::new();
    while let Ok(s) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        found.extend(s.map(|s| (s.project.clone(), s)));
    }
    found.into_values().collect()
}

/// The folders of `v`, for a sentence.
pub fn folders(v: &[Session]) -> String {
    v.iter().map(Session::folder).collect::<Vec<_>>().join(", ")
}

impl Session {
    /// The project's folder, to print.
    pub fn folder(&self) -> String {
        printable(&self.project.to_string_lossy())
    }

    /// Whether `s` is a server of this session: the one that the plugin runs on, or the next one.
    pub fn has(&self, s: &Server) -> bool {
        let id = servers::session(&self.name);
        s.owner() == Some(DEV) && (self.runs_on(s) || (id.is_some() && s.session() == id))
    }

    fn runs_on(&self, s: &Server) -> bool {
        self.record.as_ref().and_then(|r| r.server.as_deref()) == Some(&*s.id)
    }

    /// The server that the plugin runs on, of all in the runtime.
    pub fn server<'s>(&self, all: &'s [Server]) -> Option<&'s Server> {
        all.iter().find(|s| self.runs_on(s))
    }

    /// Where players join, with `all` that is in the runtime.
    pub fn address(&self, all: &[Server]) -> Option<&str> {
        self.server(all).filter(|s| s.is_up())?;
        self.record.as_ref()?.address.as_deref()
    }

    pub fn state(&self, all: &[Server]) -> State<'_> {
        let Some(r) = &self.record else {
            return State::Unknown;
        };
        if r.working {
            return State::Working(r.doing.as_deref());
        }
        if let Some(p) = r.problem.as_ref().or(r.start_problem.as_ref()) {
            return State::Failed(p.clone());
        }
        match r.server {
            // As `propel dev status` says it.
            None => State::Failed(Problem {
                code: "plugin_failed".to_owned(),
                message: "The plugin is not running on any server".to_owned(),
            }),
            Some(_) if self.server(all).is_some() => State::Ready,
            Some(_) => State::Unknown,
        }
    }
}

/// The first line of `text`, without what would do something to a terminal.
pub fn printable(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    line.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// The session that the file of [`LIST`] is about, if it runs.
fn look(file: &Path) -> Option<Session> {
    let Entry { project } = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    if !project.is_absolute() {
        return None;
    }
    let own = project.join(".propel");
    let mut record = None;
    for i in 0..LOOKS {
        if i > 0 {
            std::thread::sleep(PAUSE);
        }
        let holder = holder(&own.join("session.lock"))?;
        let text = std::fs::read(own.join("session.json")).unwrap_or_default();
        let said: Option<Record> = serde_json::from_slice(&text).ok();
        record = said.filter(|r| holder.is(r));
        if record.is_some() {
            break;
        }
    }
    Some(Session {
        project,
        name: file.file_stem()?.to_string_lossy().into_owned(),
        record,
    })
}

/// Who holds a session's lock.
struct Holder {
    /// Not one of this machine if it is in a container that this isn't in, or on another machine.
    #[cfg(unix)]
    pid: i64,
}

impl Holder {
    /// Whether `r` is what this one says of itself.
    #[cfg(unix)]
    fn is(&self, r: &Record) -> bool {
        r.pid == Some(self.pid)
    }

    #[cfg(not(unix))]
    #[allow(clippy::unused_self, reason = "as on Unix")]
    fn is(&self, _: &Record) -> bool {
        true
    }
}

/// Who holds the lock `file`; `None` if nobody does or it isn't there. It takes nothing: a session that begins
/// at this moment gets it.
#[cfg(unix)]
fn holder(file: &Path) -> Option<Holder> {
    use std::os::fd::AsRawFd;
    let f = File::open(file).ok()?;
    // SAFETY: a plain C struct, for which zeros are values. They mean the whole file.
    let mut l: libc::flock = unsafe { std::mem::zeroed() };
    l.l_type = libc::F_WRLCK as _;
    l.l_whence = libc::SEEK_SET as _;
    // SAFETY: `f` is open, and `l` lives longer than the call.
    let asked = unsafe { libc::fcntl(f.as_raw_fd(), libc::F_GETLK, &raw mut l) };
    let free: libc::c_short = libc::F_UNLCK as _;
    (asked == 0 && l.l_type != free).then(|| Holder { pid: l.l_pid.into() })
}

/// The same. There is no asking here, so it takes the lock and gives it back at once.
#[cfg(not(unix))]
fn holder(file: &Path) -> Option<Holder> {
    let f = File::open(file).ok()?;
    let held = matches!(f.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock));
    held.then_some(Holder {})
}

#[cfg(test)]
mod tests;
