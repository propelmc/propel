use super::*;
use crate::ctx::Os;
use crate::process::Output;
use crate::testkit::{TestEnv, installed, write_exe};

/// dev 0.1.0 on engine 0.2.0, set up; dev 0.1.0, engine 0.2.0 and propel 0.1.0 published.
fn current() -> TestEnv {
    current_on(TestEnv::new())
}

fn current_on(t: TestEnv) -> TestEnv {
    t.publish_engine("0.2.0", 1, true);
    t.publish_module("dev", "0.1.0", 1, "0.2.0", true);
    t.publish_cli("0.1.0", true);
    t.engine_ok();
    t.fake_tool("sudo");
    let mut s = installed(None, &[]);
    s.engine = Some(t.managed_engine("0.2.0"));
    t.installed_module(&mut s, "dev", "0.1.0", "0.2.0");
    t.save_state(&s);
    t.system_engine("0.2.0");
    t
}

#[test]
fn targets() {
    let s = installed(None, &["dev"]);
    assert_eq!(parse_target(None, &s).unwrap(), Target::All);
    assert_eq!(parse_target(Some("cli"), &s).unwrap(), Target::Cli);
    assert_eq!(parse_target(Some("runtime"), &s).unwrap(), Target::Engine);
    assert!(parse_target(Some("engine"), &s).is_err());
    assert_eq!(
        parse_target(Some("dev"), &s).unwrap(),
        Target::Module("dev".into())
    );
    let e = parse_target(Some("dev@0.1.0"), &s).unwrap_err();
    assert!(e.hint.unwrap().contains("propel install dev@0.1.0"));
    let e = parse_target(Some("host"), &s).unwrap_err();
    assert_eq!(e.code, "not_found");
    assert!(e.message.contains("Propel Host isn't available yet"), "{e:?}");
    let none = installed(None, &[]);
    let e = parse_target(Some("dev"), &none).unwrap_err();
    assert!(e.message.contains("Propel Dev isn't installed"), "{e:?}");
    assert!(e.hint.unwrap().contains("Run 'propel install dev'"));
    assert!(parse_target(Some("nope"), &s).is_err());
}

#[test]
fn everything_up_to_date() {
    let t = current();
    let o = t.run(&["update"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.out.contains("✓  Propel Dev 0.1.0 is up to date"), "{}", o.out);
    assert!(
        o.out.contains("✓  Propel runtime 0.2.0 is up to date"),
        "{}",
        o.out
    );
    assert!(o.out.contains("✓  propel 0.1.0 is up to date"), "{}", o.out);
    assert!(!t.runner.engine_calls().iter().any(|c| c.contains("setup")));
    let v = t.run(&["update", "--json"]).json();
    assert_eq!(v["schema"], "propel.update/v1");
    assert_eq!(v["check"], false);
    assert_eq!(v["modules"][0]["unchanged"], true);
    assert_eq!(v["engine"]["changed"], false);
    assert_eq!(v["cli"]["changed"], false);
}

#[test]
fn checks_without_changing_anything() {
    let t = current();
    t.publish_module("dev", "0.2.0", 1, "0.2.0", true);
    t.publish_engine("0.3.0", 1, true);
    t.publish_cli("0.2.0", true);
    let before = std::fs::read(t.root().installed_json()).unwrap();
    let o = t.run(&["update", "--check"]);
    assert_eq!(o.code, 0, "{o:?}");
    // The header first, then the check's progress.
    assert!(o.err.starts_with("\n  Checking for updates…\n"), "{}", o.err);
    assert!(o.out.contains("Propel Dev"), "{}", o.out);
    assert!(o.out.contains("0.1.0 → 0.2.0"), "{}", o.out);
    assert!(o.out.contains("0.2.0 → 0.3.0"), "{}", o.out);
    assert!(o.err.contains("Run 'propel update' to install them"));
    assert_eq!(std::fs::read(t.root().installed_json()).unwrap(), before);
    assert!(t.runner.calls().is_empty());

    let v = t.run(&["update", "--check", "--json"]).json();
    assert_eq!(v["check"], true);
    let rows = v["updates"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["component"], "dev");
    assert_eq!(rows[0]["available"], true);
    assert_eq!(rows[1]["component"], "runtime");
    assert_eq!(rows[1]["latest"], "0.3.0");
    assert_eq!(rows[2]["component"], "cli");
    assert_eq!(rows[2]["latest"], "0.2.0");

    let v = t.run(&["update", "runtime", "--check", "--json"]).json();
    assert_eq!(v["updates"].as_array().unwrap().len(), 1);
    let v = t.run(&["update", "cli", "--check", "--json"]).json();
    assert_eq!(v["updates"][0]["component"], "cli");
    let v = t.run(&["update", "dev", "--check", "--json"]).json();
    assert_eq!(v["updates"].as_array().unwrap().len(), 1);
}

#[test]
fn newer_than_the_latest_release_is_not_up_to_date() {
    let t = current();
    let mut s = t.state();
    s.engine = Some(t.managed_engine("0.3.0"));
    t.save_state(&s);
    t.system_engine("0.3.0");
    t.publish_module("dev", "0.0.9", 1, "0.1.0", true);
    t.publish_cli("0.0.9", true);
    for args in [&["update", "--check"][..], &["update"]] {
        let o = t.run(args);
        assert_eq!(o.code, 0, "{o:?}");
        for line in [
            "✓  Propel Dev 0.1.0 is newer than the latest release (0.0.9)",
            "✓  Propel runtime 0.3.0 is newer than the latest release (0.2.0)",
            "✓  propel 0.1.0 is newer than the latest release (0.0.9)",
        ] {
            assert!(o.out.contains(line), "{args:?}: {}", o.out);
        }
        assert!(!o.out.contains("up to date"), "{}", o.out);
    }
}

#[test]
fn check_reports_errors_and_unusable_engines() {
    let t = current();
    // An engine on another API isn't an update for dev.
    t.publish_engine("1.0.0", 2, true);
    t.server
        .status("/propelmc/propel-dev/releases/latest/download/module.json", 500);
    let o = t.run(&["update", "--check"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.out.contains("⚠  Propel Dev:"), "{}", o.out);
    assert!(
        o.out.contains("✓  Propel runtime 0.2.0 is up to date"),
        "{}",
        o.out
    );
    assert!(!o.err.contains("Run 'propel update'"));
    let v = t.run(&["update", "--check", "--json"]).json();
    assert_eq!(v["updates"][0]["latest"], serde_json::Value::Null);
    assert!(v["updates"][0]["error"].as_str().unwrap().contains("500"));
    assert_eq!(v["updates"][1]["available"], false);

    let row = check_row("cli", None, Ok(Some("0.1.0".into())));
    assert_eq!(row["available"], true);
    let row = check_row("cli", Some("x"), Ok(Some("0.1.0".into())));
    assert_eq!(row["available"], false);
    let row = check_row("runtime", None, Ok(None));
    assert_eq!(
        (row["available"].as_bool(), row["latest"].is_null()),
        (Some(false), true)
    );

    // No runtime yet and none fits the modules: not an update.
    let t = TestEnv::new();
    t.publish_engine("1.0.0", 2, true);
    t.publish_module("dev", "0.1.0", 1, "0.2.0", true);
    t.publish_cli("0.1.0", true);
    let mut s = installed(None, &[]);
    t.installed_module(&mut s, "dev", "0.1.0", "0.2.0");
    t.save_state(&s);
    let v = t.run(&["update", "--check", "--json"]).json();
    let engine = &v["updates"][1];
    assert_eq!(engine["component"], "runtime");
    assert_eq!(
        (engine["available"].as_bool(), engine["latest"].is_null()),
        (Some(false), true)
    );
    let o = t.run(&["update", "--check"]);
    assert!(
        o.out
            .contains("Propel runtime: no release fits the installed modules"),
        "{}",
        o.out
    );
    assert!(!o.err.contains("Run 'propel update'"), "{}", o.err);
}

#[test]
fn check_with_nothing_installed_has_no_runtime_row() {
    let t = TestEnv::new();
    t.publish_engine("0.2.0", 1, true);
    t.publish_cli("0.1.0", true);
    let v = t.run(&["update", "--check", "--json"]).json();
    let rows = v["updates"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{v}");
    assert_eq!(rows[0]["component"], "cli");
    // Asked for by name, it is there.
    let v = t.run(&["update", "runtime", "--check", "--json"]).json();
    assert_eq!(v["updates"][0]["component"], "runtime");
    assert_eq!(v["updates"][0]["available"], true);
}

#[test]
fn updates_a_module_keeping_a_satisfying_engine() {
    let t = current();
    t.publish_module("dev", "0.2.0", 1, "0.2.0", true);
    t.publish_engine("0.3.0", 1, true);
    let o = t.run(&["update", "dev"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.out.contains("Propel Dev 0.2.0 updated from 0.1.0"), "{}", o.out);
    let s = t.state();
    assert_eq!(s.modules["dev"].version, "0.2.0");
    assert_eq!(s.engine.unwrap().active, "0.2.0");
    assert!(
        !t.root().module_version_dir("dev", "0.1.0").exists(),
        "the old version is pruned"
    );
}

#[test]
fn updates_box() {
    let t = current();
    let mut s = t.state();
    t.installed_module(&mut s, "box", "0.1.0", "0.2.0");
    t.save_state(&s);
    t.publish_module("box", "0.2.0", 1, "0.2.0", true);
    let e = parse_target(Some("box"), &installed(None, &[])).unwrap_err();
    assert!(e.message.contains("Propel Box isn't installed"), "{e:?}");
    assert!(e.hint.unwrap().contains("Run 'propel install box'"));
    let o = t.run(&["update", "box"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.out.contains("Propel Box 0.2.0 updated from 0.1.0"), "{}", o.out);
    let s = t.state();
    assert_eq!(s.modules["box"].version, "0.2.0");
    assert_eq!(s.modules["dev"].version, "0.1.0", "only box is updated");
    assert!(!t.root().module_version_dir("box", "0.1.0").exists());
    assert!(
        t.root()
            .module_version_dir("box", "0.2.0")
            .join("bin/propel-box")
            .is_file()
    );
}

#[test]
fn updates_the_engine_to_the_newest_accepted() {
    let t = current();
    t.publish_engine("0.3.0", 1, true);
    let o = t.run(&["update", "runtime", "--yes"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(
        o.err
            .contains("⚠  Propel runtime 0.2.0 → 0.3.0: cached servers may be rebuilt"),
        "{}",
        o.err
    );
    let e = t.state().engine.unwrap();
    assert_eq!(
        (e.active.as_str(), e.previous.as_deref()),
        ("0.3.0", Some("0.2.0"))
    );
    assert!(t.runner.engine_calls().contains(&"sudo setup --json".to_owned()));

    // Up to date: nothing downloaded, but `propel update runtime` sets the host up again (the
    // engine's "not set up" remedies send people here).
    let before = t.runner.calls().len();
    let downloads = t.server.requests().len();
    let o = t.run(&["update", "runtime", "--yes"]);
    assert!(o.out.contains("Propel runtime 0.3.0 is up to date"), "{o:?}");
    assert!(
        t.runner.calls()[before..]
            .iter()
            .any(|c| crate::testkit::engine_args(c).contains(&"setup".to_owned()))
    );
    assert!(
        t.server.requests()[downloads..]
            .iter()
            .all(|r| r.ends_with(".json") || r.ends_with(".minisig")),
        "{:?}",
        &t.server.requests()[downloads..]
    );
    // A bare `propel update` doesn't.
    let before = t.runner.calls().len();
    assert_eq!(t.run(&["update", "--yes"]).code, 0);
    assert!(
        t.runner.calls()[before..]
            .iter()
            .all(|c| !crate::testkit::engine_args(c).contains(&"setup".to_owned()))
    );
}

#[test]
fn what_an_update_on_macos_says_of_setup() {
    let t = current_on(TestEnv::new().with_os(crate::ctx::Os::Macos));
    // The first one without the VM downloads anew what is in there.
    for (version, downloads) in [("0.3.0", false), ("0.4.0", true), ("0.5.0", false)] {
        t.publish_engine(version, 1, true);
        let o = t.run(&["update", "runtime", "--yes"]);
        assert_eq!(o.code, 0, "{o:?}");
        assert!(o.err.contains("Setting up the Propel runtime"), "{}", o.err);
        assert_eq!(
            o.err.contains("(the first time downloads about 200 MB)"),
            downloads,
            "{version}: {}",
            o.err
        );
    }
}

/// Whichever `propel` brought the runtime that has no use for it: the VM is said for as long as it is there.
#[test]
fn an_update_on_macos_says_that_the_earlier_vm_is_still_there() {
    let t = current_on(TestEnv::new().with_os(crate::ctx::Os::Macos));
    std::fs::create_dir_all(t.root().path().join("lima/propel-vm")).unwrap();
    let says = "The Linux VM of earlier versions is still in ";
    let o = t.run(&["update", "--yes"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(!o.err.contains(says), "0.2.0 runs in it: {}", o.err);
    t.publish_engine("0.4.0", 1, true);
    for args in [
        &["update", "--yes"][..],
        // Nothing to update any more, and nothing set up.
        &["update", "--yes"],
        &["update", "runtime", "--yes"],
        &["install", "dev", "--yes"],
    ] {
        let o = t.run(args);
        assert_eq!(o.code, 0, "{o:?}");
        assert_eq!(o.err.matches(says).count(), 1, "{args:?}: {}", o.err);
    }
    assert!(!t.run(&["update", "cli"]).err.contains(says));
    std::fs::remove_dir_all(t.root().lima()).unwrap();
    assert!(!t.run(&["update", "--yes"]).err.contains(says));
}

#[test]
fn update_engine_repairs_setup() {
    let t = current();
    std::fs::remove_file(
        t.sysroot()
            .join("etc/systemd/system/sockets.target.wants/propel.socket"),
    )
    .unwrap();
    let o = t.run(&["update", "runtime", "--yes"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(t.runner.engine_calls().contains(&"sudo setup --json".to_owned()));
}

#[test]
fn a_failed_engine_update_rolls_back() {
    let t = current();
    t.publish_engine("0.3.0", 1, true);
    t.runner.on_engine("setup", |_| {
        Output::failed(1, r#"{"error":{"code":"internal","message":"boom"}}"#)
    });
    let o = t.run(&["update", "runtime", "--yes"]);
    assert_eq!(o.code, 1, "{o:?}");
    assert!(o.err.contains("rolled back: 0.2.0 stays active"), "{}", o.err);
    assert_eq!(t.state().engine.unwrap().active, "0.2.0");
    // The failed setup may have changed the host: the previous engine's setup runs again,
    // through the sudo already granted (one `sudo -v`).
    let setups: Vec<_> = t
        .runner
        .calls()
        .into_iter()
        .filter(|c| crate::testkit::engine_args(c).contains(&"setup".to_owned()))
        .map(|c| crate::testkit::engine_path(&c))
        .collect();
    assert_eq!(
        setups,
        [
            t.root().engine_exe("0.3.0", &t.platform),
            t.root().engine_exe("0.2.0", &t.platform)
        ]
    );
    let validations = t
        .runner
        .calls()
        .iter()
        .filter(|c| c.args.iter().any(|a| a == "-v"))
        .count();
    assert_eq!(validations, 1);
    assert!(
        o.err.contains("Couldn't set Propel runtime 0.2.0 up again"),
        "{}",
        o.err
    );
}

#[test]
fn bare_update_with_nothing_installed() {
    let t = TestEnv::new();
    t.publish_cli("0.1.0", true);
    let o = t.run(&["update"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(t.runner.calls().is_empty());
    assert!(!o.out.contains("runtime"), "{}", o.out);
    let v = t.run(&["update", "--json"]).json();
    assert_eq!(v["engine"]["version"], serde_json::Value::Null);
}

#[test]
fn engine_override_skips_the_engine() {
    let mut t = current();
    t.env.set("PROPEL_ENGINE", "/opt/propel-engine");
    let v = t.run(&["update", "runtime", "--json"]).json();
    assert_eq!(v["engine"]["override"], "/opt/propel-engine");
}

#[cfg(unix)]
#[test]
fn self_update_on_unix() {
    let t = current();
    t.publish_cli("0.2.0", true);
    let bin = t.root().bin();
    write_exe(&bin.join("propel"), "old");
    std::os::unix::fs::symlink("propel", bin.join("ppl")).unwrap();
    let o = t.run(&["update", "cli"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.out.contains("propel updated from 0.1.0 to 0.2.0"), "{}", o.out);
    assert_eq!(
        std::fs::read_to_string(bin.join("propel")).unwrap(),
        "propel 0.2.0"
    );
    assert!(crate::fsx::is_executable(&bin.join("propel")));
    assert!(
        std::fs::symlink_metadata(bin.join("ppl"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(std::fs::read_dir(&bin).unwrap().count(), 2, "no temp files left");
    assert!(!t.root().staging().exists() || std::fs::read_dir(t.root().staging()).unwrap().count() == 0);
}

#[test]
fn self_update_needs_the_installer_layout() {
    let t = current();
    t.publish_cli("0.2.0", true);
    let o = t.run(&["update", "cli"]);
    assert_eq!(o.code, 13);
    assert!(
        o.err.contains("wasn't installed by Propel's installer"),
        "{}",
        o.err
    );
    assert!(o.err.contains("Update it the way you installed it"));
}

#[cfg(unix)]
#[test]
fn self_update_leaves_a_linked_propel_alone() {
    let t = current();
    t.publish_cli("0.2.0", true);
    let bin = t.root().bin();
    let real = t.dir.path().join("elsewhere/propel");
    write_exe(&real, "old");
    std::fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(&real, bin.join("propel")).unwrap();
    let o = t.run(&["update", "cli"]);
    assert_eq!(o.code, 13, "{o:?}");
    assert!(o.err.contains("is a link to"), "{}", o.err);
    assert_eq!(std::fs::read_to_string(&real).unwrap(), "old");
    let new = t.dir.path().join("new");
    std::fs::write(&new, "new").unwrap();
    let e = replace_binaries(&bin, &new, Os::Linux).unwrap_err();
    assert!(e.message.contains("is a link to"), "{e:?}");
}

#[test]
fn self_update_refuses_a_corrupt_binary() {
    let t = current();
    t.publish_cli("0.2.0", true);
    t.server.publish(
        manifest::CLI_REPO,
        "0.2.0",
        "propel-x86_64-unknown-linux-musl",
        b"evil".to_vec(),
    );
    write_exe(&t.root().bin().join("propel"), "old");
    let o = t.run(&["update", "cli"]);
    assert_eq!(o.code, 11);
    assert_eq!(
        std::fs::read_to_string(t.root().bin().join("propel")).unwrap(),
        "old"
    );
}

#[test]
fn windows_binaries_are_renamed_aside() {
    let d = tempfile::tempdir().unwrap();
    let bin = d.path();
    std::fs::write(bin.join("propel.exe"), "old").unwrap();
    std::fs::write(bin.join("ppl.exe"), "old").unwrap();
    std::fs::write(bin.join("propel.exe.old"), "older").unwrap();
    let new = d.path().join("new");
    std::fs::write(&new, "new").unwrap();
    replace_binaries(bin, &new, Os::Windows).unwrap();
    for n in ["propel.exe", "ppl.exe"] {
        assert_eq!(std::fs::read_to_string(bin.join(n)).unwrap(), "new");
        assert_eq!(
            std::fs::read_to_string(bin.join(format!("{n}.old"))).unwrap(),
            "old"
        );
    }
    // The next run removes them.
    let mut t = TestEnv::new().with_os(Os::Windows);
    t.env.set("PROPEL_HOME", bin.parent().unwrap().to_str().unwrap());
    let ctx = t.ctx();
    std::fs::create_dir_all(ctx.root.bin()).unwrap();
    std::fs::write(ctx.root.bin().join("propel.exe.old"), "").unwrap();
    remove_old_binaries(&ctx);
    assert!(!ctx.root.bin().join("propel.exe.old").exists());
    // Elsewhere they are left alone.
    let t = TestEnv::new();
    let ctx = t.ctx();
    std::fs::create_dir_all(ctx.root.bin()).unwrap();
    std::fs::write(ctx.root.bin().join("propel.exe.old"), "").unwrap();
    remove_old_binaries(&ctx);
    assert!(ctx.root.bin().join("propel.exe.old").exists());

    let e = replace_binaries(&d.path().join("missing"), &new, Os::Linux).unwrap_err();
    assert!(e.message.contains("disappeared"));
    let names = |dir: &Path| {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    };
    assert_eq!(
        names(bin),
        ["new", "ppl.exe", "ppl.exe.old", "propel.exe", "propel.exe.old"],
        "no temp copies left"
    );

    // A copy that can't be made changes nothing: the current binary keeps its name.
    let e = replace_binaries(bin, &d.path().join("gone"), Os::Windows).unwrap_err();
    assert!(e.message.contains("propel.exe"), "{e:?}");
    assert_eq!(std::fs::read_to_string(bin.join("propel.exe")).unwrap(), "new");
    assert_eq!(
        names(bin),
        ["new", "ppl.exe", "ppl.exe.old", "propel.exe", "propel.exe.old"]
    );
}

#[test]
fn bad_targets_and_versions() {
    let t = current();
    let o = t.run(&["update", "host"]);
    assert_eq!(o.code, 14);
    let mut t = current();
    t.version = "not-semver".into();
    let o = t.run(&["update", "cli"]);
    assert_eq!(o.code, 1);
}
