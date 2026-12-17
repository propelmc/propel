use super::*;
use crate::process::Output;
use crate::testkit::{TestEnv, installed};

/// dev on engine 0.2.0, `<root>/bin` on PATH, everything answering.
fn healthy() -> TestEnv {
    let mut t = TestEnv::new();
    t.engine_ok();
    let mut s = installed(None, &[]);
    s.engine = Some(t.managed_engine("0.2.0"));
    t.installed_module(&mut s, "dev", "0.1.0", "0.2.0");
    t.save_state(&s);
    std::fs::create_dir_all(t.root().bin()).unwrap();
    let path = std::env::join_paths([t.root().bin(), t.path_dir()]).unwrap();
    t.env.set("PATH", path);
    module_says(
        &t,
        Output::ok(r#"{"checks":[{"id":"java","title":"Java","status":"pass","summary":"21"}]}"#),
    );
    t
}

fn module_says(t: &TestEnv, o: Output) {
    t.runner.on(
        |c| c.program.ends_with("bin/propel-dev") && c.args == ["--doctor", "--json"],
        move |_| o.clone(),
    );
}

fn rows(t: &TestEnv, args: &[&str]) -> Vec<Value> {
    let mut a = vec!["doctor", "--json"];
    a.extend_from_slice(args);
    t.run(&a).json()["checks"].as_array().unwrap().clone()
}

fn find<'a>(rows: &'a [Value], layer: &str, id: &str) -> &'a Value {
    rows.iter()
        .find(|r| r["layer"] == layer && r["id"] == id)
        .unwrap_or_else(|| panic!("no {layer}/{id} in {rows:#?}"))
}

#[test]
fn all_well() {
    let t = healthy();
    let o = t.run(&["doctor"]);
    assert_eq!(o.code, 0, "{o:?}");
    for s in [
        "Platform",
        "Runtime",
        "Propel Dev",
        "✓  Propel is ready",
        "Install state",
        "1 module installed",
        "is on PATH",
        "serves every module",
        "KVM",
        "asleep: it starts when needed",
        "Java",
    ] {
        assert!(o.out.contains(s), "{s} missing from {}", o.out);
    }
    let v = t.run(&["doctor", "--json"]).json();
    assert_eq!(v["schema"], "propel.cli-doctor/v1");
    assert_eq!(v["ok"], true);
    let r = v["checks"].as_array().unwrap();
    assert_eq!(find(r, "runtime", "kvm")["status"], "pass");
    assert_eq!(find(r, "module:dev", "java")["summary"], "21");
    // The module ran with the handoff environment and a time limit.
    let c = t
        .runner
        .calls()
        .into_iter()
        .find(|c| c.program.ends_with("bin/propel-dev"))
        .unwrap();
    assert!(c.env.iter().any(|(k, _)| k == "PROPEL_ENGINE"));
    assert_eq!(c.timeout, Some(std::time::Duration::from_secs(10)));
}

#[test]
fn warnings_and_failures() {
    let mut t = healthy();
    t.env.set("PATH", t.path_dir());
    let r = rows(&t, &[]);
    let p = find(&r, "platform", "path");
    assert_eq!(p["status"], "warn");
    assert!(p["fix"].as_str().unwrap().contains("add"));
    let o = t.run(&["doctor"]);
    assert_eq!(o.code, 0, "a warning isn't a failure");
    assert!(o.out.contains("⚠  PATH"), "{}", o.out);

    let t = healthy();
    t.runner.on_engine("connect", |_| {
        Output::failed(
            3,
            r#"{"error":{"code":"daemon_unreachable","message":"propel-engine isn't running"}}"#,
        )
    });
    let o = t.run(&["doctor"]);
    assert_eq!(o.code, 1);
    assert!(o.out.contains("✗  1 check failed"), "{}", o.out);
    assert!(o.out.contains("Propel runtime isn't running"), "{}", o.out);
    assert!(o.out.contains("propel update engine"));
    assert!(!o.out.contains("propel-engine"));
    t.runner.on_engine("doctor", |_| Output::failed(1, "garbage"));
    let o = t.run(&["doctor"]);
    assert!(o.out.contains("2 checks failed"), "{}", o.out);
    assert!(o.out.contains("couldn't run"), "{}", o.out);
}

#[test]
fn version_mismatch_is_a_warning() {
    let t = healthy();
    t.runner.on_engine("connect", |_| {
        Output::failed(
            3,
            r#"{"error":{"code":"version_mismatch","message":"the daemon is older"}}"#,
        )
    });
    let r = rows(&t, &[]);
    let c = find(&r, "runtime", "connect");
    assert_eq!(c["status"], "warn");
    assert_eq!(c["fix"], "propel update");
}

#[test]
fn a_running_runtime() {
    let t = healthy();
    t.runner.on_engine("connect", |_| {
        Output::ok(r#"{"api":1,"running":true,"endpoint":"unix:/run/propel/propel.sock","token_file":null,"engine":{"version":"0.2.0","build_id":"b"},"backend":"firecracker","features":[]}"#)
    });
    assert_eq!(
        find(&rows(&t, &[]), "runtime", "connect")["summary"],
        "0.2.0 running (firecracker)"
    );
    t.runner.on_engine("connect", |_| {
        Output::ok(r#"{"api":1,"running":true,"endpoint":"x","engine":{"version":"0.2.0","build_id":"b"}}"#)
    });
    assert_eq!(
        find(&rows(&t, &[]), "runtime", "connect")["summary"],
        "0.2.0 running (unknown backend)"
    );
}

#[test]
fn compatibility() {
    let t = healthy();
    let mut s = t.state();
    s.modules.get_mut("dev").unwrap().engine.min = "0.3.0".into();
    t.save_state(&s);
    let c = find(&rows(&t, &[]), "platform", "compat").clone();
    assert_eq!(c["status"], "fail");
    assert!(
        c["summary"]
            .as_str()
            .unwrap()
            .contains("Propel Dev needs Propel runtime 0.3.0 or newer"),
        "{c}"
    );

    // A state that names no version doesn't load (state.rs): its row says so.
    s.modules.get_mut("dev").unwrap().engine.min = "bad".into();
    t.save_state(&s);
    let state = find(&rows(&t, &[]), "platform", "state").clone();
    assert_eq!(state["status"], "fail");
    assert!(
        state["summary"].as_str().unwrap().contains("is corrupt"),
        "{state}"
    );
    s.modules.get_mut("dev").unwrap().engine.min = "0.2.0".into();

    s.engine = None;
    t.save_state(&s);
    let r = rows(&t, &[]);
    assert_eq!(
        find(&r, "platform", "compat")["summary"],
        "no Propel runtime is installed"
    );
    assert_eq!(find(&r, "runtime", "installed")["status"], "info");
}

#[test]
fn a_missing_engine_binary() {
    let t = healthy();
    std::fs::remove_dir_all(t.root().engines()).unwrap();
    let r = rows(&t, &[]);
    let c = find(&r, "runtime", "installed");
    assert_eq!(c["status"], "fail");
    assert!(c["summary"].as_str().unwrap().ends_with("is missing"));
}

#[test]
fn a_corrupt_state() {
    let t = healthy();
    std::fs::write(t.root().installed_json(), "{").unwrap();
    let o = t.run(&["doctor", "--json"]);
    assert_eq!(o.code, 1);
    let r = o.json()["checks"].as_array().unwrap().clone();
    let s = find(&r, "platform", "state");
    assert_eq!(s["status"], "fail");
    assert!(s["fix"].as_str().unwrap().contains("propel doctor") || !s["fix"].as_str().unwrap().is_empty());
    assert!(!r.iter().any(|x| x["layer"] == "module:dev"));
}

#[test]
fn overrides_are_listed() {
    let mut t = healthy();
    t.env.set("PROPEL_ENGINE", "/opt/propel-engine");
    let dev = t.dir.path().join("opt/propel-dev");
    crate::testkit::write_exe(&dev, "");
    t.env.set("PROPEL_MODULE_DEV", dev.to_str().unwrap());
    t.env.set("PROPEL_MODULE_HOST", "");
    // Never honored: the engine, a built-in, a name no module can have.
    t.env.set("PROPEL_MODULE_ENGINE", "/opt/x");
    t.env.set("PROPEL_MODULE_INSTALL", "/opt/x");
    t.env.set("PROPEL_MODULE_A.B", "/opt/x");
    t.runner.on(
        |c| c.program.ends_with("opt/propel-dev"),
        |_| Output::ok(r#"{"checks":[]}"#),
    );
    let r = rows(&t, &[]);
    assert_eq!(find(&r, "platform", "override.engine")["status"], "info");
    assert_eq!(find(&r, "platform", "compat")["status"], "info");
    let m: Vec<&Value> = r.iter().filter(|x| x["id"] == "override.module").collect();
    assert_eq!(m.len(), 1);
    assert_eq!(m[0]["title"], "PROPEL_MODULE_DEV");
    assert_eq!(find(&r, "module:dev", "doctor")["summary"], "ready");
    let o = t.run(&["doctor"]);
    assert!(o.out.contains("PROPEL_MODULE_DEV"), "{}", o.out);
    // The header comes first, as in every propel-dev view; then the checks' progress.
    assert!(
        o.out.starts_with("\n  ✈  Propel v0.1.0\n\n  Checking…\n"),
        "{}",
        o.out
    );
}

#[test]
fn module_checks_that_go_wrong() {
    let t = healthy();
    module_says(
        &t,
        Output {
            code: None,
            stdout: vec![],
            stderr: vec![],
            timed_out: true,
        },
    );
    let m = find(&rows(&t, &[]), "module:dev", "doctor").clone();
    assert_eq!(m["summary"], "its checks didn't finish within 10s");

    module_says(&t, Output::failed(3, "boom"));
    let m = find(&rows(&t, &[]), "module:dev", "doctor").clone();
    assert_eq!(m["status"], "warn");
    assert_eq!(m["summary"], "its checks gave no report (exit 3)");
    assert_eq!(m["fix"], "propel update dev");

    module_says(
        &t,
        Output {
            code: None,
            stdout: b"{}".to_vec(),
            stderr: vec![],
            timed_out: false,
        },
    );
    assert_eq!(
        find(&rows(&t, &[]), "module:dev", "doctor")["summary"],
        "its checks gave no report"
    );

    module_says(
        &t,
        Output::ok(
            r#"{"checks":[{"status":"weird"},{"id":"x","status":"info","summary":"`propel-engine` says hi","detail":"run `propel-engine doctor`"}]}"#,
        ),
    );
    let r = rows(&t, &[]);
    let first = find(&r, "module:dev", "check");
    assert_eq!(
        (first["title"].as_str(), first["status"].as_str()),
        (Some("Check"), Some("skip"))
    );
    assert_eq!(find(&r, "module:dev", "x")["summary"], "`Propel runtime` says hi");
    assert_eq!(find(&r, "module:dev", "x")["detail"], "run `propel doctor`");
    let o = t.run(&["doctor", "-v"]);
    assert!(o.out.contains("Check: "), "{}", o.out);

    t.runner.fail_spawn(
        t.root()
            .module_version_dir("dev", "0.1.0")
            .join("bin/propel-dev")
            .to_str()
            .unwrap(),
    );
    let m = find(&rows(&t, &[]), "module:dev", "doctor").clone();
    assert!(m["summary"].as_str().unwrap().starts_with("can't run"));
}

#[test]
fn modules_that_cant_be_found() {
    let t = healthy();
    std::fs::remove_dir_all(t.root().modules()).unwrap();
    let m = find(&rows(&t, &[]), "module:dev", "installed").clone();
    assert_eq!(m["status"], "fail");
    assert_eq!(m["fix"], "Reinstall it: 'propel install dev'");

    let t = healthy();
    let mut s = t.state();
    s.modules.get_mut("dev").unwrap().version = "../x".into();
    t.save_state(&s);
    let r = rows(&t, &[]);
    assert_eq!(find(&r, "platform", "state")["status"], "fail");
    assert!(
        !r.iter().any(|x| x["layer"] == "module:dev"),
        "a corrupt state runs nothing"
    );

    // Modules without checks aren't run.
    let t = healthy();
    let mut s = t.state();
    s.modules.get_mut("dev").unwrap().doctor = false;
    t.save_state(&s);
    assert!(!rows(&t, &[]).iter().any(|x| x["layer"] == "module:dev"));
}

#[test]
fn nothing_installed() {
    let t = TestEnv::new();
    let o = t.run(&["doctor"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.out.contains("no modules installed"), "{}", o.out);
    assert!(
        o.out.contains("not installed (it comes with the first module)"),
        "{}",
        o.out
    );
}

#[test]
fn statuses_and_rows() {
    for (s, st) in [
        ("pass", Status::Pass),
        ("warn", Status::Warn),
        ("fail", Status::Fail),
        ("info", Status::Info),
        ("?", Status::Skip),
    ] {
        assert_eq!(Status::parse(s), st);
    }
    let r = foreign(
        "runtime",
        &serde_json::json!({"id": "a", "fix": "run `propel-engine setup`"}),
    );
    assert_eq!(r.title, "a");
    assert_eq!(r.fix.as_deref(), Some("run `propel update engine`"));
    let mut t = healthy();
    let mut s = t.state();
    s.modules
        .insert("host".into(), crate::testkit::module_state("0.1.0", "x"));
    s.modules.get_mut("host").unwrap().doctor = false;
    t.save_state(&s);
    t.env.set("PATH", t.path_dir());
    assert!(t.run(&["doctor"]).out.contains("2 modules installed"));
}
