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
    // <root>/bin spelled through a symlink on PATH is on it.
    #[cfg(unix)]
    {
        let alias = t.dir.path().join("alias");
        std::os::unix::fs::symlink(t.root().path(), &alias).unwrap();
        let path = std::env::join_paths([t.dir.path().join("gone"), alias.join("bin")]).unwrap();
        t.env.set("PATH", path);
        assert_eq!(find(&rows(&t, &[]), "platform", "path")["status"], "pass");
    }

    let t = healthy();
    t.runner.on_engine("connect", |_| {
        Output::failed(
            3,
            r#"{"error":{"code":"daemon_unreachable","message":"propel-engine isn't running"}}"#,
        )
    });
    let o = t.run(&["doctor"]);
    assert_eq!(o.code, 13);
    assert!(o.out.contains("✗  1 check failed"), "{}", o.out);
    assert!(o.out.contains("Propel runtime isn't running"), "{}", o.out);
    assert!(o.out.contains("propel update runtime"));
    assert!(!format!("{o:?}").contains("propel-engine"));
    t.runner.on_engine("doctor", |_| Output::failed(1, "garbage"));
    let o = t.run(&["doctor"]);
    assert!(o.out.contains("2 checks failed"), "{}", o.out);
    assert!(o.out.contains("couldn't run"), "{}", o.out);
}

/// The one thing that ends a runtime that hangs is named where people are sent for it.
#[test]
fn a_runtime_that_hangs_can_be_stopped() {
    let t = healthy();
    t.hanging();
    let o = t.run(&["doctor"]);
    assert_eq!(o.code, 13, "{o:?}");
    assert!(
        o.out
            .contains("doesn't answer\n  propel runtime stop (it starts again"),
        "{}",
        o.out
    );
    assert!(o.out.contains("'propel runtime logs'"), "{}", o.out);
}

/// A row's further lines stand under its title.
#[test]
fn a_row_of_several_lines_is_aligned() {
    let t = healthy();
    t.runner.on_engine("doctor", |_| {
        Output::ok(r#"{"checks":[{"id":"old_vm","title":"Earlier Lima VM","status":"warn","summary":"not used any more\nto stop it: limactl stop"}]}"#)
    });
    let o = t.run(&["doctor"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(
        o.out
            .contains("  ⚠  Earlier Lima VM  not used any more\n     to stop it: limactl stop\n"),
        "{}",
        o.out
    );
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
    assert_eq!(c["fix"], "Run 'propel update'");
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
    assert!(o.out.starts_with("\n  ✈  Propel v0.1.0\n"), "{}", o.out);
    assert_eq!(o.err, "\n  Checking…\n");
}

#[test]
fn module_checks_that_go_wrong() {
    let t = healthy();
    module_says(
        &t,
        Output {
            timed_out: true,
            ..Output::default()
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
            ..Output::default()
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
    assert_eq!(r.fix.as_deref(), Some("run `propel update runtime`"));
    let mut t = healthy();
    let mut s = t.state();
    s.modules
        .insert("host".into(), crate::testkit::module_state("0.1.0", "x"));
    s.modules.get_mut("host").unwrap().doctor = false;
    t.save_state(&s);
    t.env.set("PATH", t.path_dir());
    assert!(t.run(&["doctor"]).out.contains("2 modules installed"));
}

fn is_zsh(c: &crate::process::Cmd) -> bool {
    c.program == std::path::Path::new("/bin/zsh")
}

/// `healthy()` with `<root>/bin/propel` and `SHELL=/bin/zsh`; the new shell answers `say(&t)`.
fn new_shell_says(say: impl Fn(&TestEnv) -> Output) -> TestEnv {
    let mut t = healthy();
    crate::testkit::write_exe(&t.root().bin().join("propel"), "");
    t.env.set("SHELL", "/bin/zsh");
    let o = say(&t);
    t.runner.on(is_zsh, move |_| o.clone());
    t
}

#[test]
#[cfg(unix)] // simulates a Unix host: the temp paths must be Unix ones
fn new_shells_find_propel() {
    let t = new_shell_says(|t| {
        let ours = t.root().bin().join("propel");
        Output::ok(format!(
            "noise from .zshenv\n{}\nbye from a trap\n",
            ours.display()
        ))
    });
    let r = rows(&t, &[]);
    let p = find(&r, "platform", "path.shell");
    assert_eq!(p["status"], "pass", "{p}");
    assert_eq!(p["summary"], "a new `zsh -c` finds propel");
    // Asked as a script would: a clean environment, the system PATH, a time limit.
    let c = t.runner.calls().into_iter().find(is_zsh).unwrap();
    assert!(c.clear_env);
    assert_eq!(c.args, ["-c", "command -v propel"]);
    assert_eq!(c.timeout, Some(crate::profiles::FRESH_SHELL_TIMEOUT));
    let o = t.run(&["doctor"]);
    assert!(o.out.contains("Scripts and agents"), "{}", o.out);
    assert_eq!(o.code, 0);

    // An alias or a function counts.
    for said in ["propel\n", "alias propel=/x/propel\n"] {
        let t = new_shell_says(|_| Output::ok(said));
        assert_eq!(
            find(&rows(&t, &[]), "platform", "path.shell")["status"],
            "pass",
            "{said}"
        );
    }
}

#[test]
#[cfg(unix)] // simulates a Unix host: the temp paths must be Unix ones
fn new_shells_that_dont_find_propel() {
    let t = new_shell_says(|_| Output::failed(1, ""));
    let bin = t.root().bin();
    let r = rows(&t, &[]);
    let p = find(&r, "platform", "path.shell");
    assert_eq!(p["status"], "warn");
    assert!(
        p["summary"]
            .as_str()
            .unwrap()
            .contains("a new `zsh -c` doesn't find propel"),
        "{p}"
    );
    assert_eq!(
        p["fix"],
        format!("echo 'export PATH=\"{}:$PATH\"' >> ~/.zshenv", bin.display())
    );
    let o = t.run(&["doctor"]);
    assert_eq!(o.code, 0, "a warning: propel itself works");
    assert!(o.out.contains(">> ~/.zshenv"), "{}", o.out);

    // Another propel first.
    let other = t.dir.path().join("other/propel");
    crate::testkit::write_exe(&other, "");
    let found = format!("{}\n", other.display());
    t.runner.on(is_zsh, move |_| Output::ok(found.clone()));
    let p = find(&rows(&t, &[]), "platform", "path.shell").clone();
    assert_eq!(p["status"], "warn");
    assert!(
        p["summary"]
            .as_str()
            .unwrap()
            .contains(&format!("runs {}", other.display())),
        "{p}"
    );
    assert!(p["fix"].as_str().unwrap().contains(">> ~/.zshenv"));

    // Successful but silent, or only a profile's own output.
    for said in [" \n", "hello\n"] {
        let t = new_shell_says(|_| Output::ok(said));
        assert_eq!(
            find(&rows(&t, &[]), "platform", "path.shell")["status"],
            "warn",
            "{said:?}"
        );
    }

    // One that hangs, or can't start.
    let t = new_shell_says(|_| Output {
        timed_out: true,
        ..Output::default()
    });
    let p = find(&rows(&t, &[]), "platform", "path.shell").clone();
    assert_eq!(p["status"], "warn");
    assert!(
        p["summary"].as_str().unwrap().contains("didn't answer within 5s"),
        "{p}"
    );
    let t = new_shell_says(|_| Output::default());
    t.runner.fail_spawn("/bin/zsh");
    let p = find(&rows(&t, &[]), "platform", "path.shell").clone();
    assert!(
        p["summary"]
            .as_str()
            .unwrap()
            .contains("couldn't start a new `zsh -c`"),
        "{p}"
    );
}

#[test]
fn new_shells_not_checked() {
    // No <root>/bin/propel (a development build), an unknown shell, or Windows.
    let mut t = healthy();
    t.env.set("SHELL", "/bin/zsh");
    let r = rows(&t, &[]);
    assert!(!r.iter().any(|x| x["id"] == "path.shell"));
    crate::testkit::write_exe(&t.root().bin().join("propel"), "");
    t.env.set("SHELL", "/bin/tcsh");
    assert!(!rows(&t, &[]).iter().any(|x| x["id"] == "path.shell"));
    let mut t = new_shell_says(|_| Output::failed(1, ""));
    t.platform.os = crate::ctx::Os::Windows;
    assert!(!rows(&t, &[]).iter().any(|x| x["id"] == "path.shell"));
    assert!(!t.runner.calls().iter().any(is_zsh));
}

const SLEEPS: &str =
    r#"{"api":1,"running":false,"endpoint":"x","engine":{"version":"0.2.0","build_id":"b"}}"#;

fn named(host: &str) -> TestEnv {
    let mut t = healthy();
    t.env.set("PROPEL_HOST", host);
    t.runner.on_engine("connect", |_| Output::ok(SLEEPS));
    t
}

/// Nothing starts a runtime that somebody named, so one that doesn't run isn't asleep.
#[test]
fn a_named_runtime_has_to_run() {
    for host in ["unix:/nowhere/p.sock", "http://10.0.0.7:7171"] {
        let t = named(host);
        let says = format!("No Propel runtime answers at {host} (from PROPEL_HOST)");
        let fix = "Start the runtime there, or unset PROPEL_HOST to use the one on this machine";
        let o = t.run(&["doctor"]);
        assert_eq!(o.code, 13, "{o:?}");
        assert!(
            o.out.contains(&format!("✗  Propel runtime  {says}\n  {fix}\n")),
            "{}",
            o.out
        );
        assert!(!o.out.contains("Propel is ready"), "{}", o.out);
        let o = t.run(&["doctor", "--json"]);
        assert_eq!((o.code, &o.json()["ok"]), (13, &json!(false)));
        // It said that it was asleep, too.
        let o = t.run(&["status"]);
        assert_eq!(o.code, 13, "{o:?}");
        assert!(o.err.contains(&format!("{says}\n  {fix}")), "{}", o.err);
    }
    // The option wins, and is named.
    let o = named("unix:/a.sock").run(&["doctor", "--host", "unix:/b.sock"]);
    assert_eq!(o.code, 13);
    assert!(
        o.out
            .contains("at unix:/b.sock (from --host)\n  Start the runtime there, or leave out --host to"),
        "{}",
        o.out
    );

    let t = named("http://10.0.0.7:7171");
    t.runner.on_engine("connect", |_| {
        Output::ok(r#"{"api":1,"running":true,"endpoint":"http://10.0.0.7:7171","engine":{"version":"0.2.0","build_id":"b"},"backend":"firecracker"}"#)
    });
    // What this machine lacks doesn't matter there.
    t.runner.on_engine("doctor", |_| Output {
        code: Some(1),
        ..Output::ok(r#"{"checks":[{"id":"kvm","title":"KVM","status":"fail","summary":"no /dev/kvm"}]}"#)
    });
    let o = t.run(&["doctor"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(
        o.out
            .contains("Runtime checks: not run, as they are about this machine"),
        "{}",
        o.out
    );
    let mut t = t;
    t.env.set("PROPEL_HOST", "unix:/run/user/1000/p.sock");
    assert_eq!(t.run(&["doctor"]).code, 1);
}

/// systemd starts it, whoever names its socket.
#[test]
fn the_services_socket_may_be_named() {
    let t = named("unix:/run/propel/propel.sock");
    assert_eq!(t.run(&["doctor"]).code, 13, "no service");
    service(&t, ("inactive", "success"), ("active", "success"), "");
    let o = t.run(&["doctor"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.out.contains("asleep: it starts when needed"), "{}", o.out);
}

#[test]
fn a_named_runtime_with_an_error() {
    let error = |code: &str, message: &str| {
        let body = json!({ "error": { "code": code, "message": message } }).to_string();
        move |_: &crate::process::Cmd| Output::failed(3, body.clone())
    };
    let t = named("nonsense");
    for sub in ["connect", "doctor"] {
        t.runner.on_engine(
            sub,
            error("invalid_argument", "invalid value 'nonsense' for '--host <HOST>'"),
        );
    }
    let o = t.run(&["doctor"]);
    assert_eq!(o.code, 14, "{o:?}");
    assert!(
        o.out.contains(
            "'nonsense' (from PROPEL_HOST) isn't the address of a runtime: that is unix:PATH or http://HOST:PORT\n  \
             Correct it, or unset PROPEL_HOST to use the runtime on this machine\n"
        ) && o.out.contains("✗  1 check failed"),
        "{}",
        o.out
    );
    let t = named("http://h:7171");
    t.runner.on_engine(
        "connect",
        error(
            "daemon_unreachable",
            "propel daemon unreachable at http://h:7171: no such name",
        ),
    );
    let o = t.run(&["doctor"]);
    assert_eq!(o.code, 13, "{o:?}");
    assert!(
        o.out.contains(
            "at http://h:7171: no such name (the address is from PROPEL_HOST)\n  Start the runtime there"
        ),
        "{}",
        o.out
    );
    // No update here changes that one.
    t.runner
        .on_engine("connect", error("unauthorized", "the token is wrong"));
    let o = t.run(&["doctor"]);
    assert_eq!(o.code, 13, "{o:?}");
    assert!(
        o.out
            .contains("✗  Propel runtime  the token is wrong at http://h:7171 (from PROPEL_HOST)"),
        "{}",
        o.out
    );

    let mut t = TestEnv::new();
    assert_eq!(t.run(&["doctor"]).code, 0);
    t.env.set("PROPEL_HOST", "unix:/p.sock");
    let o = t.run(&["doctor"]);
    assert_eq!(o.code, 13, "{o:?}");
    assert!(
        o.out
            .contains("nothing can ask unix:/p.sock (from PROPEL_HOST)\n  propel install"),
        "{}",
        o.out
    );
}

/// systemd's answers of the service and its socket (`ActiveState`, `Result`), and the service's `log`.
fn service(
    t: &TestEnv,
    service: (&'static str, &'static str),
    socket: (&'static str, &'static str),
    log: &'static str,
) {
    let unit = t.sysroot().join("etc/systemd/system/propel.service");
    std::fs::create_dir_all(unit.parent().unwrap()).unwrap();
    std::fs::write(unit, "").unwrap();
    for tool in ["systemctl", "journalctl"] {
        t.fake_tool(tool);
    }
    t.runner.on(
        |c| c.program.ends_with("systemctl"),
        move |c| {
            assert_eq!((&*c.args[0], c.timeout.is_some()), ("show".as_ref(), true));
            let (state, result) = if c.args[1] == "propel.service" {
                service
            } else {
                socket
            };
            Output::ok(format!("ActiveState={state}\nResult={result}\n"))
        },
    );
    t.runner.on(
        |c| c.program.ends_with("journalctl"),
        move |c| {
            assert!(c.args.contains(&"_SYSTEMD_UNIT=propel.service".into()), "{c:?}");
            Output::ok(log)
        },
    );
}

/// The runtime's own client says of it only that it doesn't run.
#[test]
fn a_service_that_does_not_start() {
    let limit = ("failed", "service-start-limit-hit");
    let t = healthy();
    let log = "propel-engine 0.2.0\nerror[env_unsupported]: `propel-engine serve --memory-backing file-4k`: no\n  hint:  x\n";
    service(&t, ("failed", "exit-code"), limit, log);
    let says = "The Propel runtime doesn't start: `the Propel runtime`: no\n  'propel runtime logs' has more. \
                Once it is fixed, run 'sudo systemctl start propel.socket'";
    let o = t.run(&["doctor"]);
    assert_eq!(o.code, 13, "{o:?}");
    assert!(o.out.contains(says), "{}", o.out);
    let o = t.run(&["status"]);
    assert_eq!(o.code, 13, "{o:?}");
    assert!(o.err.contains(says), "{}", o.err);

    // The log is not for this user, or has no error in it.
    service(&t, ("failed", "exit-code"), limit, "");
    let o = t.run(&["status"]);
    let says = "The Propel runtime doesn't start: its service propel.service has failed\n  'propel runtime logs' shows why.";
    assert!(o.err.contains(says), "{}", o.err);
    service(&t, ("failed", "signal"), limit, "one\nkilled\n\n");
    assert!(t.run(&["status"]).err.contains("doesn't start: killed\n"));

    // Somebody stopped its socket.
    service(&t, ("inactive", "success"), ("inactive", "success"), "");
    let o = t.run(&["status"]);
    let says = "can't start: its propel.socket isn't active\n  To start it, run 'sudo systemctl start propel.socket'";
    assert!(o.err.contains(says), "{}", o.err);

    // It failed once, and the next request starts it again.
    service(&t, ("failed", "timeout"), ("active", "success"), "error: old\n");
    assert_eq!(t.run(&["doctor"]).code, 0);
    assert_eq!(t.run(&["status"]).code, 0);
    // The request of just now got no answer.
    t.runner.on_engine("connect", |_| {
        Output::failed(
            3,
            r#"{"error":{"code":"daemon_unreachable","message":"Connection reset by peer"}}"#,
        )
    });
    service(
        &t,
        ("activating", "exit-code"),
        ("active", "success"),
        "error: file-4k\n",
    );
    assert!(t.run(&["status"]).err.contains("doesn't start: file-4k\n"));
    // It isn't the service.
    service(&t, ("active", "success"), ("active", "success"), "error: old\n");
    assert!(t.run(&["status"]).err.contains("Connection reset by peer"));
}
