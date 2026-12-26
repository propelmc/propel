use super::*;
use crate::ctx::Platform;
use crate::testkit::{TestEnv, installed, write_exe};

fn global() -> Global {
    Global::default()
}

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

#[test]
fn engine_resolution_order() {
    let mut t = TestEnv::new();
    let ctx = t.ctx();
    assert_eq!(resolve_engine(&ctx, None), None);
    let on_path = t.fake_tool("propel-engine");
    let ctx = t.ctx();
    assert_eq!(
        resolve_engine(&ctx, Some(&installed(None, &[]))),
        Some(EngineBin {
            path: on_path.clone(),
            source: EngineSource::Path
        })
    );
    let managed = installed(Some("0.2.0"), &[]);
    let e = resolve_engine(&ctx, Some(&managed)).unwrap();
    assert_eq!(e.source, EngineSource::Managed);
    assert_eq!(e.path, t.root().engine_exe("0.2.0", &t.platform));
    t.env.set("PROPEL_ENGINE", "/opt/propel-engine");
    let ctx = t.ctx();
    assert_eq!(
        resolve_engine(&ctx, Some(&managed)),
        Some(EngineBin {
            path: "/opt/propel-engine".into(),
            source: EngineSource::Override
        })
    );
}

#[test]
fn path_search_skips_relative_and_empty_entries() {
    let mut t = TestEnv::new();
    let cwd_tool = std::env::current_dir().unwrap().join("propel-x");
    assert!(!cwd_tool.exists());
    let dir = t.path_dir();
    let path = std::env::join_paths([
        std::path::PathBuf::from(""),
        ".".into(),
        "rel".into(),
        dir.clone(),
    ])
    .unwrap();
    t.env.set("PATH", path);
    write_exe(&dir.join("propel-x"), "");
    let ctx = t.ctx();
    assert_eq!(find_on_path(&ctx, "propel-x"), Some(dir.join("propel-x")));
    assert_eq!(find_on_path(&ctx, "propel-y"), None);
    // Not executable.
    std::fs::write(dir.join("propel-z"), "").unwrap();
    assert_eq!(find_on_path(&ctx, "propel-z").is_some(), cfg!(windows));
    t.env.remove("PATH");
    assert_eq!(find_on_path(&t.ctx(), "propel-x"), None);
}

#[test]
fn only_absolute_path_entries_are_searched() {
    let abs = std::env::temp_dir();
    let path = std::env::join_paths([
        std::path::PathBuf::from(""),
        ".".into(),
        "rel".into(),
        "../up".into(),
        abs.clone(),
    ])
    .unwrap();
    assert_eq!(search_dirs(&path).collect::<Vec<_>>(), [abs]);
}

#[test]
fn a_relative_path_entry_never_finds_a_program() {
    // A real directory, reached through a relative entry (from the working directory): the
    // program in it is not found.
    let mut t = TestEnv::new();
    let cwd = std::env::current_dir().unwrap();
    let here = tempfile::tempdir_in(&cwd).unwrap();
    write_exe(&here.path().join("propel-x"), "");
    let rel = here.path().strip_prefix(&cwd).unwrap().to_path_buf();
    assert!(rel.is_relative() && rel.join("propel-x").is_file());
    t.env
        .set("PATH", std::env::join_paths([rel.clone(), ".".into()]).unwrap());
    assert_eq!(find_on_path(&t.ctx(), "propel-x"), None);
    t.env.set("PATH", here.path());
    assert_eq!(
        find_on_path(&t.ctx(), "propel-x"),
        Some(here.path().join("propel-x"))
    );
}

#[test]
fn windows_runs_exe_cmd_and_bat_only() {
    let mut t = TestEnv::new();
    t.platform = Platform {
        os: Os::Windows,
        arch: "x86_64".into(),
    };
    let dir = t.path_dir();
    write_exe(&dir.join("propel-a.js"), "");
    write_exe(&dir.join("propel-a.bat"), "");
    write_exe(&dir.join("propel-b.cmd"), "");
    write_exe(&dir.join("propel-b.exe"), "");
    let ctx = t.ctx();
    assert_eq!(find_on_path(&ctx, "propel-a"), Some(dir.join("propel-a.bat")));
    assert_eq!(find_on_path(&ctx, "propel-b"), Some(dir.join("propel-b.exe")));
}

#[test]
fn override_variables() {
    assert_eq!(override_var("dev"), "PROPEL_MODULE_DEV");
    assert_eq!(override_var("my-mod"), "PROPEL_MODULE_MY_MOD");
    let env = crate::ctx::Env::from_pairs([
        ("PROPEL_MODULE_DEV", "/b/dev"),
        ("PROPEL_MODULE_MY_MOD", "/b/m"),
        ("PROPEL_MODULE_ENGINE", "/b/engine"),
        ("PROPEL_MODULE_INSTALL", "/b/install"),
        ("PROPEL_MODULE_", "/b/none"),
        ("PROPEL_MODULE_A-B", "/b/dash"),
        ("PROPEL_MODULE_X.Y", "/b/dot"),
        ("PROPEL_MODULE_EMPTY", ""),
        ("PROPEL_ENGINE", "/b/e"),
        ("OTHER", "x"),
    ]);
    assert_eq!(
        module_overrides(&env),
        [
            ("dev", "PROPEL_MODULE_DEV", "/b/dev"),
            ("my_mod", "PROPEL_MODULE_MY_MOD", "/b/m"),
        ]
        .map(|(name, var, program)| Override {
            name: name.into(),
            var: var.into(),
            program: program.into(),
        })
    );
    // Unix names are case-sensitive: resolution never reads this one.
    let lower = crate::ctx::Env::from_pairs([("PROPEL_MODULE_Dev", "/b/dev")]);
    assert_eq!(module_overrides(&lower).len(), usize::from(cfg!(windows)));
}

#[test]
fn module_resolution_order() {
    let mut t = TestEnv::new();
    let mut s = installed(None, &[]);
    t.installed_module(&mut s, "dev", "0.1.0", "0.2.0");
    let on_path = t.fake_tool("propel-dev");
    let ctx = t.ctx();
    let installed_bin = t.root().module_version_dir("dev", "0.1.0").join("bin/propel-dev");
    assert_eq!(
        resolve_module(&ctx, &Ok(s.clone()), "dev").unwrap(),
        Some(ModuleBin::Installed {
            path: installed_bin.clone(),
            version: "0.1.0".into()
        })
    );
    assert_eq!(
        resolve_module(&ctx, &Ok(installed(None, &[])), "dev").unwrap(),
        Some(ModuleBin::OnPath(on_path.clone()))
    );
    assert_eq!(
        resolve_module(&ctx, &Ok(installed(None, &[])), "host").unwrap(),
        None
    );
    let dev_build = t.dir.path().join("build/propel-dev");
    write_exe(&dev_build, "");
    t.env.set("PROPEL_MODULE_DEV", &dev_build);
    let ctx = t.ctx();
    let r = resolve_module(&ctx, &Ok(s.clone()), "dev").unwrap().unwrap();
    assert_eq!(r, ModuleBin::Override(dev_build.clone()));
    assert_eq!(r.path(), dev_build);
    // An override wins even over a broken state.
    let broken: Result<Installed> = Err(Error::internal("corrupt"));
    assert!(resolve_module(&ctx, &broken, "dev").is_ok());
    assert_eq!(
        resolve_module(&ctx, &broken, "host").unwrap_err().message,
        "corrupt"
    );
    t.env.set("PROPEL_MODULE_DEV", t.dir.path().join("missing"));
    let e = resolve_module(&t.ctx(), &Ok(s), "dev").unwrap_err();
    assert_eq!(e.code, "env_unsupported");
    assert!(e.message.contains("PROPEL_MODULE_DEV="));
}

#[test]
fn installed_modules_are_validated() {
    let t = TestEnv::new();
    let ctx = t.ctx();
    let mut s = installed(None, &["dev"]);
    // Recorded but missing on disk.
    let e = resolve_module(&ctx, &Ok(s.clone()), "dev").unwrap_err();
    assert_eq!(e.code, "not_found");
    assert!(e.hint.unwrap().contains("propel install dev"));
    // A tampered entry or version can't point elsewhere.
    s.modules.get_mut("dev").unwrap().entry = "../../../bin/sh".into();
    assert!(
        resolve_module(&ctx, &Ok(s.clone()), "dev")
            .unwrap_err()
            .message
            .contains("leaves")
    );
    s.modules.get_mut("dev").unwrap().version = "../x".into();
    assert!(
        resolve_module(&ctx, &Ok(s), "dev")
            .unwrap_err()
            .message
            .contains("not a version")
    );
}

#[test]
fn handoff_sets_exactly_seven_variables() {
    let t = TestEnv::new();
    let ctx = t.ctx();
    let g = Global {
        json: true,
        quiet: true,
        verbose: 2,
        host: Some("http://h:7171".into()),
        ..Global::default()
    };
    let c = command(
        &ctx,
        &g,
        Some(Path::new("/e/propel-engine")),
        Path::new("/m/propel-dev"),
        &os(&["run", "--json"]),
    );
    assert_eq!(c.get_program(), "/m/propel-dev");
    assert_eq!(c.get_args().collect::<Vec<_>>(), ["run", "--json"]);
    let envs: Vec<(String, Option<String>)> = c
        .get_envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.map(|v| v.to_string_lossy().into_owned()),
            )
        })
        .collect();
    let exe = t.root().bin().join("propel").to_string_lossy().into_owned();
    let home = t.root().path().to_string_lossy().into_owned();
    let mut want: Vec<(String, Option<String>)> = vec![
        ("PROPEL_BIN".into(), Some(exe)),
        ("PROPEL_ENGINE".into(), Some("/e/propel-engine".into())),
        ("PROPEL_HOME".into(), Some(home)),
        ("PROPEL_HOST".into(), Some("http://h:7171".into())),
        ("PROPEL_JSON".into(), Some("1".into())),
        ("PROPEL_QUIET".into(), Some("1".into())),
        ("PROPEL_VERBOSE".into(), Some("2".into())),
    ];
    let mut got = envs.clone();
    got.sort();
    want.sort();
    assert_eq!(got, want);
    assert_eq!(HANDOFF_VARS.len(), 7);
    // HANDOFF_VARS is the list: every name the handoff sets, in its order.
    let names: Vec<&str> = handoff_env(&ctx, &g, None).iter().map(|(k, _)| *k).collect();
    assert_eq!(names, HANDOFF_VARS);

    // Absent flags are removed, not inherited.
    let c = command(&ctx, &global(), None, Path::new("/m/x"), &[]);
    let removed: Vec<String> = c
        .get_envs()
        .filter(|(_, v)| v.is_none())
        .map(|(k, _)| k.to_string_lossy().into_owned())
        .collect();
    let mut removed = removed;
    removed.sort();
    assert_eq!(
        removed,
        [
            "PROPEL_ENGINE",
            "PROPEL_HOST",
            "PROPEL_JSON",
            "PROPEL_QUIET",
            "PROPEL_VERBOSE"
        ]
    );
}

#[test]
fn engine_is_never_a_module() {
    let mut t = TestEnv::new();
    // propel-engine on PATH, in <root>/engine/, and named by an override.
    t.fake_tool("propel-engine");
    write_exe(&t.root().engine_exe("0.2.0", &t.platform), "");
    t.save_state(&installed(Some("0.2.0"), &[]));
    let fake = t.dir.path().join("engine-mod");
    write_exe(&fake, "");
    t.env.set("PROPEL_MODULE_ENGINE", &fake);
    let ctx = t.ctx();
    let e = prepare(&ctx, &global(), &Ok(t.state()), &os(&["engine", "serve"])).unwrap_err();
    assert_eq!(e.code, "invalid_argument");
    assert_eq!(e.message, "unrecognized subcommand 'engine'");
    let o = t.run(&["engine", "version", "--json"]);
    assert_eq!(o.code, 14);
    assert!(o.err.contains("unrecognized subcommand 'engine'"), "{}", o.err);
    assert!(t.runner.calls().is_empty());
    let o = t.run(&["--json", "engine"]);
    assert_eq!(o.err_json()["error"]["code"], "invalid_argument");
}

#[test]
fn names_that_cant_be_modules() {
    let t = TestEnv::new();
    let ctx = t.ctx();
    for bad in ["Dev", "a/b", "../x", "install", "help"] {
        let e = prepare(&ctx, &global(), &Ok(installed(None, &[])), &os(&[bad])).unwrap_err();
        assert!(
            e.message.starts_with("unrecognized subcommand"),
            "{bad}: {}",
            e.message
        );
    }
    assert!(prepare(&ctx, &global(), &Ok(installed(None, &[])), &[]).is_err());
}

#[test]
fn not_installed_and_typos() {
    let t = TestEnv::new();
    let o = t.run(&["dev", "new"]);
    assert_eq!(o.code, 14);
    assert!(o.err.contains("`propel dev` is not installed"), "{}", o.err);
    assert!(o.err.contains("Run 'propel install dev' to install it"));
    let o = t.run(&["instal", "dev"]);
    assert!(o.err.contains("did you mean `propel install`?"), "{}", o.err);
    // Propel Host has no release yet: no suggestion, and a clear answer for its name.
    let o = t.run(&["hots"]);
    assert!(!o.err.contains("propel host"), "{}", o.err);
    let o = t.run(&["host"]);
    assert_eq!(o.code, 14);
    assert!(o.err.contains("Propel Host isn't available yet"), "{}", o.err);
    let o = t.run(&["zzzzzz"]);
    assert!(o.err.contains("see `propel --help`"), "{}", o.err);
    let mut s = installed(None, &[]);
    s.modules
        .insert("mymodule".into(), crate::testkit::module_state("1.0.0", "x"));
    let e = unrecognized("mymodul", Some(&s));
    assert!(e.hint.unwrap().contains("propel mymodule"));
}

#[test]
fn prepared_commands_carry_the_engine() {
    let t = TestEnv::new();
    let mut s = installed(Some("0.2.0"), &[]);
    t.installed_module(&mut s, "dev", "0.1.0", "0.2.0");
    let ctx = t.ctx();
    let c = prepare(&ctx, &global(), &Ok(s), &os(&["dev", "new", "x"])).unwrap();
    assert!(c.get_program().to_string_lossy().ends_with("propel-dev"));
    let engine = c
        .get_envs()
        .find(|(k, _)| *k == "PROPEL_ENGINE")
        .unwrap()
        .1
        .unwrap();
    assert_eq!(Path::new(engine), t.root().engine_exe("0.2.0", &t.platform));
}

#[test]
fn an_in_process_run_records_the_handoff() {
    let t = TestEnv::new();
    let mut s = installed(Some("0.2.0"), &[]);
    t.installed_module(&mut s, "dev", "0.1.0", "0.2.0");
    t.save_state(&s);
    let o = t.run(&["--json", "dev", "new", "x"]);
    assert_ne!(o.code, 0);
    assert!(o.err.contains(crate::testkit::EXEC_RECORDED), "{}", o.err);
    let h = t.handoffs();
    assert_eq!(h.len(), 1);
    assert_eq!(
        h[0].program,
        t.root().module_version_dir("dev", "0.1.0").join("bin/propel-dev")
    );
    assert_eq!(h[0].args, os(&["new", "x"]));
    assert!(h[0].env.contains(&("PROPEL_JSON".into(), Some("1".into()))));
    let names: Vec<_> = h[0].env.iter().map(|(k, _)| k.clone()).collect();
    assert_eq!(names, HANDOFF_VARS.map(OsString::from));
}

#[cfg(unix)]
#[test]
fn a_module_that_cant_start() {
    let t = TestEnv::new();
    let mut s = installed(None, &[]);
    t.installed_module(&mut s, "dev", "0.1.0", "0.2.0");
    // A file without its exec bit: exec fails (EACCES) and propel stays.
    use std::os::unix::fs::PermissionsExt;
    let p = t.root().module_version_dir("dev", "0.1.0").join("bin/propel-dev");
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
    let mut ctx = t.ctx();
    ctx.exec = Box::new(exec);
    let e = run(&ctx, &global(), &Ok(s), &os(&["dev"]));
    assert_eq!(e.code, "env_unsupported");
    assert!(e.message.starts_with("can't run"), "{}", e.message);
}

/// `propel run <args...>` is `propel-box run <args...>`, every argument untouched.
#[test]
fn run_is_box_run() {
    let t = TestEnv::new();
    let mut s = installed(Some("0.2.0"), &[]);
    t.installed_module(&mut s, "box", "0.1.0", "0.2.0");
    t.save_state(&s);
    let box_bin = t.root().module_version_dir("box", "0.1.0").join("bin/propel-box");
    let argv = [
        "purpur@26.2#2618",
        "--help",
        "--eula",
        "--json",
        "-q",
        "-v",
        "--host",
        "h",
        "--exec",
        "say hi",
        "--expect",
        "^hi$",
        "--",
        "--foo",
        "",
        "a b",
    ];
    let c = prepare(
        &t.ctx(),
        &global(),
        &Ok(s.clone()),
        &os(&[&["run"][..], &argv].concat()),
    )
    .unwrap();
    assert_eq!(Path::new(c.get_program()), box_bin);
    let mut want = os(&["run"]);
    want.extend(os(&argv));
    assert_eq!(c.get_args().collect::<Vec<_>>(), want);
    let names: Vec<&OsStr> = c.get_envs().map(|(k, _)| k).collect();
    assert_eq!(names.len(), 7);
    for k in HANDOFF_VARS {
        assert!(names.contains(&OsStr::new(k)), "{k}");
    }
    let engine = c
        .get_envs()
        .find(|(k, _)| *k == "PROPEL_ENGINE")
        .unwrap()
        .1
        .unwrap();
    assert_eq!(Path::new(engine), t.root().engine_exe("0.2.0", &t.platform));
    // Bare `propel run` is `propel-box run`.
    let c = prepare(&t.ctx(), &global(), &Ok(s), &os(&["run"])).unwrap();
    assert_eq!(c.get_args().collect::<Vec<_>>(), ["run"]);

    // In-process: global flags before `run` are propel's (handed off), flags after it box's.
    let o = t.run(&["--quiet", "-vv", "run", "--json", "--help", "--", "--foo"]);
    assert!(o.err.contains(crate::testkit::EXEC_RECORDED), "{}", o.err);
    let h = t.handoffs();
    assert_eq!(h.len(), 1);
    assert_eq!(h[0].program, box_bin);
    assert_eq!(h[0].args, os(&["run", "--json", "--help", "--", "--foo"]));
    let env = |k: &str| h[0].env.iter().find(|(n, _)| n == k).unwrap().1.clone();
    assert_eq!(env("PROPEL_QUIET"), Some("1".into()));
    assert_eq!(env("PROPEL_VERBOSE"), Some("2".into()));
    assert_eq!(env("PROPEL_JSON"), None, "`--json` after `run` is box's");
    // `propel help run` is box run's own help.
    t.run(&["help", "run"]);
    assert_eq!(t.handoffs()[1].args, os(&["run", "--help"]));
    t.run(&["run", "--help"]);
    assert_eq!(t.handoffs()[2].args, os(&["run", "--help"]));
}

/// `propel run` finds `box` as `propel box` does: the override, the installed module, PATH.
#[test]
fn run_resolves_box_like_any_module() {
    let mut t = TestEnv::new();
    let none = installed(None, &[]);
    let on_path = t.fake_tool("propel-box");
    let c = prepare(&t.ctx(), &global(), &Ok(none.clone()), &os(&["run", "x"])).unwrap();
    assert_eq!(c.get_program(), on_path.as_os_str());
    assert_eq!(c.get_args().collect::<Vec<_>>(), ["run", "x"]);
    let mut s = installed(None, &[]);
    t.installed_module(&mut s, "box", "0.1.0", "0.2.0");
    let c = prepare(&t.ctx(), &global(), &Ok(s.clone()), &os(&["run"])).unwrap();
    assert!(c.get_program().to_string_lossy().contains("modules"));
    let dev_build = t.dir.path().join("build/propel-box");
    write_exe(&dev_build, "");
    t.env.set("PROPEL_MODULE_BOX", &dev_build);
    let c = prepare(&t.ctx(), &global(), &Ok(s.clone()), &os(&["run"])).unwrap();
    assert_eq!(c.get_program(), dev_build.as_os_str());
    // A broken override is an error, not a fallback.
    t.env.set("PROPEL_MODULE_BOX", t.dir.path().join("missing"));
    let e = prepare(&t.ctx(), &global(), &Ok(s.clone()), &os(&["run"])).unwrap_err();
    assert_eq!(e.code, "env_unsupported");
    assert!(e.message.contains("PROPEL_MODULE_BOX="), "{}", e.message);
    // Installed, but its program is gone.
    t.env.remove("PROPEL_MODULE_BOX");
    std::fs::remove_dir_all(t.root().module_dir("box")).unwrap();
    let e = prepare(&t.ctx(), &global(), &Ok(s), &os(&["run"])).unwrap_err();
    assert_eq!(e.code, "not_found");
    assert!(e.hint.unwrap().contains("propel install box"));
}

#[test]
fn run_without_box() {
    let mut t = TestEnv::new();
    // `run` is reserved: no module or override of that name is ever run for it.
    t.fake_tool("propel-run");
    let fake = t.dir.path().join("run-mod");
    write_exe(&fake, "");
    t.env.set("PROPEL_MODULE_RUN", &fake);
    let e = prepare(&t.ctx(), &global(), &Ok(installed(None, &[])), &os(&["run", "x"])).unwrap_err();
    assert_eq!(e.code, "invalid_argument");
    assert_eq!(e.message, "`propel run` requires the `box` module");
    assert_eq!(e.hint.as_deref(), Some("Run 'propel install box' to install it"));
    assert!(module_overrides(&t.ctx().env).is_empty());
    let o = t.run(&["run", "--help"]);
    assert_eq!(o.code, 14, "{o:?}");
    assert!(
        o.err.contains("`propel run` requires the `box` module"),
        "{}",
        o.err
    );
    assert!(
        o.err.contains("Run 'propel install box' to install it"),
        "{}",
        o.err
    );
    assert!(t.handoffs().is_empty());
    let o = t.run(&["--json", "run"]);
    assert_eq!(o.err_json()["error"]["code"], "invalid_argument");
    // A typo suggests it.
    let o = t.run(&["runn"]);
    assert!(o.err.contains("did you mean `propel run`?"), "{}", o.err);
}

/// `propel box ...` is the box module: dispatched when there, else the install hint.
#[test]
fn box_is_a_first_party_module() {
    let t = TestEnv::new();
    let o = t.run(&["box", "ls"]);
    assert_eq!(o.code, 14, "{o:?}");
    assert!(o.err.contains("`propel box` is not installed"), "{}", o.err);
    assert!(
        o.err.contains("Run 'propel install box' to install it"),
        "{}",
        o.err
    );
    let mut s = installed(None, &[]);
    t.installed_module(&mut s, "box", "0.1.0", "0.2.0");
    t.save_state(&s);
    t.run(&["-q", "box", "prune", "--all", "--json"]);
    let h = t.handoffs();
    assert_eq!(h[0].args, os(&["prune", "--all", "--json"]));
    assert!(h[0].env.contains(&("PROPEL_QUIET".into(), Some("1".into()))));
    let o = t.run(&["boxx"]);
    assert!(o.err.contains("did you mean `propel box`?"), "{}", o.err);
}
