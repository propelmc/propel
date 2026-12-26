//! `propel version [--json]` (spec §3.4): this `propel`, the active engine (`version --json`:
//! version and build id; on Linux also the root-owned system copy the service runs), and every
//! installed module. One that a `PROPEL_MODULE_*` variable names is shown with it, but not in `--json`.
//!
//! `--json`: `{"schema": "propel.version/v1", "cli": {"version"}, "runtime": {"version",
//! "build_id", "api", "source", "path", "system"} | null, "runtime_error": string?, "modules":
//! {name: {"version", "summary"}}}`. `engine` and `engine_error` are their names before, with the same values.

use super::Run;
use super::install;
use crate::ctx::Os;
use crate::dispatch::{self, EngineSource, resolve_engine};
use crate::engine::Engine;
use crate::error::Result;
use crate::state::Installed;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub fn run(r: &mut Run, state: &Result<Installed>) -> Result<u8> {
    let ctx = r.ctx;
    let st = state.as_ref().map_err(Clone::clone)?;
    let mut engine = Value::Null;
    let mut engine_error = None;
    if let Some(bin) = resolve_engine(ctx, Some(st)) {
        let source = match bin.source {
            EngineSource::Override => "override",
            EngineSource::Managed => "managed",
            EngineSource::Path => "path",
        };
        match Engine::new(ctx, &bin.path).version() {
            Ok(v) => {
                engine = json!({
                    "version": v.version, "build_id": v.build_id, "api": v.api,
                    "source": source, "path": bin.path, "system": null,
                });
            }
            Err(e) => engine_error = Some(e.message),
        }
        if ctx.platform.os == Os::Linux
            && let Some(sys) = install::system_engine(ctx)
            && let Ok(v) = Engine::new(ctx, &sys).version()
            && engine.is_object()
        {
            engine["system"] = json!({ "path": sys, "version": v.version, "build_id": v.build_id });
        }
    }
    let modules: serde_json::Map<String, Value> = st
        .modules
        .iter()
        .map(|(n, m)| (n.clone(), json!({ "version": m.version, "summary": m.summary })))
        .collect();
    if r.global.json {
        let mut v = json!({
            "schema": "propel.version/v1",
            "cli": { "version": ctx.version },
            "runtime": engine,
            // Its name before.
            "engine": engine,
            "modules": modules,
        });
        if let Some(e) = engine_error {
            v["runtime_error"] = e.clone().into();
            v["engine_error"] = e.into();
        }
        r.json(&v);
        return Ok(0);
    }
    r.ui.header(&ctx.version);
    if !r.ui.human() {
        // The header has it otherwise.
        r.ui.info("propel", &ctx.version);
    }
    if engine.is_object() {
        let mut s = format!(
            "{} {}",
            engine["version"].as_str().unwrap_or(""),
            r.ui.style
                .dim(&format!("(build {})", engine["build_id"].as_str().unwrap_or("")))
        );
        if engine["source"] == "override" {
            s.push_str(&r.ui.style.dim(" from PROPEL_ENGINE"));
        }
        r.ui.info("Runtime", &s);
        if let Some(sys) = engine["system"].as_object() {
            let sv = sys["version"].as_str().unwrap_or("");
            let note = if engine["version"].as_str() == Some(sv) {
                format!("{sv} (the Linux service runs it)")
            } else {
                format!("{sv}: the Linux service runs another version; 'propel update runtime' sets it up")
            };
            r.ui.info("Service", &note);
        }
    } else if let Some(e) = &engine_error {
        r.ui.row(&r.ui.style.warning(&format!("Runtime: {e}")));
    } else {
        r.ui.info("Runtime", &r.ui.style.dim("not installed"));
    }
    r.ui.end_block();
    let mut modules: BTreeMap<_, _> = (st.modules.iter())
        .map(|(n, m)| (n.clone(), m.version.clone()))
        .collect();
    for o in dispatch::module_overrides(&ctx.env) {
        let from = r.ui.style.dim(&format!("from {}", o.var));
        modules.insert(o.name, format!("{} {from}", o.program));
    }
    if modules.is_empty() {
        r.ui.status(crate::cli::NO_MODULES);
    }
    for (n, what) in &modules {
        r.ui.info(n, what);
    }
    r.ui.end_view();
    Ok(0)
}

#[cfg(test)]
mod tests {
    use crate::process::Output;
    use crate::testkit::{TestEnv, module_state};

    #[test]
    fn bare_install() {
        let t = TestEnv::new();
        let o = t.run(&["version"]);
        assert_eq!(o.code, 0);
        assert!(
            o.out
                .contains("  ✈  Propel v0.1.0\n\n  ➜  Runtime  not installed\n\n  No modules installed yet."),
            "{}",
            o.out
        );
        let v = t.run(&["version", "--json"]).json();
        assert_eq!(v["cli"]["version"], "0.1.0");
        assert!(v["engine"].is_null());
        assert_eq!(v["modules"], serde_json::json!({}));
    }

    #[test]
    fn engine_and_modules() {
        let t = TestEnv::new();
        t.engine_ok();
        let mut s = crate::testkit::installed(Some("0.2.0"), &[]);
        s.modules.insert("dev".into(), module_state("0.1.0", "Live"));
        t.save_state(&s);
        t.system_engine("0.1.9");
        let o = t.run(&["version"]);
        assert_eq!(o.code, 0, "{o:?}");
        assert!(
            o.out.contains("  ➜  Runtime  0.2.0 (build build-0.2.0)\n"),
            "{}",
            o.out
        );
        assert!(
            o.out
                .contains("  ➜  Service  0.1.9: the Linux service runs another version"),
            "{}",
            o.out
        );
        assert!(o.out.contains("  ➜  dev  0.1.0\n"));
        // What was asked for is said with -q too.
        let o = t.run(&["version", "-q"]);
        for row in ["propel  0.1.0\n", "Runtime  0.2.0", "dev  0.1.0\n"] {
            assert!(o.out.contains(row), "{}", o.out);
        }
        let v = t.run(&["version", "--json"]).json();
        assert_eq!(v["runtime"], v["engine"]);
        assert_eq!(v["engine"]["version"], "0.2.0");
        assert_eq!(v["engine"]["source"], "managed");
        assert_eq!(v["engine"]["system"]["version"], "0.1.9");
        assert_eq!(v["modules"]["dev"]["version"], "0.1.0");
        t.system_engine("0.2.0");
        let o = t.run(&["version"]);
        assert!(
            o.out.contains("  ➜  Service  0.2.0 (the Linux service runs it)"),
            "{}",
            o.out
        );
    }

    #[test]
    fn override_and_failures() {
        let mut t = TestEnv::new();
        t.env.set("PROPEL_ENGINE", "/opt/dev/0.9.0/propel-engine");
        t.engine_ok();
        let o = t.run(&["version"]);
        assert!(
            o.out.contains("0.9.0 (build build-0.9.0) from PROPEL_ENGINE"),
            "{}",
            o.out
        );
        assert_eq!(
            t.run(&["version", "--json"]).json()["engine"]["source"],
            "override"
        );

        let mut t = TestEnv::new();
        t.env.set("PROPEL_ENGINE", "/opt/broken");
        t.runner.on_engine("version", |_| Output::failed(1, "crash"));
        let o = t.run(&["version"]);
        assert!(
            o.out.contains("⚠  Runtime: the Propel runtime failed (exit 1)"),
            "{}",
            o.out
        );
        let v = t.run(&["version", "--json"]).json();
        assert!(v["engine"].is_null());
        assert!(v["engine_error"].as_str().unwrap().contains("failed"));
    }

    #[test]
    fn engine_on_path() {
        let t = TestEnv::new();
        let p = t.fake_tool("propel-engine");
        t.engine_ok();
        let v = t.run(&["version", "--json"]).json();
        assert_eq!(v["engine"]["source"], "path");
        assert_eq!(v["engine"]["path"], p.to_string_lossy().as_ref());
    }
}
