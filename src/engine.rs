//! A client of `propel-engine`'s stable machine CLI (`docs/api-v1.md` "Machine CLI"):
//! `connect --json [--no-start]`, `setup --json [--ci]`, `uninstall [--force] [--purge] --json`,
//! `doctor --json`, `version --json` and `vm config --json`, and of `ls`, `kill` and `snapshots`, whose
//! `--json` is what its HTTP API answers (servers.rs). Each runs to completion through the
//! [`Runner`](crate::process::Runner): the result is one JSON object on stdout, progress lines
//! on stderr (streamed to the caller), a failure the engine's error body on stderr.
//!
//! Users never see the engine: an engine error is relayed with its code (`propel`'s exit code for it),
//! but its message and remedy are rewritten into `propel` terms by [`translate`] (`propel-engine
//! setup` → `propel update runtime`, `propel-engine vm config` → `propel config`, …), and any
//! other mention of `propel-engine` becomes "the Propel runtime". Every string in the error's
//! `details` is translated too (`--json` prints them), and `--verbose` adds the engine's error
//! code as a detail line. Through `sudo`, the engine's path follows `--`, so no path is read
//! as one of sudo's options. On macOS and Windows, where the engine's home is `<root>` too, it
//! runs with `PROPEL_HOME` set to it: `<root>` may come from where `propel` is installed
//! (paths.rs), which a new shell's environment doesn't say.

use crate::ctx::{Ctx, Os};
use crate::error::{Error, Result, code};
use crate::process::{Cmd, Output};
use serde::Deserialize;
use serde_json::Value;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// `connect --json`'s answer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Connect {
    pub api: u32,
    pub running: bool,
    pub endpoint: String,
    #[serde(default)]
    pub token_file: Option<String>,
    pub engine: EngineVersion,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub features: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct EngineVersion {
    pub version: String,
    pub build_id: String,
}

/// `version --json`'s answer (the fields `propel` reads).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct VersionInfo {
    pub version: String,
    pub build_id: String,
    pub api: u32,
}

/// What is wrong with one that let its time run out ([`Engine::within`]).
pub const HANGS: &str = "the Propel runtime doesn't answer";
/// What to do about a runtime that doesn't answer.
pub const DOCTOR: &str = "Run 'propel doctor' to see what is wrong";

/// Engine commands mapped to what a user runs instead, longest first.
const COMMANDS: &[(&str, &str)] = &[
    ("propel-engine vm config", "propel config"),
    ("propel-engine vm upgrade", "propel update runtime"),
    ("propel-engine vm destroy", "propel uninstall --all"),
    ("propel-engine vm start", "propel doctor"),
    ("propel-engine vm status", "propel doctor"),
    ("propel-engine vm stop", "propel runtime stop"),
    ("propel-engine setup", "propel update runtime"),
    ("propel-engine uninstall", "propel uninstall --all"),
    ("propel-engine doctor", "propel doctor"),
    ("propel-engine version", "propel version"),
    ("propel-engine kill", "propel status"),
    ("propel-engine serve", "the Propel runtime"),
    ("propel-engine ls", "propel status"),
    ("propel-engine snapshots ls", "propel status"),
    ("propel-engine snapshots prune", "propel prune"),
    ("propel vm config", "propel config"),
    ("propel vm", "propel doctor"),
    ("propel setup", "propel update runtime"),
];

/// The engine's subcommands: `propel-engine <one of these>` is a command line, not a sentence
/// that names the program.
const SUBCOMMANDS: &[&str] = &[
    "build",
    "connect",
    "debug",
    "doctor",
    "exec",
    "hibernate",
    "init",
    "kill",
    "logs",
    "ls",
    "metadata",
    "network",
    "ping",
    "reset",
    "serve",
    "setup",
    "snap",
    "snapshots",
    "spawn",
    "uninstall",
    "version",
    "vm",
    "volumes",
    "wake",
];

/// What a user runs instead of the engine command `cmd` (`None`: `cmd` isn't one). A known
/// command matches the table; another engine command line becomes `propel doctor`.
fn translate_command(cmd: &str) -> Option<String> {
    let bare = cmd.trim().strip_prefix("sudo ").unwrap_or(cmd.trim());
    if let Some((_, to)) = COMMANDS
        .iter()
        .find(|(from, _)| bare == *from || bare.starts_with(&format!("{from} ")))
    {
        return Some((*to).to_owned());
    }
    let sub = bare.strip_prefix("propel-engine ")?.split_whitespace().next()?;
    SUBCOMMANDS.contains(&sub).then(|| "propel doctor".to_owned())
}

/// `text` with every engine command (the whole text, or a `quoted` one) in `propel` terms, and
/// any other mention of `propel-engine` as "Propel runtime".
pub fn translate(text: &str) -> String {
    if let Some(c) = translate_command(text) {
        return c;
    }
    let parts: Vec<&str> = text.split('`').collect();
    let balanced = parts.len() % 2 == 1;
    let mut out = String::new();
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            out.push('`');
        }
        let quoted = i % 2 == 1 && (balanced || i + 1 < parts.len());
        match translate_command(p).filter(|_| quoted) {
            Some(c) => out.push_str(&c),
            None => out.push_str(p),
        }
    }
    out.replace("propel-engine", "Propel runtime")
}

/// The engine binary at `path`, run by `ctx` (through `sudo` when asked).
pub struct Engine<'a> {
    ctx: &'a Ctx,
    pub path: PathBuf,
    sudo: bool,
    host: Option<String>,
    verbose: bool,
    limit: Option<Duration>,
}

impl<'a> Engine<'a> {
    pub fn new(ctx: &'a Ctx, path: &Path) -> Engine<'a> {
        Engine {
            ctx,
            path: path.to_path_buf(),
            sudo: false,
            host: None,
            verbose: false,
            limit: None,
        }
    }

    /// Runs it through `sudo`.
    pub fn sudo(mut self, sudo: bool) -> Engine<'a> {
        self.sudo = sudo;
        self
    }

    /// The daemon `--host` names (`PROPEL_HOST` for the engine).
    pub fn host(mut self, host: Option<&str>) -> Engine<'a> {
        self.host = host.map(str::to_owned);
        self
    }

    /// Ends a command that takes longer than `limit`, as one of a daemon that hangs. By itself the
    /// engine waits minutes for it.
    pub fn within(mut self, limit: Duration) -> Engine<'a> {
        self.limit = Some(limit);
        self
    }

    pub fn verbose(mut self, v: bool) -> Engine<'a> {
        self.verbose = v;
        self
    }

    fn cmd(&self, args: &[&str]) -> Result<Cmd> {
        let mut c = if self.sudo {
            let sudo = crate::dispatch::find_on_path(self.ctx, "sudo").ok_or_else(|| {
                Error::unsupported("this needs root, and sudo isn't installed")
                    .with_hint("Run the same command as root")
            })?;
            Cmd::new(sudo).arg("--").arg(self.path.as_os_str())
        } else {
            Cmd::new(&self.path)
        };
        c = c.args(args.iter().map(OsString::from));
        // Linux's engine keeps its files in system directories instead.
        if self.ctx.platform.os != Os::Linux {
            c = c.env("PROPEL_HOME", Some(self.ctx.root.path().into()));
        }
        if let Some(h) = &self.host {
            c = c.env("PROPEL_HOST", Some(h.into()));
        }
        c.timeout = self.limit;
        Ok(c)
    }

    fn run(&self, args: &[&str], progress: &mut dyn FnMut(&str)) -> Result<Output> {
        let c = self.cmd(args)?;
        let o = self
            .ctx
            .runner
            .run(&c, &mut |l| {
                if !is_error_line(l) {
                    progress(&translate(l));
                }
            })
            .map_err(|e| {
                Error::unsupported(format!(
                    "the Propel runtime ({}) can't be run: {e}",
                    self.path.display()
                ))
                .with_hint("Reinstall it: 'propel update runtime'")
            })?;
        if o.timed_out {
            return Err(Error::new(code::DAEMON_UNREACHABLE, HANGS).with_hint(DOCTOR));
        }
        Ok(o)
    }

    /// Runs `args` and returns its JSON result, or the relayed error.
    pub fn call(&self, args: &[&str], progress: &mut dyn FnMut(&str)) -> Result<Value> {
        let o = self.run(args, progress)?;
        if !o.success() {
            return Err(self.relay(&o));
        }
        serde_json::from_slice(&o.stdout).map_err(|e| {
            Error::internal(format!(
                "the Propel runtime answered `{}` with something that isn't JSON: {e}",
                args.join(" ")
            ))
        })
    }

    /// [`Engine::call`], read as a `T`.
    pub fn typed<T: serde::de::DeserializeOwned>(
        &self,
        args: &[&str],
        progress: &mut dyn FnMut(&str),
    ) -> Result<T> {
        let v = self.call(args, progress)?;
        serde_json::from_value(v).map_err(|e| {
            Error::internal(format!(
                "the Propel runtime's `{}` answer is malformed: {e}",
                args.join(" ")
            ))
        })
    }

    /// Starts the daemon if it sleeps.
    pub fn connect(&self) -> Result<Connect> {
        self.typed(&["connect", "--json"], &mut |_| {})
    }

    pub fn connect_no_start(&self) -> Result<Connect> {
        self.typed(&["connect", "--json", "--no-start"], &mut |_| {})
    }

    pub fn version(&self) -> Result<VersionInfo> {
        self.typed(&["version", "--json"], &mut |_| {})
    }

    /// `doctor --json`: its report, also when it exits non-zero over a failed check.
    pub fn doctor(&self) -> Result<Value> {
        let o = self.run(&["doctor", "--json"], &mut |_| {})?;
        match serde_json::from_slice::<Value>(&o.stdout) {
            Ok(v) if v.get("checks").is_some() => Ok(v),
            _ if !o.success() => Err(self.relay(&o)),
            _ => Err(Error::internal("the Propel runtime's doctor report is malformed")),
        }
    }

    pub fn setup(&self, ci: bool, progress: &mut dyn FnMut(&str)) -> Result<Value> {
        let mut args = vec!["setup", "--json"];
        if ci {
            args.push("--ci");
        }
        self.call(&args, progress)
    }

    pub fn uninstall(&self, force: bool, progress: &mut dyn FnMut(&str)) -> Result<Value> {
        let mut args = vec!["uninstall", "--purge", "--json"];
        if force {
            args.push("--force");
        }
        self.call(&args, progress)
    }

    /// The runtime's VM on Windows, with `idle_timeout` set if there is one.
    pub fn vm_config(&self, idle_timeout: Option<&str>, progress: &mut dyn FnMut(&str)) -> Result<Value> {
        let mut args = vec!["vm", "config", "--json"];
        if let Some(t) = idle_timeout {
            args.extend(["--idle-timeout", t]);
        }
        self.call(&args, progress)
    }

    /// Whether it runs in a VM of its own, as on Windows and, before 0.4, on macOS: one that
    /// doesn't has no `vm` commands. Its version doesn't tell: a build of an unreleased one has the
    /// number of the last release.
    pub fn in_vm(&self) -> Result<bool> {
        let o = self.run(&["vm", "config", "--json"], &mut |_| {})?;
        if o.success() {
            return Ok(true);
        }
        let e = self.relay(&o);
        match e.code.as_str() {
            code::ENV_UNSUPPORTED => Ok(false),
            // The VM isn't made yet.
            code::NOT_FOUND => Ok(true),
            _ => Err(e),
        }
    }

    /// The error a failed run reported (its JSON body, translated), else its stderr.
    fn relay(&self, o: &Output) -> Error {
        let text = o.stderr_str();
        let body = text.lines().rev().find_map(|l| {
            let v: Value = serde_json::from_str(l.trim()).ok()?;
            v.get("error").filter(|e| e.is_object()).cloned()
        });
        let Some(b) = body else {
            let tail: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            let mut e = Error::internal(match o.code {
                Some(c) => format!("the Propel runtime failed (exit {c})"),
                None => "the Propel runtime was killed".to_owned(),
            });
            for l in tail.iter().skip(tail.len().saturating_sub(5)) {
                e = e.with_detail(translate(l));
            }
            return e.with_hint(DOCTOR);
        };
        let code = b["code"].as_str().unwrap_or(code::INTERNAL);
        let message = b["message"].as_str().unwrap_or("the Propel runtime failed");
        let details = translate_value(b.get("details").cloned().unwrap_or(Value::Null));
        let mut e = Error::new(code, translate(message)).with_details(details.clone());
        let remedy = ["remedy", "hint"]
            .iter()
            .find_map(|k| details.get(*k).and_then(Value::as_str))
            .or_else(|| b.get("hint").and_then(Value::as_str));
        e.hint = remedy.map(translate).or_else(|| match code {
            code::DAEMON_UNREACHABLE => Some(DOCTOR.to_owned()),
            code::VERSION_MISMATCH => Some("Run 'propel update'".to_owned()),
            _ => None,
        });
        if self.verbose {
            e = e.with_detail(format!("the Propel runtime's error: {code}"));
        }
        e
    }
}

/// `v` with every string in it [`translate`]d.
fn translate_value(v: Value) -> Value {
    match v {
        Value::String(s) => Value::String(translate(&s)),
        Value::Array(a) => Value::Array(a.into_iter().map(translate_value).collect()),
        Value::Object(o) => Value::Object(o.into_iter().map(|(k, v)| (k, translate_value(v))).collect()),
        v => v,
    }
}

/// Whether `line` is the engine's final error body (relayed, not shown as progress).
fn is_error_line(line: &str) -> bool {
    line.trim_start().starts_with("{\"error\"")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::TestEnv;

    #[test]
    fn translates_engine_commands() {
        assert_eq!(
            translate("sudo propel-engine setup --ci"),
            "propel update runtime"
        );
        assert_eq!(
            translate("propel-engine vm config --idle-timeout 1h"),
            "propel config"
        );
        assert_eq!(
            translate("propel-engine uninstall --purge"),
            "propel uninstall --all"
        );
        assert_eq!(translate("propel-engine debug bundle"), "propel doctor");
        assert_eq!(translate("propel vm upgrade"), "propel doctor");
        assert_eq!(translate("propel setup"), "propel update runtime");
        assert_eq!(
            translate(
                "propel runs 2 instances; let them finish or `propel-engine kill --all`, then this again"
            ),
            "propel runs 2 instances; let them finish or `propel status`, then this again"
        );
        assert_eq!(
            translate("nothing set up (`propel-engine setup` first)"),
            "nothing set up (`propel update runtime` first)"
        );
        assert_eq!(translate("keep `ls -la` as is"), "keep `ls -la` as is");
        assert_eq!(
            translate("a propel-engine build is running"),
            "a Propel runtime build is running"
        );
        assert_eq!(translate("odd ` count"), "odd ` count");
        assert_eq!(translate_command("ls"), None);
        assert_eq!(translate_command("propel-engine"), None, "a mention");
        assert_eq!(
            translate_command("sudo propel-engine logs x"),
            Some("propel doctor".into())
        );
        assert_eq!(
            translate("propel-engine isn't running"),
            "Propel runtime isn't running"
        );
        assert_eq!(translate("`propel-engine` says hi"), "`Propel runtime` says hi");
    }

    /// Its home is `<root>` on macOS and Windows, so it is told; Linux's is its own.
    #[test]
    fn engine_home() {
        for (os, told) in [(Os::Macos, true), (Os::Windows, true), (Os::Linux, false)] {
            let t = TestEnv::new().with_os(os);
            t.runner.on_engine("version", |_| {
                Output::ok(r#"{"version":"0.2.0","build_id":"b1","api":1}"#)
            });
            let ctx = t.ctx();
            Engine::new(&ctx, Path::new("/e/propel-engine"))
                .version()
                .unwrap();
            let home = ("PROPEL_HOME".to_owned(), Some(t.root().path().into()));
            assert_eq!(t.runner.calls()[0].env.contains(&home), told, "{os:?}");
        }
    }

    #[test]
    fn calls_and_parses() {
        let t = TestEnv::new();
        t.runner.on_engine("version", |_| {
            Output::ok(r#"{"version":"0.2.0","build_id":"b1","api":1,"agent_sha256":"x"}"#)
        });
        t.runner.on_engine("connect", |_| {
            Output::ok(r#"{"api":1,"running":false,"endpoint":"unix:/run/propel/propel.sock","token_file":null,"engine":{"version":"0.2.0","build_id":"b1"},"backend":null,"features":[]}"#)
        });
        let ctx = t.ctx();
        let e = Engine::new(&ctx, Path::new("/e/propel-engine")).host(Some("http://h:1"));
        assert_eq!(e.version().unwrap().version, "0.2.0");
        let c = e.connect_no_start().unwrap();
        assert!(!c.running);
        assert_eq!(c.engine.build_id, "b1");
        let calls = t.runner.calls();
        assert_eq!(calls[1].args, ["connect", "--json", "--no-start"]);
        assert!(
            calls[1]
                .env
                .contains(&("PROPEL_HOST".to_owned(), Some("http://h:1".into())))
        );
    }

    #[test]
    fn relays_errors_translated() {
        let t = TestEnv::new();
        t.runner.on_engine("setup", |_| Output {
            code: Some(8),
            stdout: Vec::new(),
            stderr: br#"progress one
{"error":{"code":"env_unsupported","message":"KVM is missing: run `sudo propel-engine setup`","retryable":false,"details":{"remedy":"sudo propel-engine setup --ci","id":"propel (run `propel-engine setup` first)","dependents":["propel-engine vm stop",3],"n":2}}}
"#
            .to_vec(),
            ..Output::default()
        });
        let ctx = t.ctx();
        let mut lines = Vec::new();
        let e = Engine::new(&ctx, Path::new("/e/propel-engine"))
            .verbose(true)
            .setup(true, &mut |l| lines.push(l.to_owned()))
            .unwrap_err();
        assert_eq!(e.code, "env_unsupported");
        assert_eq!(e.exit_code(), 13);
        assert_eq!(e.message, "KVM is missing: run `propel update runtime`");
        assert_eq!(e.hint.as_deref(), Some("propel update runtime"));
        assert_eq!(e.detail, ["the Propel runtime's error: env_unsupported"]);
        assert_eq!(
            *e.details,
            serde_json::json!({
                "remedy": "propel update runtime",
                "id": "propel (run `propel update runtime` first)",
                "dependents": ["propel runtime stop", 3],
                "n": 2,
            })
        );
        assert!(
            !serde_json::to_string(&e.details)
                .unwrap()
                .contains("propel-engine")
        );
        assert_eq!(lines, ["progress one"]);
        assert_eq!(t.runner.calls()[0].args, ["setup", "--json", "--ci"]);
    }

    /// What isn't an answer isn't a yes: there is a VM only where the runtime says so.
    #[test]
    fn a_runtime_that_fails_has_no_vm() {
        let t = TestEnv::new();
        let ctx = t.ctx();
        let e = Engine::new(&ctx, Path::new("/e/propel-engine"));
        for (code, vm) in [
            ("env_unsupported", Some(false)),
            ("not_found", Some(true)),
            ("internal", None),
        ] {
            t.runner.on_engine("vm", move |_| {
                Output::failed(1, format!(r#"{{"error":{{"code":"{code}","message":"m"}}}}"#))
            });
            assert_eq!(e.in_vm().ok(), vm, "{code}");
        }
    }

    #[test]
    fn a_common_error_without_a_remedy_gets_the_contracts_line() {
        for (code, hint) in [
            (
                "daemon_unreachable",
                Some("Run 'propel doctor' to see what is wrong"),
            ),
            ("version_mismatch", Some("Run 'propel update'")),
            ("not_found", None),
        ] {
            let t = TestEnv::new();
            t.runner.on_engine("version", move |_| {
                Output::failed(3, format!(r#"{{"error":{{"code":"{code}","message":"x"}}}}"#))
            });
            let e = Engine::new(&t.ctx(), Path::new("/e")).version().unwrap_err();
            assert_eq!((e.code.as_ref(), e.hint.as_deref()), (code, hint));
        }
    }

    #[test]
    fn non_json_failures() {
        let t = TestEnv::new();
        t.runner
            .on_engine("uninstall", |_| Output::failed(1, "line one\nboom\n"));
        t.runner.on_engine("vm", |_| Output {
            code: None,
            ..Output::default()
        });
        t.runner.on_engine("version", |_| Output::ok("not json"));
        t.runner.on_engine("connect", |_| Output::ok(r#"{"api":1}"#));
        let ctx = t.ctx();
        let e = Engine::new(&ctx, Path::new("/e"));
        let err = e.uninstall(true, &mut |_| {}).unwrap_err();
        assert_eq!(err.message, "the Propel runtime failed (exit 1)");
        assert_eq!(err.detail, ["line one", "boom"]);
        assert_eq!(
            t.runner.calls()[0].args,
            ["uninstall", "--purge", "--json", "--force"]
        );
        let err = e.vm_config(Some("1h"), &mut |_| {}).unwrap_err();
        assert!(err.message.contains("killed"));
        assert_eq!(
            t.runner.calls()[1].args,
            ["vm", "config", "--json", "--idle-timeout", "1h"]
        );
        assert!(e.version().unwrap_err().message.contains("isn't JSON"));
        assert!(e.connect_no_start().unwrap_err().message.contains("malformed"));
    }

    #[test]
    fn doctor_reads_failing_reports() {
        let t = TestEnv::new();
        t.runner.on_engine("doctor", |_| Output {
            code: Some(1),
            stdout: br#"{"schema":"propel.doctor/v1","ok":false,"checks":[]}"#.to_vec(),
            ..Output::default()
        });
        let ctx = t.ctx();
        assert_eq!(Engine::new(&ctx, Path::new("/e")).doctor().unwrap()["ok"], false);
        let t = TestEnv::new();
        t.runner.on_engine("doctor", |_| {
            Output::failed(3, r#"{"error":{"code":"daemon_unreachable","message":"x"}}"#)
        });
        let ctx = t.ctx();
        assert_eq!(
            Engine::new(&ctx, Path::new("/e")).doctor().unwrap_err().code,
            "daemon_unreachable"
        );
        let t = TestEnv::new();
        t.runner.on_engine("doctor", |_| Output::ok("{}"));
        let ctx = t.ctx();
        assert!(
            Engine::new(&ctx, Path::new("/e"))
                .doctor()
                .unwrap_err()
                .message
                .contains("malformed")
        );
    }

    #[test]
    fn sudo_and_spawn_failures() {
        let t = TestEnv::new();
        let ctx = t.ctx();
        // No sudo on this PATH.
        let e = Engine::new(&ctx, Path::new("/e"))
            .sudo(true)
            .version()
            .unwrap_err();
        assert_eq!(e.code, "env_unsupported");
        assert!(e.message.contains("sudo"));
        let t = TestEnv::new();
        let sudo = t.fake_tool("sudo");
        t.runner.on_engine("version", |_| {
            Output::ok(r#"{"version":"0.2.0","build_id":"b","api":1}"#)
        });
        let ctx = t.ctx();
        Engine::new(&ctx, Path::new("/e/propel-engine"))
            .sudo(true)
            .version()
            .unwrap();
        let c = &t.runner.calls()[0];
        assert_eq!(c.program, sudo);
        assert_eq!(c.args[..2], ["--", "/e/propel-engine"]);
        assert_eq!(crate::testkit::engine_path(c), Path::new("/e/propel-engine"));
        assert_eq!(crate::testkit::engine_args(c), ["version", "--json"]);
        // A runner that can't start it.
        let t = TestEnv::new();
        t.runner.fail_spawn("/e/broken");
        let ctx = t.ctx();
        let e = Engine::new(&ctx, Path::new("/e/broken")).version().unwrap_err();
        assert!(e.message.contains("can't be run"));
    }

    #[test]
    fn error_lines() {
        assert!(is_error_line(r#"{"error":{}}"#));
        assert!(!is_error_line("progress"));
    }
}
