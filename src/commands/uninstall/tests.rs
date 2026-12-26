use crate::ctx::Os;
use crate::process::Output;
use crate::testkit::{TestEnv, engine_path, installed, is_sudo, write_exe};

/// What stays, except the worlds of `propel dev`.
fn kept(o: &crate::testkit::Outcome) -> Vec<String> {
    let mut kept: Vec<String> = serde_json::from_value(o.json()["kept"].clone()).unwrap();
    kept.retain(|k| k != super::WORLDS);
    kept
}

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
    assert_eq!(t.runner.engine_calls(), ["connect --json --no-start"]);
    assert!(!t.root().module_dir("dev").exists());
    let s = t.state();
    assert_eq!(s.modules.keys().collect::<Vec<_>>(), ["host"]);
    assert!(s.engine.is_some());
    assert!(t.prompt.asked().is_empty());
}

#[test]
fn removes_box_keeping_dev_and_the_runtime() {
    let t = two_modules();
    let mut s = t.state();
    t.installed_module(&mut s, "box", "0.1.0", "0.2.0");
    t.save_state(&s);
    let o = t.run(&["uninstall", "box"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.out.contains("✓  Removed Propel Box"), "{}", o.out);
    assert!(!t.root().module_dir("box").exists());
    let s = t.state();
    assert_eq!(s.modules.keys().collect::<Vec<_>>(), ["dev", "host"]);
    assert!(s.engine.is_some());
    assert!(t.runner.calls().is_empty());
    // `propel run` goes with it.
    let o = t.run(&["run", "--eula"]);
    assert_eq!(o.code, 14, "{o:?}");
    assert!(
        o.err.contains("`propel run` requires the `box` module"),
        "{}",
        o.err
    );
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
            .contains("✓  Removed the Propel runtime, its snapshots and volumes"),
        "{}",
        o.out
    );
    let calls = t.runner.calls();
    let c = calls.last().unwrap();
    assert!(is_sudo(c));
    // sudo checked the password on the terminal first (before the spinner drew).
    let v = &calls[calls.len() - 2];
    assert!(v.program.ends_with("sudo") && v.args == ["-v"], "{v:?}");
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
        [
            "No Propel modules remain. Remove the Propel runtime too, with all snapshots and every world in its volumes?"
        ]
    );
    assert!(
        o.out.contains(
            "The Propel runtime stays, with its snapshots and the worlds in its volumes. 'propel uninstall --all' removes it"
        ),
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
        ["Remove Propel completely, with its runtime, all snapshots and every world in its volumes?"]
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
    assert!(
        o.out.contains("'propel uninstall --all --yes' removes it"),
        "{}",
        o.out
    );
    assert!(!touched(&t));

    // Said also to who wants little or nothing to read. JSON is for programs: nobody is asked, terminal or not.
    for flag in ["-q", "--json"] {
        let mut t = two_modules();
        t.interactive = true;
        assert_eq!(t.run(&["uninstall", "dev"]).code, 0);
        t.interactive = flag == "--json";
        let o = t.run(&["uninstall", "host", flag]);
        assert_eq!(o.code, 0, "{o:?}");
        assert!(
            o.out.contains("The Propel runtime stays, with its snapshots"),
            "{o:?}"
        );
        assert!(t.prompt.asked().is_empty());
        if flag == "--json" {
            assert_eq!(o.json()["kept"].as_array().unwrap().len(), 1);
            assert_eq!(t.run(&["uninstall", "--all", "--json"]).code, 14);
        }
    }

    let t = two_modules();
    let o = t.run(&["uninstall", "--all"]);
    assert_eq!(o.code, 14);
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
    assert_eq!(o.code, 130, "{o:?}");
    assert_eq!(o.err, "\n  ⚠  Cancelled\n");
    assert_eq!(t.state().modules.len(), 2);
    assert!(!touched(&t));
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
    assert_eq!(v["profiles"], serde_json::json!([]));
    assert_eq!(v["links"], serde_json::json!([]));
    let t = two_modules();
    let o = t.run(&["uninstall", "--all", "--yes"]);
    assert!(o.out.contains("✓  Removed propel"), "{}", o.out);
    assert!(
        !format!("{o:?}").contains("PATH"),
        "nothing to take off it: {}",
        o.out
    );
}

/// [`two_modules`] and Box, with these in its folder of saved servers.
fn with_box(saved: &[&str]) -> TestEnv {
    let t = two_modules();
    let mut s = t.state();
    t.installed_module(&mut s, "box", "0.1.0", "0.2.0");
    t.save_state(&s);
    for name in saved {
        std::fs::create_dir_all(t.root().path().join("box-saved").join(name)).unwrap();
    }
    t
}

#[test]
fn saved_servers_stay_and_are_named() {
    // `.old.lab`: Box was killed as it put a new `lab` in its place.
    for saved in ["lab", ".old.lab"] {
        for args in [&["uninstall", "box"][..], &["uninstall", "--all", "--yes"]] {
            let t = with_box(&[saved, ".new.1"]);
            let dir = t.root().path().join("box-saved");
            let stay = format!(
                "The servers saved with 'propel box snapshot' stay in {}",
                dir.display()
            );
            let o = t.run(args);
            assert_eq!(o.code, 0, "{o:?}");
            assert!(
                o.out
                    .contains(&format!("{stay}. Delete that folder if you don't need them")),
                "{o:?}"
            );
            assert!(dir.join(saved).exists());

            let t = with_box(&[saved]);
            let dir = t.root().path().join("box-saved");
            let o = t.run(&[args, &["--json"]].concat());
            assert_eq!(o.code, 0, "{o:?}");
            let kept = kept(&o);
            assert_eq!(kept.len(), 1, "{kept:?}");
            assert!(
                kept[0].ends_with(&format!("stay in {}", dir.display())),
                "{kept:?}"
            );
        }
    }
    // Box was removed before: `--all` says it, another module doesn't.
    let t = with_box(&["lab"]);
    assert_eq!(t.run(&["uninstall", "box"]).code, 0);
    let o = t.run(&["uninstall", "dev"]);
    assert!(!format!("{o:?}").contains("box snapshot"), "{o:?}");
    let o = t.run(&["uninstall", "--all", "--yes"]);
    assert!(o.out.contains("box snapshot"), "{o:?}");
}

#[test]
fn without_saved_servers_none_are_named() {
    // Box's own files are no saved servers.
    for saved in [&[][..], OWN_FILES] {
        for args in [&["uninstall", "box"][..], &["uninstall", "--all", "--yes"]] {
            let t = with_box(saved);
            let o = t.run(&[args, &["--json"]].concat());
            assert!(kept(&o).is_empty(), "{o:?}");
        }
    }
    // What can't be read may be some.
    let t = with_box(&[]);
    std::fs::write(t.root().path().join("box-saved"), "").unwrap();
    let o = t.run(&["uninstall", "box"]);
    assert!(o.out.contains("box snapshot"), "{o:?}");
}

/// The recipes that [`with_box`]'s servers were started with, as Box notes them.
fn noted(t: &TestEnv) -> std::path::PathBuf {
    let dir = t.root().path().join("box-recipes");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("box-paper-1.toml"), "").unwrap();
    dir
}

const OWN_FILES: &[&str] = &[".lock", ".name.lab", ".box.1", ".new.1/server"];

#[test]
fn all_leaves_nothing_of_box() {
    for own in [&[][..], OWN_FILES] {
        let t = with_box(own);
        noted(&t);
        let o = t.run(&["uninstall", "--all", "--yes", "--json"]);
        assert!(kept(&o).is_empty(), "{o:?}");
        let mut left = std::fs::read_dir(t.root().path()).into_iter().flatten();
        assert!(left.next().is_none(), "{own:?}");
    }
    // The runtime went earlier.
    let t = with_box(OWN_FILES);
    let recipes = noted(&t);
    for m in ["box", "dev", "host"] {
        assert_eq!(t.run(&["uninstall", m, "--yes"]).code, 0);
        assert!(recipes.exists(), "only --all");
    }
    assert!(t.state().engine.is_none());
    assert_eq!(t.run(&["uninstall", "--all", "--yes"]).code, 0);
    assert!(!recipes.exists() && !t.root().path().join("box-saved").exists());
    // A saved server has a recipe of its own.
    let t = with_box(&["lab", ".lock"]);
    let recipes = noted(&t);
    assert_eq!(t.run(&["uninstall", "--all", "--yes"]).code, 0);
    let saved = t.root().path().join("box-saved");
    assert!(!recipes.exists() && saved.join("lab").exists() && saved.join(".lock").exists());
}

#[test]
fn a_server_that_was_saved_only_now_stays() {
    let t = with_box(&["lab/server", ".old.arena/server", ".new.1"]);
    let dir = t.root().path().join("box-saved");
    super::remove_unused(&dir).unwrap();
    assert!(dir.join("lab/server").exists() && dir.join(".old.arena/server").exists());
    assert!(!dir.join(".new.1").exists());
}

#[test]
fn what_box_needs_stays_while_boxes_may_run() {
    let stays = |t: &TestEnv, args: &[&str]| {
        let recipes = noted(t);
        let o = t.run(args);
        assert_eq!(o.code, 0, "{o:?}");
        assert!(recipes.join("box-paper-1.toml").exists(), "{o:?}");
        assert!(t.root().path().join("box-saved/.lock").exists(), "{o:?}");
        assert!(!format!("{o:?}").contains("box-"), "{o:?}");
    };
    stays(&with_box(OWN_FILES), &["uninstall", "box"]);
    // Someone else's runtime is there too.
    let t = with_box(OWN_FILES);
    write_exe(&t.path_dir().join("propel-engine"), "");
    stays(&t, &["uninstall", "--all", "--yes"]);
    // Propel's couldn't be stopped: its files are missing.
    let t = with_box(OWN_FILES);
    std::fs::remove_dir_all(t.root().engines()).unwrap();
    std::fs::remove_dir_all(t.sysroot().join("usr/local/lib/propel")).unwrap();
    stays(&t, &["uninstall", "--all", "--yes"]);
}

/// What modules and the runtime leave in the root goes too, and so the root itself.
#[test]
fn all_leaves_no_cache_and_no_lock() {
    let t = two_modules();
    let root = t.root().path().to_path_buf();
    let write = |p: &str| {
        let p = root.join(p);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "x").unwrap();
    };
    // A module removed alone takes its cache along.
    write("dev-cache/blobs/ab");
    // A killed session left this.
    t.listed_project("shop", "dev-0123456789ab");
    assert_eq!(t.run(&["uninstall", "dev"]).code, 0);
    assert!(!root.join("dev-cache").exists());

    // One from before that was so.
    write("dev-cache/plugins.json");
    write("lima/.propel-bridge.lock");
    write(".propel-bridge.lock");
    let o = t.run(&["uninstall", "--all", "--yes", "--json"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(o.json()["kept"], serde_json::json!([]));
    let left = |d: &std::path::Path| -> Vec<_> {
        let rd = std::fs::read_dir(d).into_iter().flatten();
        rd.map(|e| e.unwrap().file_name()).collect()
    };
    assert!(left(&root).is_empty(), "{:?}", left(&root));
}

#[cfg(unix)]
#[test]
fn all_takes_propel_off_path() {
    use crate::profiles::{fish_line, plain_line, posix_line};
    let t = two_modules();
    let bin = t.root().bin();
    let home = t.home();
    let lb = home.join(".local/bin");
    std::fs::create_dir_all(home.join(".config/fish/conf.d")).unwrap();
    std::fs::create_dir_all(&lb).unwrap();
    let block = |l: String| crate::profiles::block(&l);
    std::fs::write(home.join(".zshenv"), block(posix_line(&bin))).unwrap();
    std::fs::write(home.join(".zshrc"), format!("mine\n{}", block(plain_line(&bin)))).unwrap();
    std::fs::write(
        home.join(".config/fish/conf.d/propel.fish"),
        block(fish_line(&bin)),
    )
    .unwrap();
    // Another root's line and a file of someone else's stay.
    let other = posix_line(std::path::Path::new("/elsewhere/bin"));
    std::fs::write(home.join(".profile"), block(other.clone())).unwrap();
    std::os::unix::fs::symlink(bin.join("propel"), lb.join("propel")).unwrap();
    std::os::unix::fs::symlink(bin.join("ppl"), lb.join("ppl")).unwrap();
    write_exe(&lb.join("other"), "");

    let o = t.run(&["uninstall", "--all", "--yes", "--json"]);
    assert_eq!(o.code, 0, "{o:?}");
    let v = o.json();
    assert_eq!(v["profiles"].as_array().unwrap().len(), 3, "{v}");
    assert_eq!(v["links"], serde_json::json!([lb.join("propel"), lb.join("ppl")]));
    assert_eq!(std::fs::read_to_string(home.join(".zshenv")).unwrap(), "");
    assert!(!home.join(".config/fish/conf.d/propel.fish").exists());
    assert_eq!(std::fs::read_to_string(home.join(".zshrc")).unwrap(), "mine\n");
    assert_eq!(
        std::fs::read_to_string(home.join(".profile")).unwrap(),
        block(other)
    );
    assert!(!lb.join("propel").is_symlink() && !lb.join("ppl").is_symlink());
    assert!(lb.join("other").exists());

    let t = two_modules();
    let home = t.home();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join(".zshenv"), block(posix_line(&t.root().bin()))).unwrap();
    let lb = home.join(".local/bin");
    std::fs::create_dir_all(&lb).unwrap();
    std::os::unix::fs::symlink(t.root().bin().join("ppl"), lb.join("ppl")).unwrap();
    let o = t.run(&["uninstall", "--all", "--yes"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(
        o.out.contains(&format!(
            "✓  Removed {} from PATH in {}",
            t.root().bin().display(),
            home.join(".zshenv").display()
        )),
        "{}",
        o.out
    );
    assert!(o.out.contains("✓  Removed the links"), "{}", o.out);
}

#[cfg(unix)]
#[test]
fn path_entries_that_cant_be_removed_are_said_and_kept() {
    use std::os::unix::fs::PermissionsExt;
    if crate::testkit::this_uid() == 0 {
        return;
    }
    let t = two_modules();
    let lb = t.home().join(".local/bin");
    std::fs::create_dir_all(&lb).unwrap();
    std::os::unix::fs::symlink(t.root().bin().join("propel"), lb.join("propel")).unwrap();
    std::fs::set_permissions(&lb, std::fs::Permissions::from_mode(0o555)).unwrap();
    let o = t.run(&["uninstall", "--all", "--yes", "--json"]);
    std::fs::set_permissions(&lb, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(kept(&o).len(), 1, "{}", o.out);
    let o = t.run(&["uninstall", "--all", "--yes"]);
    assert_eq!(o.code, 0, "{o:?}");
}

#[test]
fn windows_keeps_its_user_path() {
    let t = TestEnv::new().with_os(Os::Windows);
    t.engine_ok();
    let mut s = installed(None, &[]);
    s.engine = Some(t.managed_engine("0.2.0"));
    t.installed_module(&mut s, "dev", "0.1.0", "0.2.0");
    t.save_state(&s);
    let o = t.run(&["uninstall", "--all", "--yes"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.err.contains("may still be on your PATH"), "{}", o.err);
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
    assert_eq!(o.code, 13, "{o:?}");
    assert!(o.err.contains("Propel servers are still running"), "{}", o.err);
    assert!(
        o.err
            .contains("'propel status' shows them. Stop them, or run this again with --force"),
        "{}",
        o.err
    );
    assert!(t.state().engine.is_some(), "the runtime is kept");
    assert_eq!(
        t.state().modules.len(),
        2,
        "and the modules: the runtime goes first"
    );
    assert!(t.root().module_dir("dev").exists());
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
    assert_eq!(o.code, 13);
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
    // As a program that isn't there comes out.
    t.runner.on_engine("connect", |_| {
        Output::failed(
            8,
            r#"{"error":{"code":"env_unsupported","message":"can't be run"}}"#,
        )
    });
    let o = t.run(&["uninstall", "dev", "--yes"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(
        o.err.contains("⚠  The Propel runtime's files are missing"),
        "{}",
        o.err
    );
    assert!(t.state().engine.is_none());
    assert!(!touched(&t));
}

#[test]
fn no_runtime_at_all() {
    let t = TestEnv::new();
    let mut s = installed(None, &[]);
    t.installed_module(&mut s, "dev", "0.1.0", "0.2.0");
    t.save_state(&s);
    let o = t.run(&["uninstall", "dev", "--yes"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.err.contains("No Propel runtime to remove"), "{}", o.err);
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

/// The VM of earlier runtimes isn't an uninstall's to remove: nobody is to think it is gone. With no runtime
/// left either, or one whose files are missing.
#[test]
fn an_earlier_vm_stays_and_is_said() {
    for runtime in [Some(true), Some(false), None] {
        let t = TestEnv::new().with_os(Os::Macos);
        t.engine_ok();
        let vm = t.root().path().join("lima/propel-vm");
        std::fs::create_dir_all(&vm).unwrap();
        let state = || {
            let mut s = installed(None, &[]);
            s.engine = runtime.map(|_| t.managed_engine("0.4.0"));
            if runtime == Some(false) {
                std::fs::remove_dir_all(t.root().engines()).unwrap();
            }
            t.save_state(&s);
        };
        state();
        let o = t.run(&["uninstall", "--all", "--yes"]);
        assert_eq!(o.code, 0, "{o:?}");
        let says = "The Linux VM of earlier versions is still in ";
        assert_eq!(o.err.matches(says).count(), 1, "{}", o.err);
        assert!(vm.is_dir());

        state();
        let o = t.run(&["uninstall", "--all", "--yes", "--json"]);
        assert_eq!(o.code, 0, "{o:?}");
        let kept = o.json()["kept"].clone();
        assert_eq!(kept.as_array().unwrap().len(), 1, "{kept}");
        assert!(kept[0].as_str().unwrap().starts_with(says), "{kept}");
    }
}

/// With a runtime that still runs in it, it goes: said before anything is removed, in time for a no.
#[test]
fn a_vm_that_goes_with_its_runtime_is_said_first() {
    let mut t = TestEnv::new().with_os(Os::Macos);
    t.engine_ok();
    std::fs::create_dir_all(t.root().path().join("lima/propel-vm")).unwrap();
    let mut s = installed(None, &[]);
    s.engine = Some(t.managed_engine("0.3.1"));
    t.save_state(&s);
    t.interactive = true;
    t.prompt.answer(Some(false));
    let o = t.run(&["uninstall", "--all"]);
    assert_eq!(o.code, 130, "{o:?}");
    assert!(o.err.contains("goes with the runtime"), "{}", o.err);
    assert!(t.state().engine.is_some());

    // Where nobody is asked the runtime stays, and so does its VM.
    t.interactive = false;
    t.installed_module(&mut s, "dev", "0.1.0", "0.2.0");
    t.save_state(&s);
    let o = t.run(&["uninstall", "dev"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(!o.err.contains("goes with the runtime"), "{}", o.err);
}

#[test]
fn modules_that_arent_installed() {
    let t = two_modules();
    let o = t.run(&["uninstall", "nope"]);
    assert_eq!(o.code, 14);
    assert!(o.err.contains("isn't installed"), "{}", o.err);
    assert!(o.err.contains("propel version"));
    let o = t.run(&["uninstall"]);
    assert_eq!(o.code, 14, "a module or --all is required");
    // `run` and `engine` are refused as install refuses them, not "isn't installed".
    let o = t.run(&["uninstall", "run"]);
    assert_eq!(o.code, 14, "{o:?}");
    assert!(
        o.err.contains("`propel run` is short for `propel box run`"),
        "{}",
        o.err
    );
    assert!(o.err.contains("Run 'propel install box'"), "{}", o.err);
    let o = t.run(&["uninstall", "engine"]);
    assert_eq!(o.code, 14, "{o:?}");
    assert!(o.err.contains("`engine` is not a module"), "{}", o.err);
    assert_eq!(t.state().modules.len(), 2, "nothing is removed");
}

#[test]
fn all_keeps_what_propel_did_not_put_there() {
    let t = two_modules();
    let bin = t.root().bin();
    write_exe(&bin.join("propel"), "");
    write_exe(&bin.join("ppl"), "");
    write_exe(&bin.join("propel.old"), "");
    // A PROPEL_HOME shared with other tools.
    write_exe(&bin.join("other-tool"), "");
    std::fs::write(t.root().path().join("notes.txt"), "mine").unwrap();
    std::fs::create_dir_all(t.root().modules().join("local")).unwrap();
    // Named like a module's cache, but no module makes it.
    std::fs::create_dir_all(t.root().path().join("host-cache")).unwrap();
    let o = t.run(&["uninstall", "--all", "--yes", "--force"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(
        crate::testkit::engine_args(t.runner.calls().last().unwrap()),
        ["uninstall", "--purge", "--json", "--force"]
    );
    for gone in ["propel", "ppl", "propel.old"] {
        assert!(!bin.join(gone).exists(), "{gone}");
    }
    assert!(bin.join("other-tool").exists());
    assert!(t.root().path().join("notes.txt").exists());
    assert!(t.root().modules().join("local").exists());
    assert!(t.root().path().join("host-cache").exists());
    for gone in [
        t.root().installed_json(),
        t.root().engines(),
        t.root().module_dir("dev"),
        t.root().lock_file(),
        t.root().staging(),
    ] {
        assert!(!gone.exists(), "{}", gone.display());
    }
}

#[test]
fn a_runtime_propel_did_not_install_stays() {
    let t = TestEnv::new();
    t.engine_ok();
    let mut s = installed(None, &[]);
    t.installed_module(&mut s, "dev", "0.1.0", "0.2.0");
    t.save_state(&s);
    let on_path = t.path_dir().join("propel-engine");
    write_exe(&on_path, "");
    let o = t.run(&["uninstall", "dev", "--yes"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(
        o.err.contains("wasn't installed by propel; it stays"),
        "{}",
        o.err
    );
    assert!(!touched(&t), "only looked at");
    assert!(on_path.exists());
}

#[cfg(unix)]
#[test]
fn what_cant_be_removed_is_said_and_kept() {
    use std::os::unix::fs::PermissionsExt;
    if crate::testkit::this_uid() == 0 {
        return; // root removes read-only directories' entries anyway
    }
    let mode =
        |p: &std::path::Path, m| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
    let t = two_modules();
    let bin = t.root().bin();
    write_exe(&bin.join("propel"), "");
    mode(&bin, 0o555);
    mode(&t.root().engines(), 0o555);
    let o = t.run(&["uninstall", "--all", "--yes", "--json"]);
    mode(&bin, 0o755);
    mode(&t.root().engines(), 0o755);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(kept(&o).len(), 2, "{o:?}");
    assert!(bin.join("propel").exists());
    // The runtime is forgotten anyway: the engine's uninstall ran.
    assert!(!t.root().installed_json().exists());

    // What Box noted, and its own files where the saved servers were.
    let t = with_box(&[".new.1/server"]);
    let dirs = [noted(&t), t.root().path().join("box-saved/.new.1")];
    dirs.iter().for_each(|d| mode(d, 0o555));
    let o = t.run(&["uninstall", "--all", "--yes", "--json"]);
    dirs.iter().for_each(|d| mode(d, 0o755));
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(kept(&o).len(), 2, "{o:?}");

    let t = two_modules();
    write_exe(&t.root().bin().join("propel"), "");
    mode(&t.root().bin(), 0o555);
    let o = t.run(&["uninstall", "--all", "--yes"]);
    mode(&t.root().bin(), 0o755);
    assert!(
        o.err.contains("is in use; delete it once this command ends"),
        "{}",
        o.err
    );
    assert!(!o.out.contains("Removed propel\n"), "{}", o.out);

    let t = two_modules();
    mode(&t.root().engines(), 0o555);
    let o = t.run(&["uninstall", "dev"]);
    assert_eq!(o.code, 0);
    let o = t.run(&["uninstall", "host", "--yes"]);
    mode(&t.root().engines(), 0o755);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.err.contains("Couldn't remove the runtime's files"), "{}", o.err);
    assert!(t.state().engine.is_none(), "the state forgets the runtime first");
}

#[test]
fn the_worlds_of_dev_stay_and_are_named() {
    for args in [&["uninstall", "dev"][..], &["uninstall", "--all", "--yes"]] {
        let t = two_modules();
        let world = t
            .listed_project("shop", "dev-0123456789ab")
            .join(".propel/dev-world/world");
        std::fs::create_dir_all(&world).unwrap();
        let o = t.run(args);
        assert_eq!(o.code, 0, "{o:?}");
        assert!(o.out.contains(super::WORLDS), "{}", o.out);
        assert!(world.exists() && !t.root().path().join("dev-cache").exists());
        let kept = two_modules().run(&[args, &["--json"]].concat()).json()["kept"].clone();
        assert_eq!(kept, serde_json::json!([super::WORLDS]));
    }
    let o = with_box(&[]).run(&["uninstall", "box"]);
    assert!(!o.out.contains(super::WORLDS), "{}", o.out);
}

/// Before any question, and before anything goes.
#[test]
fn a_running_session_blocks_removal() {
    let record = serde_json::json!({ "working": true });
    let with_session = || {
        let mut t = two_modules();
        t.interactive = true;
        let held = t.session("shop", "dev-0123456789ab", record.clone());
        (t, held)
    };
    for args in [&["uninstall", "dev"][..], &["uninstall", "--all"]] {
        let (t, (shop, _lock)) = with_session();
        let o = t.run(args);
        assert_eq!(o.code, 13, "{o:?}");
        let says = format!(
            "'propel dev' still runs in {}\n  End it with 'propel dev stop' there, or Ctrl-C in its terminal. Or",
            shop.display()
        );
        assert!(o.err.contains(&says), "{}", o.err);
        assert!(t.prompt.asked().is_empty() && !touched(&t));
        assert!(t.root().module_dir("dev").exists());
        assert!(t.root().path().join("dev-cache/sessions").exists());
        let e = t.run(&[args, &["--yes", "--json"]].concat()).err_json();
        assert_eq!(e["error"]["code"], "in_use");
        assert_eq!(e["error"]["details"]["sessions"], serde_json::json!([shop]));

        let o = t.run(&[args, &["--yes", "--force"]].concat());
        assert_eq!(o.code, 0, "{o:?}");
        let warning = format!(
            "⚠  'propel dev' still runs in {}. What changed in its world may be lost\n",
            shop.display()
        );
        assert!(o.err.contains(&warning), "{}", o.err);
        assert!(!t.root().module_dir("dev").exists());
    }
    // Another module goes: not the last one, and then the last one with the runtime.
    let (t, _held) = with_session();
    assert_eq!(t.run(&["uninstall", "host"]).code, 0);
    let mut s = t.state();
    s.modules.clear();
    t.installed_module(&mut s, "host", "0.1.0", "0.2.0");
    t.save_state(&s);
    assert_eq!(t.run(&["uninstall", "host", "--yes"]).code, 13);
}

/// Whether the runtime was asked for more than a look.
fn touched(t: &TestEnv) -> bool {
    let looks = |c: &String| c.starts_with("connect ") || c.starts_with("ls ");
    !t.runner.engine_calls().iter().all(looks)
}

#[test]
fn a_session_that_may_run_blocks_removal() {
    for args in [&["uninstall", "dev"][..], &["uninstall", "--all", "--yes"]] {
        let t = two_modules();
        let shop = t.listed_project("shop", "dev-0123456789ab");
        std::fs::remove_dir_all(&shop).unwrap();
        let o = t.run(args);
        assert_eq!(o.code, 13, "{o:?}");
        let says = format!(
            "'propel dev' may still run in {}\n  End it with 'propel dev stop' there, or Ctrl-C in its terminal. \
             Where none runs any more, delete {}. Or run",
            shop.display(),
            t.entry("dev-0123456789ab").display()
        );
        assert!(o.err.contains(&says), "{}", o.err);
        assert!(t.root().path().join("dev-cache/sessions").exists() && !touched(&t));
        assert_eq!(t.run(&[args, &["--force"]].concat()).code, 0);
        // As it says.
        let t = two_modules();
        std::fs::remove_dir_all(t.listed_project("shop", "dev-0123456789ab")).unwrap();
        std::fs::remove_file(t.entry("dev-0123456789ab")).unwrap();
        assert_eq!(t.run(args).code, 0);
    }
}

/// Released versions of Propel Dev don't list theirs.
#[test]
fn a_server_of_an_unlisted_session_blocks_removal() {
    let awake = |servers: serde_json::Value| {
        let t = two_modules();
        t.runner.on_engine("connect", |_| {
            Output::ok(
                r#"{"api":1,"running":true,"endpoint":"unix:/r/propel.sock","engine":{"version":"0.2.0","build_id":"b"}}"#,
            )
        });
        t.runner.on_engine("ls", move |_| Output::ok(servers.to_string()));
        t
    };
    let servers = serde_json::json!([
        { "id": "ins_1", "name": "lab", "owner": "box", "state": "ready" },
        { "id": "ins_2", "name": "dev-0123456789ab", "state": "ready" },
    ]);
    let t = awake(servers.clone());
    let o = t.run(&["uninstall", "dev"]);
    assert_eq!(o.code, 13, "{o:?}");
    assert!(
        o.err.contains("'propel dev' may still run on dev-0123456789ab\n"),
        "{}",
        o.err
    );
    assert!(
        o.err.contains("'propel stop NAME' ends a server that is left"),
        "{}",
        o.err
    );
    assert!(t.root().module_dir("dev").exists());
    let e = t.run(&["uninstall", "dev", "--json"]).err_json();
    assert_eq!(
        e["error"]["details"]["servers"],
        serde_json::json!(["dev-0123456789ab"])
    );
    // With a session that is listed, and has another server.
    let (web, _lock) = t.session("web", "dev-ba9876543210", serde_json::json!({ "working": true }));
    let o = t.run(&["uninstall", "dev", "--force"]);
    assert_eq!(o.code, 0, "{o:?}");
    let warning = format!(
        "still runs in {}. 'propel dev' may still run on dev-0123456789ab. What changed",
        web.display()
    );
    assert!(o.err.contains(&warning), "{}", o.err);

    // Boxes don't need it, and nobody asks for another module.
    let t = awake(serde_json::json!([servers[0]]));
    assert_eq!(t.run(&["uninstall", "dev"]).code, 0);
    let t = awake(servers);
    assert_eq!(t.run(&["uninstall", "host"]).code, 0);
    assert!(t.runner.engine_calls().is_empty());

    // A runtime that doesn't tell.
    let t = two_modules();
    t.runner.on_engine("connect", |_| Output {
        timed_out: true,
        ..Output::default()
    });
    let o = t.run(&["uninstall", "dev"]);
    assert_eq!(o.code, 13, "{o:?}");
    assert!(
        o.err
            .contains("Can't tell whether a 'propel dev' still runs: the Propel runtime doesn't answer\n"),
        "{}",
        o.err
    );
    assert!(t.root().module_dir("dev").exists());
    // What is known is said.
    let (shop, _lock) = t.session("shop", "dev-0123456789ab", serde_json::json!({ "working": true }));
    let e = t.run(&["uninstall", "dev", "--json"]).err_json();
    assert_eq!(e["error"]["code"], "in_use");
    let details = serde_json::json!({ "sessions": [shop], "servers": null });
    assert_eq!(e["error"]["details"], details);
    assert_eq!(t.run(&["uninstall", "dev", "--force"]).code, 0);
}
