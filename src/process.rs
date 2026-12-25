//! Child processes `propel` waits for (the engine's machine CLI, a module's `--doctor`,
//! `sudo -v`, the new shell `propel doctor` asks for `propel`), behind the [`Runner`] trait so
//! tests script them.
//!
//! [`RealRunner`] captures stdout and stderr; each stderr line is handed to the caller's
//! `progress` callback as it arrives (the engine's progress, streamed), and a [`Cmd::timeout`]
//! kills a child that overstays it. A [`Cmd::inherit`] child gets this terminal instead (`sudo`
//! asking for a password) and only its status is returned.
//!
//! A module run as `propel <module>` is not one of these: it replaces `propel` (dispatch.rs).

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Cmd {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// Set (`Some`) or removed (`None`) on top of this process's environment (or of none, with
    /// [`Cmd::clear_env`]).
    pub env: Vec<(String, Option<OsString>)>,
    /// Starts the child with only [`Cmd::env`]'s variables.
    pub clear_env: bool,
    pub timeout: Option<Duration>,
    /// Hands the child this terminal (stdin, stdout, stderr); nothing is captured.
    pub inherit: bool,
}

impl Cmd {
    pub fn new(program: impl Into<PathBuf>) -> Cmd {
        Cmd {
            program: program.into(),
            ..Cmd::default()
        }
    }

    pub fn arg(mut self, a: impl Into<OsString>) -> Cmd {
        self.args.push(a.into());
        self
    }

    pub fn args<I: Into<OsString>>(mut self, args: impl IntoIterator<Item = I>) -> Cmd {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn env(mut self, key: &str, value: Option<OsString>) -> Cmd {
        self.env.push((key.to_owned(), value));
        self
    }

    pub fn clear_env(mut self) -> Cmd {
        self.clear_env = true;
        self
    }

    pub fn timeout(mut self, t: Duration) -> Cmd {
        self.timeout = Some(t);
        self
    }

    pub fn inherit(mut self) -> Cmd {
        self.inherit = true;
        self
    }

    /// The command line, for messages.
    pub fn display(&self) -> String {
        std::iter::once(self.program.as_os_str())
            .chain(self.args.iter().map(OsString::as_os_str))
            .map(|a| a.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Output {
    /// The exit code; `None` when killed by a signal or the timeout.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
    /// Of a [`Cmd::inherit`] child: it ended because nobody read its output any more (`| head`).
    pub reader_left: bool,
}

impl Output {
    pub fn ok(stdout: impl Into<Vec<u8>>) -> Output {
        Output {
            code: Some(0),
            stdout: stdout.into(),
            ..Output::default()
        }
    }

    pub fn failed(code: i32, stderr: impl Into<Vec<u8>>) -> Output {
        Output {
            code: Some(code),
            stderr: stderr.into(),
            ..Output::default()
        }
    }

    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    pub fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_str(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

pub trait Runner: Send + Sync {
    /// Runs `cmd` to completion. `progress` gets each stderr line as it arrives.
    fn run(&self, cmd: &Cmd, progress: &mut dyn FnMut(&str)) -> std::io::Result<Output>;
}

/// Real processes.
#[derive(Debug, Clone, Copy, Default)]
pub struct RealRunner;

enum Event {
    Line(String),
    Done,
}

impl Runner for RealRunner {
    fn run(&self, cmd: &Cmd, progress: &mut dyn FnMut(&str)) -> std::io::Result<Output> {
        let mut c = Command::new(&cmd.program);
        c.args(&cmd.args);
        if cmd.clear_env {
            c.env_clear();
        }
        for (k, v) in &cmd.env {
            match v {
                Some(v) => c.env(k, v),
                None => c.env_remove(k),
            };
        }
        if cmd.inherit {
            let mut child = known_child(&mut c)?;
            let s = child.wait();
            CHILD.store(0, Ordering::SeqCst);
            let s = s?;
            #[cfg(unix)]
            let reader_left = std::os::unix::process::ExitStatusExt::signal(&s) == Some(libc::SIGPIPE);
            #[cfg(not(unix))]
            let reader_left = false;
            return Ok(Output {
                code: s.code(),
                reader_left,
                ..Output::default()
            });
        }
        c.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn()?;
        let mut out = child.stdout.take().expect("piped stdout");
        let err = child.stderr.take().expect("piped stderr");
        // Over a channel, so the wait for it keeps to the deadline.
        let (otx, orx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = out.read_to_end(&mut buf);
            let _ = otx.send(buf);
        });
        let (tx, rx) = mpsc::channel();
        let stderr = std::thread::spawn(move || {
            let mut all = Vec::new();
            let mut r = BufReader::new(err);
            let mut line = Vec::new();
            while r.read_until(b'\n', &mut line).unwrap_or(0) > 0 {
                all.extend_from_slice(&line);
                let text = String::from_utf8_lossy(&line)
                    .trim_end_matches(['\r', '\n'])
                    .to_owned();
                let _ = tx.send(Event::Line(text));
                line.clear();
            }
            let _ = tx.send(Event::Done);
            all
        });
        let deadline = cmd.timeout.map(|t| Instant::now() + t);
        let mut timed_out = false;
        loop {
            let wait = deadline.map_or(Duration::from_millis(100), |d| {
                d.saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(100))
            });
            match rx.recv_timeout(wait) {
                Ok(Event::Line(l)) => progress(&l),
                Ok(Event::Done) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                timed_out = true;
                let _ = child.kill();
                break;
            }
        }
        // Stderr closed: the child may still run, until the deadline.
        while !timed_out && child.try_wait()?.is_none() {
            if deadline.is_some_and(|d| Instant::now() >= d) {
                timed_out = true;
                let _ = child.kill();
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let status = child.wait()?;
        // A child's grandchildren may hold stdout open (a profile's `daemon &`) after it exits,
        // and a killed child's may hold both: wait for them only until the deadline.
        let stdout = if timed_out {
            None
        } else if let Some(d) = deadline {
            orx.recv_timeout(d.saturating_duration_since(Instant::now())).ok()
        } else {
            orx.recv().ok()
        };
        timed_out |= stdout.is_none() && deadline.is_some();
        let (stdout, stderr) = if timed_out {
            (Vec::new(), Vec::new())
        } else {
            (stdout.unwrap_or_default(), stderr.join().unwrap_or_default())
        };
        Ok(Output {
            code: if timed_out { None } else { status.code() },
            stdout,
            stderr,
            timed_out,
            reader_left: false,
        })
    }
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);
/// The [`Cmd::inherit`] child that runs now; 0 without one.
static CHILD: AtomicU32 = AtomicU32::new(0);
/// A SIGTERM came while there was no [`CHILD`].
#[cfg(unix)]
static TERMINATED: AtomicBool = AtomicBool::new(false);

/// Starts `c` as [`CHILD`]. A SIGTERM on the way ends it as soon as it is known.
fn known_child(c: &mut Command) -> std::io::Result<std::process::Child> {
    let child = c.spawn()?;
    CHILD.store(child.id(), Ordering::SeqCst);
    #[cfg(unix)]
    if TERMINATED.load(Ordering::SeqCst) {
        end_both(libc::SIGTERM);
    }
    Ok(child)
}

/// The handler of [`take_child_along`].
#[cfg(unix)]
extern "C" fn end_both(signal: libc::c_int) {
    let child = CHILD.load(Ordering::SeqCst);
    if child == 0 {
        TERMINATED.store(true, Ordering::SeqCst);
        return;
    }
    // SAFETY: all three may be called in a handler, and `child` hasn't been waited for.
    unsafe {
        libc::kill(child as libc::pid_t, signal);
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
}

/// For a command that only waits for its [`Cmd::inherit`] child: from here on a SIGTERM ends that child too.
/// Ctrl-C reaches both anyway, but a SIGTERM is for one process, and the child would go on without this one.
pub fn take_child_along() {
    #[cfg(unix)]
    // SAFETY: the handler does only what a handler may, and lives as long as the program.
    unsafe {
        libc::signal(
            libc::SIGTERM,
            end_both as extern "C" fn(libc::c_int) as libc::sighandler_t,
        );
    }
}

/// From here on a Ctrl-C is for the child that has this terminal: this process outlives it, to say how it
/// went ([`interrupted`]). Not ignored, which a child would inherit.
pub fn leave_interrupts() {
    #[cfg(unix)]
    {
        extern "C" fn noted(_: libc::c_int) {
            INTERRUPTED.store(true, Ordering::Relaxed);
        }
        // SAFETY: the handler only stores to an atomic, and lives as long as the program.
        unsafe {
            libc::signal(
                libc::SIGINT,
                noted as extern "C" fn(libc::c_int) as libc::sighandler_t,
            );
        }
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetConsoleCtrlHandler(handler: Option<unsafe extern "system" fn(u32) -> i32>, add: i32)
            -> i32;
        }
        unsafe extern "system" fn noted(_: u32) -> i32 {
            INTERRUPTED.store(true, Ordering::Relaxed);
            1
        }
        // SAFETY: as above.
        unsafe {
            SetConsoleCtrlHandler(Some(noted), 1);
        }
    }
}

/// Whether a Ctrl-C came since [`leave_interrupts`].
pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmd_builder() {
        let c = Cmd::new("/bin/x")
            .arg("a")
            .args(["b", "c"])
            .env("K", Some("v".into()))
            .env("R", None)
            .timeout(Duration::from_secs(1))
            .clear_env()
            .inherit();
        assert_eq!(c.display(), "/bin/x a b c");
        assert_eq!(c.env.len(), 2);
        assert!(c.inherit && c.clear_env);
        assert_eq!(c.timeout, Some(Duration::from_secs(1)));
    }

    #[test]
    fn outputs() {
        let o = Output::ok("x");
        assert!(o.success());
        assert_eq!(o.stdout_str(), "x");
        let f = Output::failed(3, "bad");
        assert!(!f.success());
        assert_eq!(f.stderr_str(), "bad");
    }

    #[test]
    fn missing_program() {
        let mut lines = Vec::new();
        let r = RealRunner.run(&Cmd::new("/definitely/not/here"), &mut |l| {
            lines.push(l.to_owned())
        });
        assert!(r.is_err());
        let r = RealRunner.run(&Cmd::new("/definitely/not/here").inherit(), &mut |_| {});
        assert!(r.is_err());
    }

    #[cfg(unix)]
    fn sh(script: &str) -> Cmd {
        Cmd::new("/bin/sh").arg("-c").arg(script)
    }

    #[cfg(unix)]
    #[test]
    fn captures_and_streams() {
        let mut lines = Vec::new();
        let c = sh("echo out; echo one >&2; echo two >&2; printf $K; exit 3")
            .env("K", Some("kv".into()))
            .env("HOME", None);
        let o = RealRunner.run(&c, &mut |l| lines.push(l.to_owned())).unwrap();
        assert_eq!(o.code, Some(3));
        assert_eq!(o.stdout_str(), "out\nkv");
        assert_eq!(o.stderr_str(), "one\ntwo\n");
        assert_eq!(lines, ["one", "two"]);
        assert!(!o.timed_out);

        // Only what it is given.
        let o = RealRunner
            .run(
                &Cmd::new("/bin/sh")
                    .args(["-c", "echo \"${K-unset}:${HOME-unset}\""])
                    .clear_env()
                    .env("K", Some("kv".into())),
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(o.stdout_str(), "kv:unset\n");
    }

    #[cfg(unix)]
    #[test]
    fn times_out_after_closing_stderr() {
        let o = RealRunner
            .run(
                &sh("exec 2>&-; exec sleep 5").timeout(Duration::from_millis(200)),
                &mut |_| {},
            )
            .unwrap();
        assert!(o.timed_out);
        let o = RealRunner
            .run(&sh("exec 2>&-; sleep 0.1; exit 2"), &mut |_| {})
            .unwrap();
        assert_eq!(o.code, Some(2));
    }

    #[cfg(unix)]
    #[test]
    fn a_grandchild_holding_stdout_is_waited_for_until_the_deadline() {
        let t0 = Instant::now();
        let o = RealRunner
            .run(
                &sh("sleep 5 2>/dev/null & echo hi").timeout(Duration::from_millis(300)),
                &mut |_| {},
            )
            .unwrap();
        assert!(o.timed_out);
        assert!(t0.elapsed() < Duration::from_secs(4));
    }

    #[cfg(unix)]
    #[test]
    fn inherits_the_terminal() {
        let o = RealRunner.run(&sh("exit 4").inherit(), &mut |_| {}).unwrap();
        assert_eq!(o.code, Some(4));
        assert!(o.stdout.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn kills_on_timeout() {
        let t0 = Instant::now();
        let o = RealRunner
            .run(
                &sh("exec sleep 5").timeout(Duration::from_millis(200)),
                &mut |_| {},
            )
            .unwrap();
        assert!(o.timed_out);
        assert_eq!(o.code, None);
        assert!(t0.elapsed() < Duration::from_secs(4));
    }

    #[cfg(windows)]
    #[test]
    fn runs_on_windows() {
        let c = Cmd::new("cmd.exe").args(["/C", "echo out& echo err 1>&2& exit 3"]);
        let mut lines = Vec::new();
        let o = RealRunner.run(&c, &mut |l| lines.push(l.to_owned())).unwrap();
        assert_eq!(o.code, Some(3));
        assert!(o.stdout_str().contains("out"));
        assert_eq!(lines.len(), 1);
        let o = RealRunner
            .run(
                &Cmd::new("ping.exe")
                    .args(["-n", "6", "127.0.0.1"])
                    .timeout(Duration::from_millis(300)),
                &mut |_| {},
            )
            .unwrap();
        assert!(o.timed_out);
    }
}
