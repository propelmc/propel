//! `propel config [--memory GiB] [--cpus N] [--disk GiB] [--idle-timeout DUR|off]` (spec §3.4):
//! the resources Propel's servers get, in user terms.
//!
//! - **macOS:** `<engine> vm config --json` with the flags given (none: the current values),
//!   rendered as `Memory`, `CPUs` and `Disk`; the VM is named only with `--verbose`.
//! - **Windows:** `--idle-timeout` (and no flag) goes to the engine; memory, CPUs and disk are
//!   WSL's, set in `%UserProfile%\.wslconfig`, which the error (and a bare `propel config`)
//!   explains.
//! - **Linux:** Propel runs natively, without a VM to size: no flag prints that; a flag is an
//!   error saying the flags apply to macOS and Windows.
//!
//! The engine answers with its `VmStatus` (`name`, `status`, `cpus?`, `memory_gib?`,
//! `disk_gib?`, …), which has no idle timeout: `Idle sleep` (and `idle_timeout` in `--json`)
//! is the value just set, when `--idle-timeout` was given.
//!
//! An engine refusal because servers are running becomes "Stop running Propel servers before
//! changing memory or CPU limits."; "not set up" points to `propel update engine` when modules
//! are installed, else to `propel install dev`.

use super::Run;
use crate::cli::ConfigArgs;
use crate::ctx::Os;
use crate::dispatch::resolve_engine;
use crate::engine;
use crate::engine::Engine;
use crate::error::{Error, Result, code};
use crate::state::Installed;
use serde_json::{Value, json};

pub const LINUX_NATIVE: &str = "Linux runs Propel natively with no VM resource cap.";
/// What a bare `propel config` adds on Windows, where `--idle-timeout` is the one flag.
const WINDOWS_SHAPE: &str = "Memory and CPUs are WSL's: set them under [wsl2] in %UserProfile%\\.wslconfig. Here, --idle-timeout DUR|off sets how long an idle Propel waits before it sleeps.";

fn shape_flags(a: &ConfigArgs) -> Vec<(&'static str, String)> {
    [("--memory", a.memory), ("--cpus", a.cpus), ("--disk", a.disk)]
        .into_iter()
        .filter_map(|(k, v)| v.map(|v| (k, v.to_string())))
        .collect()
}

/// Where to go when the runtime isn't there or isn't set up.
fn set_up_hint(st: Option<&Installed>) -> &'static str {
    if st.is_some_and(|s| !s.modules.is_empty()) {
        "Run 'propel update engine' to set it up again"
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
            &e.code,
            "Stop running Propel servers before changing memory or CPU limits.",
        )
        .with_details(*e.details);
    }
    if e.code == code::NOT_FOUND {
        return Error::new(&e.code, "The Propel runtime isn't set up yet").with_hint(set_up_hint(st));
    }
    e
}

pub fn run(r: &mut Run, a: &ConfigArgs, state: &Result<Installed>) -> Result<u8> {
    let ctx = r.ctx;
    let shape = shape_flags(a);
    match ctx.platform.os {
        Os::Linux => {
            if !shape.is_empty() || a.idle_timeout.is_some() {
                return Err(Error::invalid(
                    "--memory, --cpus, --disk and --idle-timeout apply on macOS and Windows only",
                )
                .with_hint(LINUX_NATIVE));
            }
            if r.global.json {
                r.json(&json!({ "schema": "propel.config/v1", "platform": "linux", "native": true }));
            } else {
                r.ui.header(&ctx.version);
                r.ui.info("Resources", LINUX_NATIVE);
                r.ui.end_view();
            }
            return Ok(0);
        }
        Os::Windows if !shape.is_empty() => {
            return Err(
                Error::unsupported("On Windows, Propel's memory, CPUs and disk are WSL's")
                    .with_detail("Set `memory=` and `processors=` under [wsl2] in %UserProfile%\\.wslconfig")
                    .with_hint("Then run 'wsl --shutdown' to apply them"),
            );
        }
        _ => {}
    }
    let st = state.as_ref().map_err(Clone::clone)?;
    let bin = resolve_engine(ctx, Some(st)).ok_or_else(|| {
        Error::not_found("The Propel runtime isn't installed").with_hint(set_up_hint(Some(st)))
    })?;
    let mut flags = shape;
    if let Some(t) = &a.idle_timeout {
        flags.push(("--idle-timeout", t.clone()));
    }
    r.ui.header(&ctx.version);
    let changing = !flags.is_empty();
    let sp = r.ui.spin(if changing { "Applying…" } else { "Reading…" });
    let res = Engine::new(ctx, &bin.path)
        .host(r.global.host.as_deref())
        .verbose(r.global.verbose > 0)
        .vm_config(&flags, &mut |l| sp.substatus(l));
    sp.finish();
    let v = res.map_err(|e| translate(e, Some(st)))?;
    if r.global.json {
        r.json(&json!({
            "schema": "propel.config/v1",
            "platform": ctx.platform.os.name(),
            "memory_gib": v.get("memory_gib"),
            "cpus": v.get("cpus"),
            "disk_gib": v.get("disk_gib"),
            "idle_timeout": a.idle_timeout,
            "runtime": v,
        }));
        return Ok(0);
    }
    if changing {
        r.ui.success("Updated", None);
        r.ui.end_block();
    }
    let show = |v: &Value, unit: &str| match v {
        Value::Number(n) => Some(format!("{n}{unit}")),
        Value::String(s) => Some(s.clone()),
        _ => None,
    };
    for (label, key, unit) in [
        ("Memory", "memory_gib", " GiB"),
        ("CPUs", "cpus", ""),
        ("Disk", "disk_gib", " GiB"),
    ] {
        if let Some(s) = v.get(key).and_then(|x| show(x, unit)) {
            r.ui.info(label, &s);
        }
    }
    if let Some(t) = &a.idle_timeout {
        r.ui.info("Idle sleep", t);
    }
    if ctx.platform.os == Os::Windows {
        r.ui.status(WINDOWS_SHAPE);
    }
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

    fn mac_with_engine() -> TestEnv {
        let t = TestEnv::new().with_os(Os::Macos);
        let s = crate::testkit::installed(Some("0.2.0"), &[]);
        t.save_state(&s);
        t
    }

    /// `propel-engine vm config --json` on macOS: the engine's `VmStatus` (bridge.rs), as its
    /// serializer writes it (no idle timeout in it).
    const STATUS: &str = r#"{"name":"propel-vm","status":"running","cpus":8,"memory_gib":6,"disk_gib":60,"lima_home":"/opt/u/.propel/lima","socket":"/opt/u/.propel/lima/propel-vm/sock/propel.sock","daemon":{"version":"0.2.0","build_id":"1e7c19e00000","current":true,"instances":0,"prepares_in_flight":0}}"#;
    /// The same on Windows: WSL's distro, without a shape.
    const WSL_STATUS: &str = r#"{"name":"propel","status":"running","distro_dir":"D:\\propel\\wsl","api":"http://127.0.0.1:7171","daemon":{"version":"0.2.0","build_id":"1e7c19e00000","current":true,"instances":0,"prepares_in_flight":0,"backend":"gvisor"}}"#;

    #[test]
    fn linux_is_native() {
        let t = TestEnv::new();
        let o = t.run(&["config"]);
        assert_eq!(o.code, 0);
        assert!(
            o.out
                .contains("Linux runs Propel natively with no VM resource cap.")
        );
        let o = t.run(&["config", "--json"]);
        assert_eq!(o.json()["native"], true);
        let o = t.run(&["config", "--memory", "8"]);
        assert_eq!(o.code, 2);
        assert!(o.err.contains("apply on macOS and Windows only"), "{}", o.err);
        assert_eq!(t.run(&["config", "--idle-timeout", "off"]).code, 2);
        assert!(t.runner.calls().is_empty());
    }

    #[test]
    fn macos_shows_resources_without_vm_jargon() {
        let t = mac_with_engine();
        t.runner.on_engine("vm", |_| Output::ok(STATUS));
        let o = t.run(&["config"]);
        assert_eq!(o.code, 0, "{o:?}");
        assert!(
            o.out
                .contains("  ➜  Memory  6 GiB\n  ➜  CPUs  8\n  ➜  Disk  60 GiB\n\n"),
            "{}",
            o.out
        );
        assert!(!o.out.contains("VM") && !o.out.contains("Lima") && !o.out.contains("propel-vm"));
        let o = t.run(&["config", "-v"]);
        assert!(o.out.contains("VM propel-vm: running"));
        let calls = t.runner.engine_calls();
        assert_eq!(calls[0], "vm config --json");
    }

    #[test]
    fn macos_changes_resources() {
        let t = mac_with_engine();
        t.runner.on_engine("vm", |_| Output::ok(STATUS));
        let o = t.run(&[
            "config",
            "--memory",
            "6",
            "--cpus",
            "8",
            "--disk",
            "60",
            "--idle-timeout",
            "30m",
        ]);
        assert_eq!(o.code, 0, "{o:?}");
        assert!(o.out.contains("✓  Updated"));
        // The idle timeout is the one just set: the engine's answer has none.
        assert!(o.out.contains("  ➜  Idle sleep  30m\n"), "{}", o.out);
        assert_eq!(
            t.runner.engine_calls()[0],
            "vm config --json --memory 6 --cpus 8 --disk 60 --idle-timeout 30m"
        );
        let o = t.run(&["config", "--json"]);
        let v = o.json();
        assert_eq!(
            (v["memory_gib"].as_u64(), v["platform"].as_str()),
            (Some(6), Some("macos"))
        );
        assert!(v["idle_timeout"].is_null());
        assert_eq!(v["runtime"]["name"], "propel-vm");
        let v = t.run(&["config", "--idle-timeout", "off", "--json"]).json();
        assert_eq!(v["idle_timeout"], "off");
    }

    #[test]
    fn busy_and_missing_runtimes_are_translated() {
        let t = mac_with_engine();
        t.runner.on_engine("vm", |_| {
            Output::failed(2, r#"{"error":{"code":"invalid_argument","message":"propel-vm runs ins_1; Lima changes a stopped VM, and stopping it ends them: let them finish or `propel-engine kill --all`, then this again"}}"#)
        });
        let o = t.run(&["config", "--memory", "8"]);
        assert_eq!(o.code, 2);
        assert!(
            o.err
                .contains("Stop running Propel servers before changing memory or CPU limits."),
            "{}",
            o.err
        );
        assert!(!o.err.contains("propel-engine"));

        let t = mac_with_engine();
        t.runner.on_engine("vm", |_| {
            Output::failed(5, r#"{"error":{"code":"not_found","message":"Lima VM \"propel-vm (run `propel-engine setup` to create it)\" not found"}}"#)
        });
        let o = t.run(&["config"]);
        assert_eq!(o.code, 5);
        assert!(
            o.err.contains("isn't set up yet") && o.err.contains("propel install dev"),
            "{}",
            o.err
        );
        // With a module installed, setting up again is `propel update engine`.
        let t = mac_with_engine();
        let mut s = t.state();
        t.installed_module(&mut s, "dev", "0.1.0", "0.2.0");
        t.save_state(&s);
        t.runner.on_engine("vm", |_| {
            Output::failed(5, r#"{"error":{"code":"not_found","message":"Lima VM \"propel-vm (run `propel-engine setup` to create it)\" not found"}}"#)
        });
        let o = t.run(&["config"]);
        assert!(o.err.contains("Run 'propel update engine'"), "{}", o.err);
        t.runner.on_engine("vm", |_| {
            Output::failed(2, r#"{"error":{"code":"in_use","message":"busy"}}"#)
        });
        assert!(
            t.run(&["config", "--cpus", "2"])
                .err
                .contains("Stop running Propel servers")
        );

        let t = mac_with_engine();
        t.runner.on_engine("vm", |_| Output::failed(1, "boom"));
        assert_eq!(t.run(&["config"]).code, 1);

        let t = TestEnv::new().with_os(Os::Macos);
        let o = t.run(&["config"]);
        assert_eq!(o.code, 5);
        assert!(o.err.contains("isn't installed"));
    }

    #[test]
    fn windows_points_to_wslconfig() {
        let t = TestEnv::new().with_os(Os::Windows);
        let o = t.run(&["config", "--memory", "8"]);
        assert_eq!(o.code, 8);
        assert!(
            o.err.contains(".wslconfig") && o.err.contains("wsl --shutdown"),
            "{}",
            o.err
        );
        let s = crate::testkit::installed(Some("0.2.0"), &[]);
        t.save_state(&s);
        t.runner.on_engine("vm", |_| Output::ok(WSL_STATUS));
        let o = t.run(&["config", "--idle-timeout", "1h"]);
        assert_eq!(o.code, 0, "{o:?}");
        assert!(o.out.contains("Idle sleep  1h"));
        assert_eq!(t.runner.engine_calls()[0], "vm config --json --idle-timeout 1h");
        // A bare `propel config` is never an empty view: it says where the shape is set.
        let o = t.run(&["config"]);
        assert_eq!(o.code, 0, "{o:?}");
        assert!(
            o.out.contains(".wslconfig") && o.out.contains("--idle-timeout"),
            "{}",
            o.out
        );
        assert!(!o.out.contains("Memory  "), "{}", o.out);
    }
}
