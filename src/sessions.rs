//! The sessions of `propel dev` on this machine, for `propel status`, `stop` and `uninstall`.
//!
//! Each leaves `<root>/dev-cache/sessions/NAME.json` with its project's folder. There `.propel/session.lock`
//! says whether it still runs, and `.propel/session.json` what it is at (docs/module-contract.md, "Borders").
//! [`find`] only reads, regular files of up to [`LIMIT`] and no others. It asks no session, as one that is
//! suspended never answers.
//!
//! **It says only what is certain.** A session is over if its lock is there and nobody holds it. If that can't
//! be seen, it may still run ([`Session::runs`] is false): its file or folder can't be read, was moved, or
//! doesn't answer within [`PATIENCE`], as on a network disk. It is listed then, so that nobody takes its server
//! or its module away unasked. Whoever knows that it is over deletes its file ([`Session::entry`]).
//!
//! What `session.json` says counts only if the process that it names holds the lock: otherwise a
//! killed session may have left it, or the session runs in a container or on another machine, where its
//! address isn't this machine's. (Windows doesn't tell who holds a lock.) And a server is only one that the
//! runtime knows. All else is [`State::Unknown`].

use crate::paths::Root;
use crate::servers::{self, DEV, Server};
use serde::Deserialize;
use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

/// In Propel's home.
const LIST: [&str; 2] = ["dev-cache", "sessions"];
/// For all folders together.
const PATIENCE: Duration = Duration::from_secs(2);
/// How many may hang at once, before the rest isn't looked at any more.
const THREADS: usize = 16;
/// Of a file, in bytes. They have a few hundred.
const LIMIT: u64 = 64 << 10;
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

/// A session that runs, or that may.
#[derive(Debug, Clone)]
pub struct Session {
    /// Its file in [`LIST`], by the name of its server.
    pub entry: PathBuf,
    /// `None`: the file doesn't tell.
    pub project: Option<PathBuf>,
    /// Whether that is certain.
    pub runs: bool,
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

/// Every session that runs or may, by its project's folder.
pub fn find(root: &Root) -> Vec<Session> {
    let files = std::fs::read_dir(root.path().join(LIST.iter().collect::<PathBuf>()));
    let files = (files.into_iter().flatten().flatten().map(|e| e.path()))
        .filter(|f| f.extension().is_some_and(|e| e == "json"));
    gather(files.collect(), PATIENCE, look)
}

/// What `look` finds of each of `files` within `patience`. `look` gives its second argument what it knows
/// before it does something that may hang.
fn gather(
    files: Vec<PathBuf>,
    patience: Duration,
    look: fn(&Path, &dyn Fn(Session)) -> Option<Session>,
) -> Vec<Session> {
    let mut found: BTreeMap<PathBuf, Option<Session>> = (files.iter())
        .map(|f| (f.clone(), Some(Session::unsure(f, None))))
        .collect();
    let (tx, rx) = mpsc::channel();
    let threads = files.len().min(THREADS);
    let files = Arc::new(Mutex::new(VecDeque::from(files)));
    let next =
        |files: &Mutex<VecDeque<PathBuf>>| files.lock().unwrap_or_else(PoisonError::into_inner).pop_front();
    for _ in 0..threads {
        let (tx, files) = (tx.clone(), files.clone());
        // If there can't be more, the others do it. Without any, nothing is certain.
        let _ = std::thread::Builder::new().spawn(move || {
            while let Some(f) = next(&files) {
                let said = look(&f, &|s| drop(tx.send((f.clone(), Some(s)))));
                // Nobody waits any more.
                if tx.send((f, said)).is_err() {
                    return;
                }
            }
        });
    }
    drop(tx);
    let deadline = Instant::now() + patience;
    while let Ok((file, s)) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        found.insert(file, s);
    }
    let mut found: Vec<Session> = found.into_values().flatten().collect();
    // Two files of one project: what is certain.
    found.sort_by(|a, b| (&a.project, !a.runs, &a.entry).cmp(&(&b.project, !b.runs, &b.entry)));
    found.dedup_by(|b, a| a.project.is_some() && a.project == b.project && a.runs);
    found
}

/// Where the sessions `v` run and may run, as a sentence without its full stop; `None` without any.
pub fn sentence<'a>(v: impl IntoIterator<Item = &'a Session>) -> Option<String> {
    let (runs, may): (Vec<&Session>, Vec<&Session>) = v.into_iter().partition(|s| s.runs);
    let list = |v: &[&Session]| v.iter().map(|s| s.place()).collect::<Vec<_>>().join(", ");
    match (runs.is_empty(), may.is_empty()) {
        (true, true) => None,
        (false, true) => Some(format!("'propel dev' still runs in {}", list(&runs))),
        (true, false) => Some(format!("'propel dev' may still run in {}", list(&may))),
        (false, false) => Some(format!(
            "'propel dev' still runs in {}, and may still run in {}",
            list(&runs),
            list(&may)
        )),
    }
}

impl Session {
    fn unsure(entry: &Path, project: Option<PathBuf>) -> Session {
        Session {
            entry: entry.to_owned(),
            project,
            runs: false,
            record: None,
        }
    }

    /// The project's folder, or else the file that should tell it, to print.
    pub fn place(&self) -> String {
        printable(&self.project.as_ref().unwrap_or(&self.entry).to_string_lossy())
    }

    /// Its file, to print.
    pub fn file(&self) -> String {
        printable(&self.entry.to_string_lossy())
    }

    /// The name of its server.
    fn name(&self) -> String {
        let name = self.entry.file_stem().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }

    /// Whether `s` is a server of this session: the one that the plugin runs on, or the next one.
    pub fn has(&self, s: &Server) -> bool {
        let name = self.name();
        let id = servers::session(&name);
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

/// `text` on one line, with a sign in the place of each that would do something to a terminal: end the line,
/// move the cursor or turn the writing around.
pub fn printable(text: &str) -> String {
    let shows = |c: char| {
        !c.is_control()
            && !matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    let shown = text
        .chars()
        .map(|c| if shows(c) { c } else { char::REPLACEMENT_CHARACTER });
    shown.collect()
}

/// A regular file, and nothing that hangs or never ends. A link to one is as good.
fn open(file: &Path) -> io::Result<File> {
    let regular = |m: std::fs::Metadata| {
        let no = || io::Error::new(ErrorKind::InvalidInput, "not a regular file");
        m.is_file().then_some(()).ok_or_else(no)
    };
    // Before it is opened, as that alone does something to a few devices.
    regular(std::fs::metadata(file)?)?;
    let mut o = File::options();
    o.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut o, libc::O_NONBLOCK);
    let f = o.open(file)?;
    regular(f.metadata()?)?;
    Ok(f)
}

fn read(file: &Path) -> io::Result<Vec<u8>> {
    let mut text = Vec::new();
    open(file)?.take(LIMIT + 1).read_to_end(&mut text)?;
    if text.len() as u64 > LIMIT {
        return Err(io::Error::new(ErrorKind::InvalidData, "too long"));
    }
    Ok(text)
}

/// The session that the file `entry` of [`LIST`] is about; `None` if it is over.
fn look(entry: &Path, so_far: &dyn Fn(Session)) -> Option<Session> {
    let text = match read(entry) {
        // It has ended just now.
        Err(e) if e.kind() == ErrorKind::NotFound => return None,
        t => t.ok(),
    };
    let said = text.and_then(|t| serde_json::from_slice::<Entry>(&t).ok());
    let Some(project) = said.map(|e| e.project).filter(|p| p.is_absolute()) else {
        return Some(Session::unsure(entry, None));
    };
    let unsure = Session::unsure(entry, Some(project.clone()));
    so_far(unsure.clone());
    let own = project.join(".propel");
    let mut record = None;
    for i in 0..LOOKS {
        if i > 0 {
            std::thread::sleep(PAUSE);
        }
        let Ok(holder) = holder(&own.join("session.lock")) else {
            return Some(unsure);
        };
        let holder = holder?;
        let text = read(&own.join("session.json")).unwrap_or_default();
        let said: Option<Record> = serde_json::from_slice(&text).ok();
        record = said.filter(|r| holder.is(r));
        if record.is_some() {
            break;
        }
    }
    Some(Session {
        runs: true,
        record,
        ..unsure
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

/// Who holds the lock `file`; `None` if nobody does, and an error if that can't be told. It takes nothing: a
/// session that begins at this moment gets it.
#[cfg(unix)]
fn holder(file: &Path) -> io::Result<Option<Holder>> {
    use std::os::fd::AsRawFd;
    let f = open(file)?;
    // SAFETY: a plain C struct, for which zeros are values. They mean the whole file.
    let mut l: libc::flock = unsafe { std::mem::zeroed() };
    l.l_type = libc::F_WRLCK as _;
    l.l_whence = libc::SEEK_SET as _;
    // SAFETY: `f` is open, and `l` lives longer than the call.
    if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_GETLK, &raw mut l) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let free: libc::c_short = libc::F_UNLCK as _;
    Ok((l.l_type != free).then(|| Holder { pid: l.l_pid.into() }))
}

/// The same. There is no asking here, so it takes the lock and gives it back at once.
#[cfg(not(unix))]
fn holder(file: &Path) -> io::Result<Option<Holder>> {
    let f = open(file)?;
    match f.try_lock_shared() {
        Ok(()) => Ok(None),
        Err(std::fs::TryLockError::WouldBlock) => Ok(Some(Holder {})),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

#[cfg(test)]
mod tests;
