use super::*;
use crate::testkit::{TestEnv, engine_args, is_sudo, three_servers};
use serde_json::json;

/// Linux with the service set up, and the tools the commands use there.
fn with_service() -> TestEnv {
    let mut t = TestEnv::new();
    t.interactive = true;
    let (servers, snapshots) = three_servers();
    t.awake(servers, snapshots);
    let unit = t.sysroot().join(UNIT_FILE.trim_start_matches('/'));
    std::fs::create_dir_all(unit.parent().unwrap()).unwrap();
    std::fs::write(unit, "").unwrap();
    for tool in ["journalctl", "systemctl", "sudo", "tail"] {
        t.fake_tool(tool);
    }
    t.runner.on(
        |c| {
            ["journalctl", "systemctl", "sudo", "tail"]
                .iter()
                .any(|n| c.program.ends_with(n))
        },
        |_| Output::ok("a line\n"),
    );
    t
}

/// The command lines run, without directories, but for what the runtime was asked.
fn ran(t: &TestEnv) -> Vec<String> {
    let line = |c: &Cmd| {
        let dir = format!("{}{}", t.path_dir().display(), std::path::MAIN_SEPARATOR);
        c.display().replace(&dir, "")
    };
    let calls = t.runner.calls();
    calls
        .iter()
        .filter(|c| !c.program.ends_with("propel-engine"))
        .map(line)
        .collect()
}

#[test]
fn the_services_log() {
    let t = with_service();
    let probe = "journalctl -q -u propel.service -n 1 -o cat";
    let o = t.run(&["runtime", "logs"]);
    assert_eq!((o.code, o.err.as_str()), (0, ""));
    assert_eq!(
        ran(&t),
        [probe, "journalctl -q -u propel.service --no-pager -n 200"]
    );
    assert!(t.runner.calls()[1].inherit);
    t.run(&[
        "--host",
        "unix:/run/propel/propel.sock",
        "runtime",
        "logs",
        "-f",
        "--tail",
        "5",
    ]);
    assert_eq!(ran(&t)[3], "journalctl -q -u propel.service --no-pager -n 5 -f");

    // Without the right to read it.
    let t = with_service();
    t.runner
        .on(|c| c.program.ends_with("journalctl"), |_| Output::ok(""));
    assert_eq!(t.run(&["runtime", "logs"]).code, 0);
    assert_eq!(ran(&t)[1], "sudo -v");
    assert_eq!(
        ran(&t)[2],
        "sudo -- journalctl -q -u propel.service --no-pager -n 200"
    );
    let mut t = with_service();
    t.euid = Some(0);
    t.run(&["runtime", "logs"]);
    assert_eq!(ran(&t), ["journalctl -q -u propel.service --no-pager -n 200"]);
}

#[test]
fn the_log_beside_a_socket() {
    let t = with_service();
    let sock = format!("unix:{}/propel.sock", t.dir.path().display());
    let o = t.run(&["--host", &sock, "runtime", "logs"]);
    assert_eq!(o.code, 14);
    assert!(o.err.contains("There is no log at"), "{}", o.err);
    let log = t.dir.path().join("propel-serve.log");
    std::fs::write(&log, "x").unwrap();
    assert_eq!(t.run(&["--host", &sock, "runtime", "logs", "-f"]).code, 0);
    assert_eq!(ran(&t), [format!("tail -n 200 -F {}", log.display())]);
    t.runner
        .on(|c| c.program.ends_with("tail"), |_| Output::failed(1, ""));
    let o = t.run(&["--host", &sock, "runtime", "logs"]);
    assert_eq!(o.code, 1);
    assert!(o.err.contains("log can't be read"), "{}", o.err);

    // The tests of Linux and the Mac run on Windows too, where a path gets a backslash.
    let slashes = |s: &str| s.replace('\\', "/");
    // Linux without the service: beside the same socket.
    let o = TestEnv::new().run(&["runtime", "logs"]);
    assert!(
        slashes(&o.err).contains("no log at /run/propel/propel-serve.log"),
        "{}",
        o.err
    );
    // A Mac's own socket is in Propel's home.
    let t = TestEnv::new().with_os(Os::Macos);
    let o = t.run(&["runtime", "logs"]);
    let at = t.root().path().join("run/propel-serve.log");
    let at = slashes(&at.display().to_string());
    assert!(slashes(&o.err).contains(&at), "{}", o.err);
}

#[test]
fn windows_keeps_both_in_wsl() {
    let t = TestEnv::new().with_os(Os::Windows);
    for args in [&["runtime", "logs"][..], &["runtime", "stop", "--force"]] {
        assert!([0, 13].contains(&t.run(args).code), "nothing is installed");
    }
    assert!(t.runner.calls().is_empty());
    let (servers, snapshots) = three_servers();
    t.awake(servers, snapshots);
    t.runner.on_engine("vm", |_| Output::ok("{}"));
    assert_eq!(t.run(&["runtime", "logs"]).code, 0);
    assert_eq!(t.run(&["runtime", "stop", "--force"]).code, 0);
    let calls = t.runner.calls();
    let vm: Vec<_> = calls
        .iter()
        .map(|c| engine_args(c).join(" "))
        .filter(|c| c.starts_with("vm"))
        .collect();
    assert_eq!(
        vm,
        [
            "vm shell -- journalctl -q -u propel.service --no-pager -n 200",
            "vm stop --force --json",
        ]
    );
}

#[test]
fn a_runtime_elsewhere_is_out_of_reach() {
    let t = with_service();
    for args in [["runtime", "logs"], ["runtime", "stop"]] {
        let o = t.run(&[&["--host", "http://h:1"][..], &args].concat());
        assert_eq!(o.code, 13);
        assert!(o.err.contains("not for http://h:1"), "{}", o.err);
    }
    // Lines aren't an object.
    let o = t.run(&["runtime", "logs", "--json"]);
    assert_eq!((o.code, o.out.as_str()), (14, ""));
    assert!(t.runner.calls().is_empty());
}

#[test]
fn stop_names_what_ends_with_it_and_asks() {
    let t = with_service();
    t.prompt.answer(Some(false));
    assert_eq!(t.run(&["runtime", "stop"]).code, 130);
    assert_eq!(
        t.prompt.asked(),
        [
            "Stop the Propel runtime, and with it its servers (lab, dev-0123456789ab, nightly)? What changed in the world of dev-0123456789ab since the last reload is lost."
        ]
    );
    assert!(ran(&t).is_empty());
    t.prompt.answer(Some(true));
    let o = t.run(&["runtime", "stop"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.out.contains("✓  Stopped the Propel runtime"), "{}", o.out);
    assert!(o.err.contains("starts again when it is needed"), "{}", o.err);
    assert_eq!(ran(&t), ["sudo -v", "sudo -- systemctl stop propel.service"]);

    let v = t.run(&["runtime", "stop", "--force", "--json"]).json();
    assert_eq!(v["stopped"], true);
    assert_eq!(v["servers"][2], "nightly");
    assert_eq!(t.prompt.asked().len(), 2);

    let mut t = with_service();
    t.interactive = false;
    let o = t.run(&["runtime", "stop"]);
    assert_eq!(o.code, 14);
    assert!(o.err.contains("Run it again with --force"), "{}", o.err);
    assert!(ran(&t).is_empty());
}

#[test]
fn stop_names_the_sessions_that_lose_their_server() {
    let working = || json!({ "working": true });
    let t = with_service();
    let (shop, _a) = t.session("shop", "dev-0123456789ab-shop", working());
    // This one has no server here, and loses none.
    let (web, _b) = t.session("web", "dev-ba9876543210-web", working());
    let runs = format!("'propel dev' still runs in {}", shop.display());
    t.prompt.answer(Some(false));
    assert_eq!(t.run(&["runtime", "stop"]).code, 130);
    let asked = format!("is lost. {runs}: 'propel dev stop' there saves its world first.");
    assert!(t.prompt.asked()[0].ends_with(&asked), "{:?}", t.prompt.asked());
    let o = t.run(&["runtime", "stop", "--force"]);
    assert_eq!(o.code, 0, "{o:?}");
    let warning = format!("⚠  {runs}. What changed in its world since the last reload is lost\n");
    assert!(o.err.contains(&warning), "{}", o.err);

    // With what isn't known: all.
    t.hanging();
    t.prompt.answer(Some(false));
    t.run(&["runtime", "stop"]);
    let asked = t.prompt.asked().pop().unwrap();
    assert!(
        asked.contains("It doesn't answer. 'propel dev' still runs in "),
        "{asked}"
    );
    assert!(
        asked.contains(&format!("{}: 'propel dev stop'", web.display())),
        "{asked}"
    );
}

#[test]
fn stop_of_one_without_servers_asks_nothing() {
    let mut t = with_service();
    t.euid = Some(0);
    t.runner.on_engine("ls", |_| Output::ok("[]"));
    assert_eq!(t.run(&["runtime", "stop"]).code, 0);
    assert_eq!(ran(&t), ["systemctl stop propel.service"]);
    t.runner.on(
        |c| c.program.ends_with("systemctl"),
        |_| Output::failed(1, "Job failed\n"),
    );
    let o = t.run(&["runtime", "stop"]);
    assert_eq!(o.code, 1);
    assert!(o.err.contains("didn't stop\n  Job failed"), "{}", o.err);
}

#[test]
fn stop_of_one_that_hangs_says_what_is_not_known() {
    let t = with_service();
    t.hanging();
    t.prompt.answer(Some(true));
    assert_eq!(t.run(&["runtime", "stop"]).code, 0);
    let o = t.run(&["runtime", "stop", "--force", "--json"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.json()["servers"].is_null());
    assert!(
        t.prompt.asked()[0].contains("It doesn't answer"),
        "{:?}",
        t.prompt.asked()
    );
    assert!(is_sudo(t.runner.calls().last().unwrap()));

    // Another reason isn't called that.
    let t = with_service();
    t.runner.on_engine("ls", |_| {
        Output::failed(
            1,
            r#"{"error":{"code":"internal","message":"a record is unreadable"}}"#,
        )
    });
    t.prompt.answer(Some(false));
    assert_eq!(t.run(&["runtime", "stop"]).code, 130);
    assert_eq!(
        t.prompt.asked(),
        ["Stop the Propel runtime? The servers that would end with it aren't known: a record is unreadable"]
    );
}

#[test]
fn nothing_to_stop() {
    let t = with_service();
    t.asleep();
    let o = t.run(&["runtime", "stop"]);
    assert_eq!(o.code, 0);
    assert!(o.out.contains("The Propel runtime isn't running"), "{}", o.out);
    assert_eq!(t.run(&["runtime", "stop", "--json"]).json()["stopped"], false);
    let t = TestEnv::new();
    let o = t.run(&["runtime", "stop"]);
    assert!(o.out.contains("isn't installed"), "{}", o.out);
    // The tools of a service, but not those.
    let t = with_service();
    std::fs::remove_file(t.path_dir().join("sudo")).unwrap();
    assert_eq!(t.run(&["runtime", "stop", "--force"]).code, 13);
    std::fs::remove_file(t.path_dir().join("journalctl")).unwrap();
    let o = t.run(&["runtime", "logs"]);
    assert!(o.err.contains("journalctl isn't installed"), "{}", o.err);
}

/// Not a test: the process that [`the_listener_ends`] ends, this program run again.
#[cfg(unix)]
#[test]
fn listens() {
    use std::os::unix::process::CommandExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    let Ok(socket) = std::env::var("TEST_LISTEN") else {
        return;
    };
    let on_term = std::env::var("TEST_ON_TERM").unwrap();
    static ASKED: AtomicBool = AtomicBool::new(false);
    if on_term != "end" {
        extern "C" fn notes_it(_: libc::c_int) {
            ASKED.store(true, Ordering::Relaxed);
        }
        extern "C" fn saves_first(_: libc::c_int) {
            // SAFETY: both may be called in a handler.
            unsafe {
                libc::sleep(1);
                libc::_exit(7);
            }
        }
        let slow = saves_first as extern "C" fn(libc::c_int) as libc::sighandler_t;
        let note = notes_it as extern "C" fn(libc::c_int) as libc::sighandler_t;
        let handler = match on_term.as_str() {
            "save" => slow,
            "become" => note,
            _ => libc::SIG_IGN,
        };
        // SAFETY: nothing else handles signals here.
        unsafe { libc::signal(libc::SIGTERM, handler) };
    }
    let _l = std::os::unix::net::UnixListener::bind(socket).unwrap();
    for _ in 0..6000 {
        std::thread::sleep(Duration::from_millis(10));
        if ASKED.load(Ordering::Relaxed) {
            let e = std::process::Command::new("sleep").arg("60").exec();
            panic!("{e}");
        }
    }
}

/// This program as `name`, listening on `socket`. What it does on SIGTERM: `end`, `save` for a second first
/// and exit with 7, `become` another program, or `nothing`.
#[cfg(unix)]
fn listening(t: &TestEnv, name: &str, socket: &Path, on_term: &str) -> std::process::Child {
    let program = t.dir.path().join(name);
    if !program.exists() {
        std::fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
    }
    let _ = std::fs::remove_file(socket);
    let mut c = std::process::Command::new(program);
    c.args(["--exact", "commands::runtime::tests::listens"])
        .env("TEST_LISTEN", socket)
        .env("TEST_ON_TERM", on_term)
        .stdout(std::process::Stdio::null());
    let child = loop {
        match c.spawn() {
            // What another test starts just now has the copy open for writing until it runs.
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(Duration::from_millis(10));
            }
            r => break r.unwrap(),
        }
    };
    while std::os::unix::net::UnixStream::connect(socket).is_err() {
        std::thread::sleep(Duration::from_millis(10));
    }
    child
}

/// Its end, waited for at once: a zombie still counts as a process.
#[cfg(unix)]
fn reaped(mut child: std::process::Child) -> std::thread::JoinHandle<std::process::ExitStatus> {
    std::thread::spawn(move || child.wait().unwrap())
}

#[cfg(unix)]
#[test]
fn the_listener_ends() {
    use std::os::unix::process::ExitStatusExt;
    let t = with_service();
    let socket = t.dir.path().join("propel.sock");
    let host = format!("unix:{}", socket.display());
    let child = reaped(listening(&t, PROGRAM, &socket, "end"));
    let o = t.run(&["--host", &host, "runtime", "stop", "--force"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(child.join().unwrap().signal(), Some(libc::SIGTERM));
    // Nothing starts one there.
    assert!(!o.err.contains("when it is needed"), "{}", o.err);

    // One that doesn't answer may be busy saving worlds, and gets the same time for it.
    t.hanging();
    let child = reaped(listening(&t, PROGRAM, &socket, "save"));
    let o = t.run(&["--host", &host, "runtime", "stop", "--force"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(child.join().unwrap().code(), Some(7), "killed before it was done");
    assert!(PATIENCE >= Duration::from_secs(90), "what systemd gives it");

    let child = reaped(listening(&t, PROGRAM, &socket, "nothing"));
    end_listener(&socket, Duration::from_millis(100)).unwrap();
    assert_eq!(child.join().unwrap().signal(), Some(libc::SIGKILL));
    // Its socket is left, with nobody there.
    assert!(end_listener(&socket, Duration::ZERO).is_err());
}

/// By the time that it would be killed, its number may be another process's.
#[cfg(unix)]
#[test]
fn what_is_another_program_by_then_is_not_killed() {
    let t = with_service();
    let socket = t.dir.path().join("propel.sock");
    let mut child = listening(&t, PROGRAM, &socket, "become");
    end_listener(&socket, Duration::from_secs(2)).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert!(child.try_wait().unwrap().is_none(), "it was killed");
    child.kill().unwrap();
    child.wait().unwrap();
}

/// As after an update of the runtime while it runs.
#[cfg(unix)]
#[test]
fn one_whose_file_is_gone_ends_too() {
    use std::os::unix::process::ExitStatusExt;
    let t = with_service();
    let socket = t.dir.path().join("propel.sock");
    let child = reaped(listening(&t, PROGRAM, &socket, "end"));
    std::fs::remove_file(t.dir.path().join(PROGRAM)).unwrap();
    end_listener(&socket, PATIENCE).unwrap();
    assert_eq!(child.join().unwrap().signal(), Some(libc::SIGTERM));
}

/// An address that is wrong must not cost another program its life.
#[cfg(unix)]
#[test]
fn another_programs_socket_is_left_alone() {
    let t = with_service();
    t.hanging();
    let socket = t.dir.path().join("other.sock");
    let mut child = listening(&t, "database", &socket, "end");
    let host = format!("unix:{}", socket.display());
    let o = t.run(&["--host", &host, "runtime", "stop", "--force"]);
    assert_eq!((o.code, o.out.contains("Stopped")), (14, false), "{o:?}");
    let who = format!(
        "listens database (process {}), not the Propel runtime",
        child.id()
    );
    assert!(o.err.contains(&who), "{}", o.err);
    std::thread::sleep(Duration::from_millis(100));
    assert!(child.try_wait().unwrap().is_none(), "it was ended");
    child.kill().unwrap();
    child.wait().unwrap();
}
