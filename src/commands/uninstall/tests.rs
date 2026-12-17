use crate::ctx::Os;
use crate::process::Output;
use crate::testkit::{TestEnv, engine_path, installed, is_sudo, write_exe};

/// dev and host on engine 0.2.0, with the Linux system copy.
fn two_modules() -> TestEnv {
    let t = TestEnv::new();
    t.engine_ok();
    t.fake_tool("sudo");
    let mut s = installed(None, &[]);
    s.engine = Some(t.managed_engine("0.2.0"));
    t.installed_module(&mut s, "dev", "0.1.0", "0.2.0");
    t.installed_module(&mut s, "host", "0.1.0", "0.2.0");
    t.save_state(&s);
    t.system_engine("0.2.0");
    t
}

#[test]
fn removes_one_of_several_modules() {
    let t = two_modules();
    let o = t.run(&["uninstall", "dev"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.out.contains("✓  Removed Propel Dev"), "{}", o.out);
    assert!(!t.root().module_dir("dev").exists());
    let s = t.state();
    assert_eq!(s.modules.keys().collect::<Vec<_>>(), ["host"]);
    assert!(s.engine.is_some());
    assert!(t.runner.calls().is_empty());
    assert!(t.prompt.asked().is_empty());
}

#[test]
fn the_last_module_takes_the_runtime_with_yes() {
    let t = two_modules();
    let o = t.run(&["uninstall", "dev", "--json"]);
    assert_eq!(o.code, 0);
    let o = t.run(&["uninstall", "host", "--yes"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(
        o.out
            .contains("✓  Removed the Propel runtime and its cached snapshots"),
        "{}",
        o.out
    );
    let calls = t.runner.calls();
    let c = calls.last().unwrap();
    assert!(is_sudo(c));
    assert_eq!(
        engine_path(c),
        t.sysroot().join("usr/local/lib/propel/propel-engine"),
        "root runs the system copy"
    );
    assert_eq!(crate::testkit::engine_args(c), ["uninstall", "--purge", "--json"]);
    let s = t.state();
    assert!(s.engine.is_none() && s.modules.is_empty());
    assert!(!t.root().engines().exists());
}

#[test]
fn the_last_module_asks() {
    let mut t = two_modules();
    t.interactive = true;
    assert_eq!(t.run(&["uninstall", "dev"]).code, 0);
    t.prompt.answer(Some(false));
    let o = t.run(&["uninstall", "host"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(
        t.prompt.asked(),
        ["No Propel modules remain. Remove the Propel runtime and cached snapshots too?"]
    );
    assert!(
        o.out
            .contains("The Propel runtime stays; remove it with 'propel uninstall --all'"),
        "{}",
        o.out
    );
    assert!(t.state().engine.is_some());

    let mut t = two_modules();
    t.interactive = true;
    t.prompt.answer(Some(true));
    let o = t.run(&["uninstall", "--all", "--force"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(
        t.prompt.asked(),
        ["Remove Propel completely, with its runtime and cached snapshots?"]
    );
    assert_eq!(
        crate::testkit::engine_args(t.runner.calls().last().unwrap()),
        ["uninstall", "--purge", "--json", "--force"]
    );
}

#[test]
fn without_a_terminal() {
    let t = two_modules();
    assert_eq!(t.run(&["uninstall", "dev"]).code, 0);
    let o = t.run(&["uninstall", "host"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.out.contains("The Propel runtime stays"), "{}", o.out);
    assert!(t.runner.calls().is_empty());

    let t = two_modules();
    let o = t.run(&["uninstall", "--all"]);
    assert_eq!(o.code, 2);
    assert!(o.err.contains("needs confirmation"), "{}", o.err);
    assert!(o.err.contains("--yes"));
    assert_eq!(t.state().modules.len(), 2, "nothing removed");
}

#[test]
fn declining_all_removes_nothing() {
    let mut t = two_modules();
    t.interactive = true;
    t.prompt.answer(Some(false));
    let o = t.run(&["uninstall", "--all"]);
    assert_eq!(o.code, 2);
    assert!(o.err.contains("Cancelled: nothing was removed"), "{}", o.err);
    assert_eq!(t.state().modules.len(), 2);
}

#[test]
fn all_removes_propel() {
    let t = two_modules();
    write_exe(&t.root().bin().join("propel"), "");
    let o = t.run(&["uninstall", "--all", "--yes", "--json"]);
    assert_eq!(o.code, 0, "{o:?}");
    let v = o.json();
    assert_eq!(v["schema"], "propel.uninstall/v1");
    assert_eq!(v["modules"], serde_json::json!(["dev", "host"]));
    assert_eq!(v["all"], true);
    assert_eq!(v["runtime"]["schema"], "propel.uninstall/v1");
    for p in [
        t.root().installed_json(),
        t.root().modules(),
        t.root().bin(),
        t.root().engines(),
    ] {
        assert!(!p.exists(), "{}", p.display());
    }
    let t = two_modules();
    let o = t.run(&["uninstall", "--all", "--yes"]);
    assert!(o.out.contains("✓  Removed propel"), "{}", o.out);
    assert!(o.out.contains("may still be on your PATH"), "{}", o.out);
}

#[test]
fn running_servers_block_removal() {
    let t = two_modules();
    t.runner.on_engine("uninstall", |_| {
        Output::failed(
            2,
            r#"{"error":{"code":"in_use","message":"2 instances are running","details":{"instances":2}}}"#,
        )
    });
    let o = t.run(&["uninstall", "--all", "--yes"]);
    assert_eq!(o.code, 2, "{o:?}");
    assert!(o.err.contains("Propel servers are still running"), "{}", o.err);
    assert!(o.err.contains("--force"));
    assert!(t.state().engine.is_some(), "the runtime is kept");
    let v = t.run(&["uninstall", "--all", "--yes", "--json"]).err_json();
    assert_eq!(v["error"]["code"], "in_use");

    let t = two_modules();
    t.runner.on_engine("uninstall", |_| {
        Output::failed(
            3,
            r#"{"error":{"code":"daemon_unreachable","message":"no socket"}}"#,
        )
    });
    let o = t.run(&["uninstall", "--all", "--yes"]);
    assert_eq!(o.code, 3);
    assert!(o.err.contains("doesn't answer"), "{}", o.err);

    let t = two_modules();
    t.runner.on_engine("uninstall", |_| {
        Output::failed(1, r#"{"error":{"code":"internal","message":"disk on fire"}}"#)
    });
    let o = t.run(&["uninstall", "--all", "--yes"]);
    assert!(o.err.contains("disk on fire"), "{}", o.err);
}

#[test]
fn missing_engine_files() {
    let t = TestEnv::new();
    let mut s = installed(None, &[]);
    s.engine = Some(t.managed_engine("0.2.0"));
    t.installed_module(&mut s, "dev", "0.1.0", "0.2.0");
    t.save_state(&s);
    std::fs::remove_dir_all(t.root().engines()).unwrap();
    let o = t.run(&["uninstall", "dev", "--yes"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(
        o.out.contains("⚠  The Propel runtime's files are missing"),
        "{}",
        o.out
    );
    assert!(t.state().engine.is_none());
    assert!(t.runner.calls().is_empty());
}

#[test]
fn no_runtime_at_all() {
    let t = TestEnv::new();
    let mut s = installed(None, &[]);
    t.installed_module(&mut s, "dev", "0.1.0", "0.2.0");
    t.save_state(&s);
    let o = t.run(&["uninstall", "dev", "--yes"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.out.contains("No Propel runtime to remove"), "{}", o.out);
}

#[test]
fn root_and_other_platforms() {
    let mut t = two_modules();
    t.euid = Some(0);
    assert_eq!(t.run(&["uninstall", "--all", "--yes"]).code, 0);
    let c = t.runner.calls().last().unwrap().clone();
    assert!(!is_sudo(&c));
    assert_eq!(c.program, t.sysroot().join("usr/local/lib/propel/propel-engine"));

    let t = TestEnv::new().with_os(Os::Macos);
    t.engine_ok();
    let mut s = installed(None, &[]);
    s.engine = Some(t.managed_engine("0.2.0"));
    t.installed_module(&mut s, "dev", "0.1.0", "0.2.0");
    t.save_state(&s);
    assert_eq!(t.run(&["uninstall", "dev", "--yes"]).code, 0);
    let c = t.runner.calls().last().unwrap().clone();
    assert!(!is_sudo(&c));
    assert_eq!(c.program, t.root().engine_exe("0.2.0", &t.platform));
}

#[test]
fn modules_that_arent_installed() {
    let t = two_modules();
    let o = t.run(&["uninstall", "nope"]);
    assert_eq!(o.code, 5);
    assert!(o.err.contains("isn't installed"), "{}", o.err);
    assert!(o.err.contains("propel version"));
    let o = t.run(&["uninstall"]);
    assert_eq!(o.code, 2, "a module or --all is required");
}
