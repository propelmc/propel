//! `propel config [--idle-timeout DUR|off]` (spec §3.4): what Propel uses on this machine, and how
//! long it stays awake unused, where that is the user's to say.
//!
//! - **Windows:** `<engine> vm config --json` with the flag, if given. Memory and CPUs are WSL's, set
//!   in `%UserProfile%\.wslconfig`, which a bare `propel config` explains. The engine answers with its
//!   `VmStatus` (`name`, `status`, …), which has no idle timeout: `Idle sleep` (and `idle_timeout` in
//!   `--json`) is the value just set. The VM is named only with `--verbose`.
//! - **Linux, macOS:** Propel runs natively, without a VM to size or to keep awake: no flag shows
//!   the home, the runtime and that; `--idle-timeout` is an error. A runtime before 0.4 has a VM on
//!   macOS, which this `propel` can't change any more: either way it says how to get one that hasn't.
//!
//! An engine refusal because servers are running names `propel status`; "not set
//! up" points to `propel update runtime` when modules are installed, else to `propel install dev`.

use super::Run;
use crate::cli::ConfigArgs;
use crate::ctx::Os;
use crate::dispatch::resolve_engine;
use crate::engine;
use crate::engine::Engine;
use crate::error::{Error, Result, code};
use crate::state::Installed;
use serde_json::json;

/// What a bare `propel config` says where there is no VM.
pub const NATIVE: &str = "Propel runs natively here, with no VM resource cap.";
/// What it says of a runtime on macOS that has one.
const IN_VM: &str = "This version of the Propel runtime still runs in a Linux VM. Run 'propel update runtime' for one that runs natively, with no VM to configure.";
/// What it adds on Windows.
const WINDOWS_SHAPE: &str = "Memory and CPUs are WSL's: set them under [wsl2] in %UserProfile%\\.wslconfig, then run 'wsl --shutdown'. Here, --idle-timeout DUR|off sets how long an idle Propel waits before it sleeps.";

/// Where to go when the runtime isn't there or isn't set up.
fn set_up_hint(st: Option<&Installed>) -> &'static str {
    if st.is_some_and(|s| !s.modules.is_empty()) {
        "Run 'propel update runtime' to set it up again"
    } else {
        "Run 'propel install dev' to get started"
    }
}

/// The engine's refusal in user terms.
fn translate(e: Error, st: Option<&Installed>) -> Error {
    // The engine says "let them finish or `propel-engine kill --all`", relayed in `propel`
    // terms: the one translation of its kill command (engine.rs).
    let stop = engine::translate("propel-engine kill");
    if e.code == code::IN_USE || e.message.contains(&stop) {
        return Error::new(
            code::IN_USE,
            "A new idle timeout would end the servers that are running",
        )
        .with_hint("Stop them first: 'propel status' shows them")
        .with_details(*e.details);
    }
    if e.code == code::NOT_FOUND {
        return Error::new(&e.code, "The Propel runtime isn't set up yet").with_hint(set_up_hint(st));
    }
    e
}

/// Linux and macOS: what Propel uses here. Nothing of it is this command's to change.
fn show(r: &mut Run, a: &ConfigArgs, st: &Installed) -> Result<u8> {
    let ctx = r.ctx;
    let bin = resolve_engine(ctx, Some(st));
    let engine = bin.map(|b| Engine::new(ctx, &b.path));
    // One that can't say shows its error as its version.
    let in_vm = ctx.platform.os == Os::Macos && engine.as_ref().is_some_and(|e| e.in_vm().unwrap_or(false));
    let says = if in_vm { IN_VM } else { NATIVE };
    if a.idle_timeout.is_some() {
        return Err(Error::invalid("--idle-timeout applies on Windows only").with_hint(says));
    }
    let version = engine.map(|e| e.version()).transpose();
    let home = ctx.root.path().display().to_string();
    if r.global.json {
        r.json(&json!({
            "schema": "propel.config/v1",
            "platform": ctx.platform.os.name(),
            "home": home,
            "host": r.global.host,
            "native": !in_vm,
            "runtime_version": version.ok().flatten().map(|v| v.version),
        }));
        return Ok(0);
    }
    r.ui.header(&ctx.version);
    r.ui.info("Home", &home);
    match version {
        Ok(Some(v)) => r.ui.info("Runtime", &v.version),
        Ok(None) => r.ui.info("Runtime", "not installed"),
        Err(e) => r.ui.row(&r.ui.style.warning(&format!("Runtime: {}", e.message))),
    }
    if let Some(h) = &r.global.host {
        r.ui.info("Host", h);
    }
    r.ui.info("Resources", says);
    r.ui.end_view();
    Ok(0)
}

pub fn run(r: &mut Run, a: &ConfigArgs, state: &Result<Installed>) -> Result<u8> {
    let ctx = r.ctx;
    let st = state.as_ref().map_err(Clone::clone)?;
    if ctx.platform.os != Os::Windows {
        return show(r, a, st);
    }
    let bin = resolve_engine(ctx, Some(st)).ok_or_else(|| {
        Error::not_found("The Propel runtime isn't installed").with_hint(set_up_hint(Some(st)))
    })?;
    r.ui.header(&ctx.version);
    let sp = r.ui.spin(match a.idle_timeout {
        Some(_) => "Applying…",
        None => "Reading…",
    });
    let res = Engine::new(ctx, &bin.path)
        .host(r.global.host.as_deref())
        .verbose(r.global.verbose > 0)
        .vm_config(a.idle_timeout.as_deref(), &mut |l| sp.substatus(l));
    sp.finish();
    let v = res.map_err(|e| translate(e, Some(st)))?;
    if r.global.json {
        r.json(&json!({
            "schema": "propel.config/v1",
            "platform": ctx.platform.os.name(),
            "home": ctx.root.path().display().to_string(),
            "idle_timeout": a.idle_timeout,
            "runtime": v,
        }));
        return Ok(0);
    }
    if let Some(t) = &a.idle_timeout {
        r.ui.success("Updated", None);
        r.ui.end_block();
        r.ui.info("Idle sleep", t);
    }
    r.ui.status(WINDOWS_SHAPE);
    if r.global.verbose > 0 {
        let name = v["name"].as_str().unwrap_or("");
        let status = v["status"].as_str().unwrap_or("");
        r.ui.status(&format!("VM {name}: {status}"));
    }
    r.ui.end_view();
    Ok(0)
}

#[cfg(test)]
mod tests {
    use crate::ctx::Os;
    use crate::process::Output;
    use crate::testkit::TestEnv;

    fn windows_with_engine() -> TestEnv {
        let t = TestEnv::new().with_os(Os::Windows);
        t.save_state(&crate::testkit::installed(Some("0.2.0"), &[]));
        t
    }

    /// `propel-engine vm config --json`: the engine's `VmStatus` (wsl.rs), as its serializer writes it
    /// (no idle timeout in it).
    const STATUS: &str = r#"{"name":"propel","status":"running","distro_dir":"D:\\propel\\wsl","api":"http://127.0.0.1:7171","daemon":{"version":"0.2.0","build_id":"1e7c19e00000","current":true,"instances":0,"prepares_in_flight":0,"backend":"gvisor"}}"#;

    #[test]
    fn linux_and_macos_are_native() {
        for (os, name) in [(Os::Linux, "linux"), (Os::Macos, "macos")] {
            let mut t = TestEnv::new().with_os(os);
            let home = t.root().path().display().to_string();
            let o = t.run(&["config"]);
            assert_eq!(o.code, 0, "{o:?}");
            for says in [
                &format!("Home  {home}\n"),
                "Runtime  not installed",
                "runs natively here",
            ] {
                assert!(o.out.contains(says), "{says}: {}", o.out);
            }
            let o = t.run(&["config", "--idle-timeout", "off"]);
            assert_eq!(o.code, 14);
            assert!(o.err.contains("applies on Windows only"), "{}", o.err);
            assert!(t.runner.calls().is_empty(), "there is no runtime to ask");

            t.save_state(&crate::testkit::installed(Some("0.4.0"), &[]));
            t.engine_ok();
            t.engine_vm(false);
            t.env.set("PROPEL_HOST", "http://h:1");
            let o = t.run(&["config"]);
            for says in ["Runtime  0.4.0\n", "Host  http://h:1\n"] {
                assert!(o.out.contains(says), "{says}: {}", o.out);
            }
            let v = t.run(&["config", "--json"]).json();
            assert_eq!((&v["native"], &v["platform"]), (&true.into(), &name.into()));
            assert_eq!(
                (&v["home"], &v["runtime_version"]),
                (&home.into(), &"0.4.0".into())
            );

            t.runner.on_engine("version", |_| Output::failed(1, "crash"));
            let o = t.run(&["config"]);
            assert_eq!(o.code, 0, "{o:?}");
            assert!(
                o.out.contains("⚠  Runtime: the Propel runtime failed"),
                "{}",
                o.out
            );
        }
    }

    /// Its servers are in a VM that this `propel` has no flags for any more. Only the runtime knows: a
    /// build of an unreleased one has the version of the last release.
    #[test]
    fn a_runtime_that_still_has_a_vm_on_macos_isnt_called_native() {
        for native in [false, true] {
            let t = TestEnv::new().with_os(Os::Macos);
            t.save_state(&crate::testkit::installed(Some("0.3.1"), &[]));
            t.engine_ok();
            t.engine_vm(!native);
            let o = t.run(&["config"]);
            assert_eq!(o.code, 0, "{o:?}");
            assert_eq!(o.out.contains("runs natively here"), native, "{}", o.out);
            assert_eq!(
                o.out.contains("Run 'propel update runtime'"),
                !native,
                "{}",
                o.out
            );
            assert_eq!(t.run(&["config", "--json"]).json()["native"], native);
            let o = t.run(&["config", "--idle-timeout", "off"]);
            assert_eq!(o.code, 14);
            assert_eq!(
                o.err.contains("Run 'propel update runtime'"),
                !native,
                "{}",
                o.err
            );
        }
    }

    #[test]
    fn windows_sets_the_idle_timeout_and_points_to_wslconfig() {
        let t = windows_with_engine();
        t.runner.on_engine("vm", |_| Output::ok(STATUS));
        let o = t.run(&["config", "--idle-timeout", "1h"]);
        assert_eq!(o.code, 0, "{o:?}");
        assert!(
            o.out.contains("✓  Updated") && o.out.contains("  ➜  Idle sleep  1h\n"),
            "{}",
            o.out
        );
        assert_eq!(t.runner.engine_calls()[0], "vm config --json --idle-timeout 1h");
        // A bare `propel config` is never an empty view: it says where the rest is set.
        let o = t.run(&["config"]);
        assert_eq!(o.code, 0, "{o:?}");
        for says in [".wslconfig", "wsl --shutdown", "--idle-timeout"] {
            assert!(o.out.contains(says), "{says}: {}", o.out);
        }
        assert!(
            !o.out.contains("VM ") && !o.out.contains("Idle sleep"),
            "{}",
            o.out
        );
        assert_eq!(t.runner.engine_calls()[1], "vm config --json");
        assert!(t.run(&["config", "-v"]).out.contains("VM propel: running"));

        let v = t.run(&["config", "--json"]).json();
        assert_eq!(
            (&v["platform"], &v["runtime"]["name"]),
            (&"windows".into(), &"propel".into())
        );
        assert!(v["idle_timeout"].is_null());
        let v = t.run(&["config", "--idle-timeout", "off", "--json"]).json();
        assert_eq!(v["idle_timeout"], "off");
    }

    #[test]
    fn busy_and_missing_runtimes_are_translated() {
        let t = windows_with_engine();
        // However the runtime calls it.
        for busy in [
            r#"{"error":{"code":"invalid_argument","message":"propel runs ins_1; a new idle timeout restarts its daemon and ends them: let them finish or `propel-engine kill --all`, then this again"}}"#,
            r#"{"error":{"code":"in_use","message":"busy"}}"#,
        ] {
            t.runner.on_engine("vm", move |_| Output::failed(2, busy));
            let o = t.run(&["config", "--idle-timeout", "1h"]);
            assert_eq!(o.code, 13);
            assert!(
                o.err.contains("Stop them first: 'propel status' shows them"),
                "{}",
                o.err
            );
            assert!(!o.err.contains("propel-engine"), "{}", o.err);
        }

        let absent = |_: &crate::process::Cmd| {
            Output::failed(
                5,
                r#"{"error":{"code":"not_found","message":"WSL distro \"propel (run `propel-engine setup` to create it)\" not found"}}"#,
            )
        };
        t.runner.on_engine("vm", absent);
        let o = t.run(&["config"]);
        assert_eq!(o.code, 14);
        assert!(
            o.err.contains("isn't set up yet") && o.err.contains("propel install dev"),
            "{}",
            o.err
        );
        // With a module installed, setting up again is `propel update runtime`.
        let t = windows_with_engine();
        let mut s = t.state();
        t.installed_module(&mut s, "dev", "0.1.0", "0.2.0");
        t.save_state(&s);
        t.runner.on_engine("vm", absent);
        let o = t.run(&["config"]);
        assert!(o.err.contains("Run 'propel update runtime'"), "{}", o.err);

        t.runner.on_engine("vm", |_| Output::failed(1, "boom"));
        assert_eq!(t.run(&["config"]).code, 1);

        let o = TestEnv::new().with_os(Os::Windows).run(&["config"]);
        assert_eq!(o.code, 14);
        assert!(o.err.contains("isn't installed"));
    }
}
