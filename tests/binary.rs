//! The built `propel` binary, end to end: the real machine context (`PROPEL_FAKE_*` hooks of a
//! debug build), real processes, `exec` into modules and the exit codes a shell sees.

mod common;

#[cfg(unix)]
use common::publish_script_engine;
use common::{propel, run};
#[cfg(unix)]
use propel::testkit::write_exe;
use propel::testkit::{Server, TestEnv};
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
#[cfg(unix)]
use std::process::Command;

#[test]
fn overview_help_and_version() {
    let t = TestEnv::new();
    let (code, out, _) = run(&mut propel(&t), &[]);
    assert_eq!(code, 0);
    assert!(
        out.contains("No modules installed yet. Run 'propel install dev' to get started."),
        "{out}"
    );
    assert!(out.contains("install"), "{out}");
    let (code, out, _) = run(&mut propel(&t), &["--version"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("propel "), "{out}");
    let (code, _, err) = run(&mut propel(&t), &["install"]);
    assert_eq!(code, 2, "{err}");
    let (code, _, err) = run(&mut propel(&t), &["--json", "devv"]);
    assert_eq!(code, 2);
    let v: serde_json::Value = serde_json::from_str(err.trim()).unwrap();
    assert_eq!(v["error"]["code"], "invalid_argument");
}

#[test]
fn bad_hooks_are_reported() {
    let t = TestEnv::new();
    let (code, _, err) = run(propel(&t).env("PROPEL_FAKE_OS", "plan9"), &["version", "--json"]);
    assert_eq!(code, 2);
    assert!(err.contains("PROPEL_FAKE_OS=plan9"), "{err}");
}

/// A shell script, or on Windows a batch file, named `name` in the `PATH` directory.
#[cfg(unix)]
fn path_script(t: &TestEnv, name: &str, body: &str) -> PathBuf {
    let p = t.path_dir().join(name);
    write_exe(&p, &format!("#!/bin/sh\n{body}\n"));
    p
}

#[cfg(unix)]
#[test]
fn engine_is_never_dispatched() {
    let t = TestEnv::new();
    let marker = t.dir.path().join("ran");
    let body = format!("touch {}", marker.display());
    path_script(&t, "propel-engine", &body);
    write_exe(
        &t.root().path().join("engine/propel-engine"),
        &format!("#!/bin/sh\n{body}\n"),
    );
    write_exe(
        &t.root().engine_exe("0.2.0", &t.platform),
        &format!("#!/bin/sh\n{body}\n"),
    );
    for args in [
        &["engine"][..],
        &["engine", "setup"],
        &["engine", "--help"],
        &["help", "engine"],
    ] {
        let (code, out, err) = run(propel(&t).env("PROPEL_MODULE_ENGINE", &marker), args);
        assert_eq!(code, 2, "{args:?}: {out}{err}");
        assert!(
            err.contains("unrecognized subcommand 'engine'"),
            "{args:?}: {err}"
        );
        assert!(!err.contains("propel-engine"), "{err}");
        assert!(!marker.exists(), "{args:?} ran the engine");
    }
}

#[cfg(unix)]
#[test]
fn modules_get_the_handoff_and_their_exit_code() {
    let t = TestEnv::new();
    path_script(
        &t,
        "propel-host",
        "echo \"args: $*\"; env | grep '^PROPEL_' | grep -v FAKE | sort; exit 7",
    );
    let engine = path_script(&t, "propel-engine", "exit 0");
    let (code, out, err) = run(&mut propel(&t), &["host", "-v", "--json", "a b"]);
    assert_eq!(code, 7, "{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "args: -v --json a b");
    let vars: Vec<&str> = lines[1..].iter().map(|l| l.split('=').next().unwrap()).collect();
    assert_eq!(
        vars,
        ["PROPEL_BIN", "PROPEL_ENGINE", "PROPEL_HOME"],
        "flags after the module's name are its own: {out}"
    );
    assert!(
        out.contains(&format!("PROPEL_ENGINE={}", engine.display())),
        "{out}"
    );
    // Global flags before it are handed off; inherited values are never passed through.
    let (_, out, _) = run(
        propel(&t).env("PROPEL_JSON", "1").env("PROPEL_HOST", "stale"),
        &["--host", "http://h:1", "-q", "-vv", "host"],
    );
    let vars: Vec<&str> = out.lines().skip(1).collect();
    assert_eq!(vars.len(), 6, "{out}");
    for v in ["PROPEL_HOST=http://h:1", "PROPEL_QUIET=1", "PROPEL_VERBOSE=2"] {
        assert!(vars.contains(&v), "{v}: {out}");
    }
    assert!(!out.contains("PROPEL_JSON"), "{out}");

    // `help <module>` is its own --help; a module that can't start is an error, not a crash.
    let (_, out, _) = run(&mut propel(&t), &["help", "host"]);
    assert!(out.starts_with("args: --help"), "{out}");
    std::fs::write(t.path_dir().join("propel-host"), "").unwrap();
    let mut p = std::fs::metadata(t.path_dir().join("propel-host"))
        .unwrap()
        .permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut p, 0o644);
    std::fs::set_permissions(t.path_dir().join("propel-host"), p).unwrap();
    let (code, _, err) = run(&mut propel(&t), &["host"]);
    assert_eq!(code, 2, "{err}");
}

#[cfg(unix)]
#[test]
fn installs_and_runs_a_module() {
    let t = TestEnv::new();
    publish_script_engine(&t, "0.2.0");
    t.publish_module("dev", "0.1.0", 1, "0.2.0", true);
    let mac = |c: &mut Command| {
        c.env("PROPEL_FAKE_OS", "macos")
            .env("PROPEL_FAKE_ARCH", "aarch64");
    };
    let mut c = propel(&t);
    mac(&mut c);
    let (code, out, err) = run(&mut c, &["install", "dev"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("Propel Dev 0.1.0 installed"), "{out}");
    assert!(
        out.contains("  Downloading assets\n"),
        "the engine's progress is shown: {out}"
    );

    let mut c = propel(&t);
    mac(&mut c);
    let (code, out, _) = run(&mut c, &["dev", "x", "--flag"]);
    assert_eq!(code, 0);
    assert_eq!(out, "dev 0.1.0 x --flag\n");

    let mut c = propel(&t);
    mac(&mut c);
    let (code, out, _) = run(&mut c, &[]);
    assert_eq!(code, 0);
    assert!(out.contains("dev"), "the overview lists installed modules: {out}");
    assert!(out.contains("The dev module"), "{out}");

    let mut c = propel(&t);
    mac(&mut c);
    let (code, out, err) = run(&mut c, &["doctor", "--json"]);
    assert_eq!(code, 0, "{out}{err}");

    let mut c = propel(&t);
    mac(&mut c);
    let (code, out, _) = run(&mut c, &["version", "--json"]);
    assert_eq!(code, 0);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["engine"]["version"], "0.2.0");
}

#[test]
fn downloads_fail_cleanly() {
    let t = TestEnv::new();
    let dead = Server::start();
    let url = dead.url("");
    drop(dead);
    let (code, _, err) = run(
        propel(&t).env("PROPEL_FAKE_RELEASES", &url),
        &["install", "dev", "--yes", "--json"],
    );
    assert_eq!(code, 10, "{err}");
    let v: serde_json::Value = serde_json::from_str(err.trim()).unwrap();
    assert_eq!(v["error"]["code"], "download_failed");
    assert!(!Path::new(&t.root().installed_json()).exists());
}

#[cfg(windows)]
#[test]
fn windows_runs_cmd_modules() {
    let t = TestEnv::new();
    let p = t.path_dir().join("propel-host.cmd");
    std::fs::write(&p, "@echo off\r\necho host %*\r\nexit /b 3\r\n").unwrap();
    let (code, out, err) = run(&mut propel(&t), &["host", "a"]);
    assert_eq!(code, 3, "{err}");
    assert_eq!(out.trim(), "host a");
}
