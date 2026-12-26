//! `propel runtime logs [-f] [--tail N]` and `propel runtime stop [--force] [--json]`: for trouble with the
//! runtime itself. `propel doctor` and hints name them, `propel --help` doesn't. Both work with a runtime
//! that doesn't answer, so they go by where it runs ([`Place`]) and don't ask it.
//!
//! `logs` hands this terminal to what shows the log. One that is followed until Ctrl-C ends with 0, and so
//! does one whose reader has seen enough (`| head`). What shows it ends with `propel`. The journal shows a
//! user without the right to it nothing, and then `sudo` reads it.
//!
//! `stop` names the servers that end with the runtime, and the sessions of `propel dev` that run on them, and
//! asks; if they can't be known, the question says why. `--force` skips it, and warns of the sessions. Where
//! systemd runs it, its socket stays, so that the next command starts it again. Elsewhere the process that
//! listens on the socket gets SIGTERM, on which it saves the worlds in volumes and ends its servers first,
//! and SIGKILL if it doesn't go. It gets neither if its program isn't the runtime.
//! `--json` prints `{"schema": "propel.runtime-stop/v1", "stopped", "servers": [names] | null}`.

use super::Run;
use super::install::sudo_validate;
use crate::cli::RuntimeCmd;
use crate::ctx::{Ctx, Os};
use crate::dispatch::{find_on_path, resolve_engine};
use crate::engine::{self, Engine};
use crate::error::{Error, Result, code};
use crate::process::{self, Cmd, Output};
use crate::servers::{self, Server};
use crate::sessions;
use crate::state::Installed;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;

const UNIT: &str = "propel.service";
const SOCKET_UNIT: &str = "propel.socket";
const UNIT_FILE: &str = "/etc/systemd/system/propel.service";
const SERVICE_SOCKET: &str = "/run/propel/propel.sock";
/// Beside the socket of a runtime that no service manager started.
const LOG: &str = "propel-serve.log";
/// How long a runtime may take to save its worlds and end its servers: as long as systemd gives it. One that
/// doesn't answer gets it too, as it may be busy with just that.
const PATIENCE: Duration = Duration::from_secs(90);
#[cfg(unix)]
const PROGRAM: &str = "propel-engine";

/// Where the runtime runs that a command here reaches.
enum Place {
    /// Linux: systemd's `propel.service`.
    Service,
    /// A process that listens on this socket.
    Socket(PathBuf),
    /// Windows: in WSL.
    Wsl,
}

fn place(r: &Run) -> Result<Place> {
    let ctx = r.ctx;
    let socket = match r.global.host.as_deref() {
        Some(h) => match h.strip_prefix("unix:") {
            Some(p) => PathBuf::from(p),
            None => {
                return Err(Error::unsupported(format!(
                    "This works only for a Propel runtime on this machine, not for {h}"
                ))
                .with_hint("Run it there, without --host and PROPEL_HOST"));
            }
        },
        None => match ctx.platform.os {
            Os::Windows => return Ok(Place::Wsl),
            Os::Macos => ctx.root.path().join("run/propel.sock"),
            Os::Linux => PathBuf::from(SERVICE_SOCKET),
        },
    };
    let service = ctx.platform.os == Os::Linux
        && socket == Path::new(SERVICE_SOCKET)
        && ctx.system_path(UNIT_FILE).exists();
    Ok(if service {
        Place::Service
    } else {
        Place::Socket(socket)
    })
}

/// Whether systemd starts the runtime that a command here reaches, on its first request.
pub fn is_service(r: &Run) -> bool {
    matches!(place(r), Ok(Place::Service))
}

/// Why systemd doesn't get the service up, if it doesn't: its own last error, if this user may read the
/// journal. After a few tries in a row systemd gives up on the service and closes its socket. `refused`: a
/// request was just now, and got no answer.
pub fn service_trouble(ctx: &Ctx, refused: bool) -> Option<Error> {
    let ask = |program, args: &[&str]| {
        let c = tool(ctx, program).ok()?.args(args).timeout(servers::LOOK);
        let o = exec(ctx, &c).ok().filter(Output::success)?;
        Some(o.stdout_str())
    };
    let state = |unit| {
        let said = ask("systemctl", &["show", unit, "-p", "ActiveState,Result"])?;
        let of = |key| said.lines().find_map(|l| l.strip_prefix(key)).map(str::to_owned);
        Some((of("ActiveState=")?, of("Result=")? != "success"))
    };
    let (service, failed) = state(UNIT)?;
    let (socket, _) = state(SOCKET_UNIT)?;
    // One that failed once is tried again as long as its socket is there.
    if service == "active" || (socket == "active" && !(refused && failed)) {
        return None;
    }
    let start = format!("run 'sudo systemctl start {SOCKET_UNIT}'");
    if !failed {
        let m = format!("The Propel runtime can't start: its {SOCKET_UNIT} isn't active");
        return Some(Error::new(code::DAEMON_UNREACHABLE, m).with_hint(format!("To start it, {start}")));
    }
    let of_unit = format!("_SYSTEMD_UNIT={UNIT}");
    let log = ask("journalctl", &["-q", &of_unit, "-n", "50", "-o", "cat"]).unwrap_or_default();
    let lines = || log.lines().map(str::trim).filter(|l| !l.is_empty());
    let said = lines()
        .rfind(|l| l.starts_with("error"))
        .or_else(|| lines().next_back());
    // `error[CODE]: MESSAGE`.
    let said = said.map(|l| {
        l.split_once(": ")
            .filter(|_| l.starts_with("error"))
            .map_or(l, |x| x.1)
    });
    let m = "The Propel runtime doesn't start";
    let (m, look) = match said {
        Some(s) => (format!("{m}: {}", engine::translate(s)), "has more"),
        None => (format!("{m}: its service {UNIT} has failed"), "shows why"),
    };
    let hint = format!("'propel runtime logs' {look}. Once it is fixed, {start}");
    Some(Error::new(code::DAEMON_UNREACHABLE, m).with_hint(hint))
}

pub fn run(r: &mut Run, c: &RuntimeCmd, state: &Result<Installed>) -> Result<u8> {
    match c {
        RuntimeCmd::Logs { follow, tail } => logs(r, state, *follow, *tail),
        RuntimeCmd::Stop { force } => stop(r, state, *force),
    }
}

/// `program` from `PATH`, which this machine has.
fn tool(ctx: &Ctx, program: &str) -> Result<Cmd> {
    find_on_path(ctx, program)
        .map(Cmd::new)
        .ok_or_else(|| Error::unsupported(format!("{program} isn't installed")))
}

fn exec(ctx: &Ctx, c: &Cmd) -> Result<Output> {
    let o = ctx.runner.run(c, &mut |_| {});
    o.map_err(|e| Error::io(c.display(), &e))
}

/// `c` run through sudo.
fn as_root(ctx: &Ctx, c: Cmd) -> Result<Cmd> {
    Ok(tool(ctx, "sudo")?.arg("--").arg(c.program).args(c.args))
}

fn not_installed() -> Error {
    Error::unsupported("The Propel runtime isn't installed")
        .with_hint("It comes with the first module: 'propel install dev' or 'propel install box'")
}

fn logs(r: &mut Run, state: &Result<Installed>, follow: bool, tail: u32) -> Result<u8> {
    let ctx = r.ctx;
    if r.global.json {
        return Err(Error::invalid("'propel runtime logs' has no JSON output")
            .with_hint("Run it without --json, or read the log's lines as they are"));
    }
    let journal = |c: Cmd| {
        c.args(["-q", "-u", UNIT, "--no-pager", "-n"])
            .arg(tail.to_string())
            .args(follow.then_some("-f"))
    };
    let show = match place(r)? {
        Place::Service => {
            let c = tool(ctx, "journalctl")?;
            let probe = c.clone().args(["-q", "-u", UNIT, "-n", "1", "-o", "cat"]);
            if ctx.is_root() || !exec(ctx, &probe)?.stdout.is_empty() {
                journal(c)
            } else {
                sudo_validate(ctx, "Reading the log of Propel's service needs root permission")?;
                as_root(ctx, journal(c))?
            }
        }
        Place::Wsl => {
            let bin = resolve_engine(ctx, state.as_ref().ok()).ok_or_else(not_installed)?;
            let c = Cmd::new(bin.path).env("PROPEL_HOME", Some(ctx.root.path().into()));
            journal(c.args(["vm", "shell", "--", "journalctl"]))
        }
        Place::Socket(s) => {
            let log = s.with_file_name(LOG);
            if !log.is_file() {
                return Err(Error::not_found(format!("There is no log at {}", log.display()))
                    .with_hint("The Propel runtime hasn't run yet, or what started it has its log"));
            }
            let c = tool(ctx, "tail")?.arg("-n").arg(tail.to_string());
            // By name: a restarted runtime begins a new file.
            c.args(follow.then_some("-F")).arg(log)
        }
    };
    if follow {
        process::leave_interrupts();
    }
    process::take_child_along();
    let o = exec(ctx, &show.inherit())?;
    if o.success() || o.reader_left || (follow && process::interrupted()) {
        Ok(0)
    } else {
        Err(Error::internal("The Propel runtime's log can't be read"))
    }
}

fn stop(r: &mut Run, state: &Result<Installed>, force: bool) -> Result<u8> {
    let ctx = r.ctx;
    let place = place(r)?;
    r.ui.header(&ctx.version);
    let none = Ok(Vec::new());
    // `Err`: it runs in some way, but there is no telling with what in it.
    let servers = match servers::find(r, state) {
        Ok(None) => return done(r, None, &none, "The Propel runtime isn't installed"),
        Ok(Some(rt)) if !rt.awake => return done(r, None, &none, "The Propel runtime isn't running"),
        Ok(Some(rt)) => rt.servers(),
        Err(e) => Err(e),
    };
    // Those of another runtime go on.
    let sessions = sessions::find(&ctx.root).into_iter().filter(|x| match &servers {
        Ok(v) => v.iter().any(|s| x.has(s)),
        Err(_) => true,
    });
    let sessions = sessions::sentence(&sessions.collect::<Vec<_>>());
    let question = match &servers {
        Err(e) => {
            let why = if e.code == code::DAEMON_UNREACHABLE {
                "It doesn't answer"
            } else {
                &e.message
            };
            Some(format!(
                "Stop the Propel runtime? The servers that would end with it aren't known: {why}"
            ))
        }
        Ok(v) if v.is_empty() => None,
        Ok(v) => {
            let q = format!(
                "Stop the Propel runtime, and with it its servers ({})?",
                names(v).join(", ")
            );
            Some(servers::loss(v).map_or(q.clone(), |l| format!("{q} {l}")))
        }
    };
    if let Some(q) = question.as_ref().filter(|_| !force) {
        let q = match sessions {
            Some(s) => {
                let end = if q.ends_with(['.', '?']) { "" } else { "." };
                format!("{q}{end} {s}: 'propel dev stop' there saves its world first.")
            }
            None => q.clone(),
        };
        r.confirm_stop(&q, "--force")?;
    } else if let Some(s) = sessions {
        r.ui.warning(&format!(
            "{s}. What changed in its world since the last reload is lost"
        ));
    }
    if matches!(place, Place::Service) && !ctx.is_root() {
        sudo_validate(ctx, "Stopping Propel's service needs root permission")?;
    }
    let again = match place {
        Place::Service | Place::Wsl => "It starts again when it is needed",
        // On a Mac what needs it starts it, but only at its own place.
        Place::Socket(_) if ctx.platform.os == Os::Macos && r.global.host.is_none() => {
            "It starts again when it is needed"
        }
        Place::Socket(_) => "Start it again the way it was started before",
    };
    let sp =
        r.ui.spin("Stopping the Propel runtime. If it has worlds to save, this takes up to 90 s…");
    let res = match place {
        Place::Service => stop_service(ctx),
        Place::Wsl => stop_wsl(r, state),
        Place::Socket(s) => end_listener(&s, PATIENCE),
    };
    sp.finish();
    res?;
    done(r, Some(again), &servers, "Stopped the Propel runtime")
}

fn names(v: &[Server]) -> Vec<&str> {
    v.iter().map(Server::name).collect()
}

/// `again`: how the runtime that was stopped comes back.
fn done(r: &mut Run, again: Option<&str>, servers: &Result<Vec<Server>>, line: &str) -> Result<u8> {
    if r.global.json {
        r.json(&json!({
            "schema": "propel.runtime-stop/v1",
            "stopped": again.is_some(),
            "servers": servers.as_deref().ok().map(names),
        }));
    } else if let Some(again) = again {
        r.ui.success(line, None);
        r.ui.hint(again);
    } else {
        r.ui.status(line);
    }
    r.ui.end_view();
    Ok(0)
}

fn stop_service(ctx: &Ctx) -> Result<()> {
    let c = tool(ctx, "systemctl")?.args(["stop", UNIT]);
    let c = if ctx.is_root() { c } else { as_root(ctx, c)? };
    let o = exec(ctx, &c)?;
    if o.success() {
        return Ok(());
    }
    let mut e = Error::internal("Propel's service didn't stop");
    for l in o.stderr_str().lines() {
        e = e.with_detail(l);
    }
    Err(e)
}

fn stop_wsl(r: &Run, state: &Result<Installed>) -> Result<()> {
    let bin = resolve_engine(r.ctx, state.as_ref().ok()).ok_or_else(not_installed)?;
    let e = Engine::new(r.ctx, &bin.path).verbose(r.global.verbose > 0);
    e.call(&["vm", "stop", "--force", "--json"], &mut |_| {})
        .map(drop)
}

/// Ends the runtime that listens on `socket`: asked first, and after `patience` made to.
#[cfg(unix)]
fn end_listener(socket: &Path, patience: Duration) -> Result<()> {
    let pid = listener(socket).map_err(|e| Error::io(socket.display(), &e))?;
    let is_runtime = || program(pid).is_some_and(|p| p == PROGRAM);
    if !is_runtime() {
        let who = program(pid).unwrap_or_else(|| "a program without a name".to_owned());
        return Err(Error::invalid(format!(
            "At {} listens {who} (process {pid}), not the Propel runtime",
            socket.display()
        ))
        .with_hint("Nothing was stopped. Is the address in --host or PROPEL_HOST right?"));
    }
    let signal = |s| {
        // SAFETY: kill has no preconditions; `pid` is one process, as it is over 1.
        match unsafe { libc::kill(pid, s) } {
            0 => Ok(true),
            _ => match std::io::Error::last_os_error() {
                e if e.raw_os_error() == Some(libc::ESRCH) => Ok(false),
                e if e.raw_os_error() == Some(libc::EPERM) => {
                    Err(Error::unsupported("The Propel runtime belongs to another user")
                        .with_hint("Run the same command as that user, or as root"))
                }
                e => Err(Error::io("the Propel runtime", &e)),
            },
        }
    };
    let gone_within = |t: Duration| -> Result<bool> {
        let end = std::time::Instant::now() + t;
        while signal(0)? {
            if std::time::Instant::now() >= end {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(true)
    };
    if !signal(libc::SIGTERM)? || gone_within(patience)? {
        return Ok(());
    }
    // Its number may be another process's by now.
    if !is_runtime() || !signal(libc::SIGKILL)? || gone_within(PATIENCE)? {
        return Ok(());
    }
    Err(Error::internal("The Propel runtime didn't stop"))
}

#[cfg(not(unix))]
fn end_listener(socket: &Path, _: Duration) -> Result<()> {
    Err(Error::unsupported(format!(
        "{} can't be reached here",
        socket.display()
    )))
}

/// The name of the program that `pid` runs, the file's if this user may know it.
#[cfg(target_os = "linux")]
fn program(pid: libc::pid_t) -> Option<String> {
    let of = Path::new("/proc").join(pid.to_string());
    if let Ok(exe) = std::fs::read_link(of.join("exe")) {
        let name = exe.file_name()?.to_string_lossy().into_owned();
        // An update has replaced the file since.
        return Some(
            name.strip_suffix(" (deleted)")
                .map_or(name.clone(), str::to_owned),
        );
    }
    let name = std::fs::read_to_string(of.join("comm")).ok()?;
    Some(name.trim_end().to_owned())
}

#[cfg(target_os = "macos")]
fn program(pid: libc::pid_t) -> Option<String> {
    let mut buf = [0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `buf` is as long as it says.
    let mut n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        // An update has replaced the file since. The process still has the name.
        // SAFETY: as above.
        n = unsafe { libc::proc_name(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    }
    let path = String::from_utf8_lossy(buf.get(..usize::try_from(n).ok()?)?).into_owned();
    Some(Path::new(&path).file_name()?.to_string_lossy().into_owned())
}

/// The process that listens on `socket`.
#[cfg(unix)]
fn listener(socket: &Path) -> std::io::Result<libc::pid_t> {
    use std::os::fd::AsRawFd;
    let s = std::os::unix::net::UnixStream::connect(socket)?;
    #[cfg(target_os = "macos")]
    let (level, name, mut peer) = (libc::SOL_LOCAL, libc::LOCAL_PEERPID, 0 as libc::pid_t);
    #[cfg(not(target_os = "macos"))]
    let (level, name, mut peer) = (
        libc::SOL_SOCKET,
        libc::SO_PEERCRED,
        libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        },
    );
    let mut len = size_of_val(&peer) as libc::socklen_t;
    // SAFETY: `peer` is what the option fills in, and `len` its size.
    let ok = unsafe { libc::getsockopt(s.as_raw_fd(), level, name, (&raw mut peer).cast(), &mut len) };
    if ok != 0 {
        return Err(std::io::Error::last_os_error());
    }
    #[cfg(not(target_os = "macos"))]
    let peer = peer.pid;
    // 0 is a process that can't be seen from here, 1 a service manager that holds the socket for it.
    if peer <= 1 {
        return Err(std::io::Error::other(
            "another program started the Propel runtime there: stop it with that",
        ));
    }
    Ok(peer)
}

#[cfg(test)]
mod tests;
