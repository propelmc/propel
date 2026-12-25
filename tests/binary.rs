//! The built `propel` binary, end to end: the real machine context (`PROPEL_FAKE_*` hooks of a
//! debug build), real processes, `exec` into modules and the exit codes a shell sees.

mod common;

#[cfg(unix)]
use common::publish_script_engine;
use common::{propel, run};
use propel::testkit::TestEnv;
#[cfg(unix)]
use propel::testkit::write_exe;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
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
    assert_eq!(code, 14, "{err}");
    let (code, _, err) = run(&mut propel(&t), &["--json", "devv"]);
    assert_eq!(code, 14);
    let v: serde_json::Value = serde_json::from_str(err.trim()).unwrap();
    assert_eq!(v["error"]["code"], "invalid_argument");
}

#[test]
fn bad_hooks_are_reported() {
    let t = TestEnv::new();
    let (code, _, err) = run(propel(&t).env("PROPEL_FAKE_OS", "plan9"), &["version", "--json"]);
    assert_eq!(code, 14);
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
        assert_eq!(code, 14, "{args:?}: {out}{err}");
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
    // Global flags before it are handed off; inherited ones are never passed through.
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
    // The server is the exception: one the user exported is meant for every command.
    for (exported, vars) in [("http://h:2", 4), ("", 3)] {
        let (_, out, _) = run(propel(&t).env("PROPEL_HOST", exported), &["host"]);
        let named = out.contains("PROPEL_HOST=http://h:2\n");
        assert_eq!((named, out.lines().skip(1).count()), (vars == 4, vars), "{out}");
    }

    // `help <module>` is its own --help; a module that can't start is an error, not a crash.
    let (_, out, _) = run(&mut propel(&t), &["help", "host"]);
    assert!(out.starts_with("args: --help"), "{out}");
    std::fs::write(t.path_dir().join("propel-host"), "").unwrap();
    let mut p = std::fs::metadata(t.path_dir().join("propel-host"))
        .unwrap()
        .permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut p, 0o644);
    std::fs::set_permissions(t.path_dir().join("propel-host"), p).unwrap();
    // Not runnable, so not found: Propel Host has no release to install yet.
    let (code, _, err) = run(&mut propel(&t), &["host"]);
    assert_eq!(code, 14, "{err}");
    assert!(err.contains("Propel Host isn't available yet"), "{err}");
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
        err.contains("  Downloading assets\n"),
        "the engine's progress is shown: {err}"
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

/// `propel run <args...>` execs `propel-box run <args...>`: every argument as given (one per
/// line here), the handoff from the flags before `run`, the module's exit code.
#[cfg(unix)]
#[test]
fn run_is_box_run() {
    let t = TestEnv::new();
    let (code, _, err) = run(&mut propel(&t), &["run", "--eula"]);
    assert_eq!(code, 14, "{err}");
    assert!(err.contains("`propel run` requires the `box` module"), "{err}");
    assert!(err.contains("Run 'propel install box' to install it"), "{err}");
    let (code, _, err) = run(&mut propel(&t), &["box", "ls"]);
    assert_eq!(code, 14, "{err}");
    assert!(err.contains("`propel box` is not installed"), "{err}");
    assert!(err.contains("Run 'propel install box' to install it"), "{err}");

    path_script(
        &t,
        "propel-box",
        "for a in \"$@\"; do echo \"arg: $a\"; done; env | grep '^PROPEL_' | grep -v FAKE | sort; exit 9",
    );
    let (code, out, err) = run(
        &mut propel(&t),
        &[
            "--quiet",
            "-v",
            "run",
            "paper@1.21.4#123",
            "--eula",
            "--json",
            "--exec",
            "say hi",
            "--expect",
            "^hi$",
            "--",
            "--foo",
            "",
        ],
    );
    assert_eq!(code, 9, "{err}");
    let args: Vec<&str> = out.lines().filter_map(|l| l.strip_prefix("arg: ")).collect();
    assert_eq!(
        args,
        [
            "run",
            "paper@1.21.4#123",
            "--eula",
            "--json",
            "--exec",
            "say hi",
            "--expect",
            "^hi$",
            "--",
            "--foo",
            ""
        ],
        "{out}"
    );
    for v in ["PROPEL_QUIET=1", "PROPEL_VERBOSE=1"] {
        assert!(out.lines().any(|l| l == v), "{v}: {out}");
    }
    assert!(!out.contains("PROPEL_JSON"), "--json after `run` is box's: {out}");

    // --help is box run's, not propel's; so is `propel help run`.
    for argv in [&["run", "--help"][..], &["help", "run"]] {
        let (_, out, _) = run(&mut propel(&t), argv);
        assert!(out.starts_with("arg: run\narg: --help\n"), "{argv:?}: {out}");
    }

    // A developer's build wins over PATH.
    let marker = t.dir.path().join("dev-box");
    write_exe(&marker, "#!/bin/sh\necho \"dev build: $*\"\n");
    let (code, out, _) = run(
        propel(&t).env("PROPEL_MODULE_BOX", &marker),
        &["run", "-q", "--", "sh", "-c", "exit 3"],
    );
    assert_eq!(code, 0);
    assert_eq!(out, "dev build: run -q -- sh -c exit 3\n");
}

/// `propel install box`, then `propel run` and `propel box` run the installed module.
#[cfg(unix)]
#[test]
fn installs_box_and_runs_it() {
    let t = TestEnv::new();
    publish_script_engine(&t, "0.2.0");
    t.publish_module("box", "0.1.0", 1, "0.2.0", true);
    let mac = |c: &mut Command| {
        c.env("PROPEL_FAKE_OS", "macos")
            .env("PROPEL_FAKE_ARCH", "aarch64");
    };
    let mut c = propel(&t);
    mac(&mut c);
    let (code, out, err) = run(&mut c, &["install", "box"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("Propel Box 0.1.0 installed"), "{out}");
    for (argv, want) in [
        (
            &["run", "--eula", "--", "--foo"][..],
            "box 0.1.0 run --eula -- --foo\n",
        ),
        (&["box", "ls", "--json"], "box 0.1.0 ls --json\n"),
    ] {
        let mut c = propel(&t);
        mac(&mut c);
        let (code, out, err) = run(&mut c, argv);
        assert_eq!((code, out.as_str()), (0, want), "{argv:?}: {err}");
    }
    let mut c = propel(&t);
    mac(&mut c);
    let (_, out, _) = run(&mut c, &["--help"]);
    assert!(out.contains("  box  ") && out.contains("  run  "), "{out}");
}

#[test]
fn downloads_fail_cleanly() {
    let t = TestEnv::new();
    // A port nothing listens on: bound, then let go.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    drop(l);
    let (code, _, err) = run(
        propel(&t).env("PROPEL_FAKE_RELEASES", &url),
        &["install", "dev", "--yes", "--json"],
    );
    assert_eq!(code, 11, "{err}");
    // `--json` progress lines come first; the error body is the last line.
    assert!(err.starts_with("  Looking up Propel Dev…\n"), "{err}");
    let last = err.trim().lines().last().unwrap();
    let v: serde_json::Value = serde_json::from_str(last).unwrap();
    assert_eq!(v["error"]["code"], "download_failed");
    let msg = v["error"]["message"].as_str().unwrap();
    assert!(msg.contains(&url), "{msg}");
    // Not "404": the port may contain it.
    assert!(
        !msg.contains("HTTP 404"),
        "a connection error, not an answer: {msg}"
    );
    assert!(!Path::new(&t.root().installed_json()).exists());

    // The same from a release server that answers 404.
    let t = TestEnv::new();
    let (code, _, err) = run(&mut propel(&t), &["install", "dev", "--yes", "--json"]);
    assert_eq!(code, 11, "{err}");
    assert!(err.contains("HTTP 404"), "{err}");
}

/// `propel update cli` end to end, against the release scripts' cli.json (tests/common), from a
/// shell without `PROPEL_HOME`: `propel` finds its home from where it is (`<root>/bin` with
/// `propel` and `ppl`). On Windows the running `propel.exe` is renamed aside, the new one takes
/// its name, and the next run removes the `.old` files.
#[test]
fn self_update_replaces_the_running_binary() {
    let t = TestEnv::new();
    let me = std::fs::read(env!("CARGO_BIN_EXE_propel")).unwrap();
    let bin = t.root().bin();
    let names = if cfg!(windows) {
        ["propel.exe", "ppl.exe"]
    } else {
        ["propel", "ppl"]
    };
    for n in names {
        propel::testkit::write_exe(&bin.join(n), "");
        std::fs::write(bin.join(n), &me).unwrap();
    }
    common::publish_propel(&t, "0.2.0", &me);
    let exe = bin.join(names[0]);
    let mut c = Command::new(&exe);
    common::clean_env(&t, &mut c);
    let (code, out, err) = run(
        c.env("PROPEL_FAKE_VERSION", "0.0.1").env_remove("PROPEL_HOME"),
        &["update", "cli", "--yes", "--json"],
    );
    assert_eq!(code, 0, "{out}{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["cli"]["version"], "0.2.0", "{out}");
    assert_eq!(v["cli"]["changed"], true, "{out}");
    assert_eq!(std::fs::read(&exe).unwrap(), me);
    if cfg!(windows) {
        assert!(bin.join("propel.exe.old").is_file());
        assert!(bin.join("ppl.exe.old").is_file());
    }

    let mut c = Command::new(&exe);
    common::clean_env(&t, &mut c);
    let (code, _, err) = run(c.env_remove("PROPEL_HOME"), &["--version"]);
    assert_eq!(code, 0, "{err}");
    for n in names {
        assert!(!bin.join(format!("{n}.old")).exists(), "{n}.old");
    }
}

#[cfg(windows)]
#[test]
fn windows_runs_box_for_run() {
    let t = TestEnv::new();
    let p = t.path_dir().join("propel-box.cmd");
    std::fs::write(&p, "@echo off\r\necho box %*\r\nexit /b 4\r\n").unwrap();
    let (code, out, err) = run(&mut propel(&t), &["run", "--eula", "a"]);
    assert_eq!(code, 4, "{err}");
    assert_eq!(out.trim(), "box run --eula a");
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

/// `propel runtime logs ARGS` with `tail` as this script, once it has printed "a line".
#[cfg(unix)]
fn showing_logs(t: &TestEnv, tail: &str, args: &[&str]) -> (std::process::Child, impl std::io::BufRead) {
    use std::io::BufRead;
    use std::os::unix::process::CommandExt;
    path_script(t, "tail", tail);
    std::fs::write(t.dir.path().join("propel-serve.log"), "").unwrap();
    let mut c = propel(t);
    c.arg("--host")
        .arg(format!("unix:{}/propel.sock", t.dir.path().display()))
        .args(["runtime", "logs"])
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .process_group(0);
    let mut child = c.spawn().unwrap();
    let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    assert_eq!(line, "a line\n");
    (child, out)
}

/// Ctrl-C is how following a log ends, not a failure.
#[cfg(unix)]
#[test]
fn a_followed_log_ends_well_with_ctrl_c() {
    let t = TestEnv::new();
    let (mut child, _out) = showing_logs(&t, "echo a line\nexec sleep 60", &["-f"]);
    let group = libc::pid_t::try_from(child.id()).unwrap();
    // SAFETY: the group is the child's own, which hasn't been waited for.
    unsafe { libc::kill(-group, libc::SIGINT) };
    assert_eq!(child.wait().unwrap().code(), Some(0));
}

/// SIGTERM reaches only `propel`, as when an agent ends its command. What shows the log goes with it.
#[cfg(unix)]
#[test]
fn a_followed_log_leaves_nothing_behind() {
    use std::io::Read;
    use std::os::unix::process::ExitStatusExt;
    let t = TestEnv::new();
    let (mut child, mut out) = showing_logs(&t, "echo a line\nexec sleep 60", &["-f"]);
    let started = std::time::Instant::now();
    // SAFETY: the child hasn't been waited for.
    unsafe { libc::kill(libc::pid_t::try_from(child.id()).unwrap(), libc::SIGTERM) };
    assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGTERM));
    // The end of its output, which `sleep` would hold open.
    out.read_to_end(&mut Vec::new()).unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
}

/// `propel runtime logs | head -n 1`
#[cfg(unix)]
#[test]
fn a_log_whose_reader_has_seen_enough_ends_well() {
    for args in [&[][..], &["-f"]] {
        let t = TestEnv::new();
        let (child, out) = showing_logs(&t, "while echo a line; do :; done", args);
        drop(out);
        let o = child.wait_with_output().unwrap();
        assert_eq!(o.status.code(), Some(0));
        assert_eq!(String::from_utf8_lossy(&o.stderr), "");
    }
}
