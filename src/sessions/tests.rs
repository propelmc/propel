use super::*;
use crate::testkit::{Locked, TestEnv};
use serde_json::{Value, json};

const SHOP: &str = "dev-0123456789ab-shop";

fn servers(v: Value) -> Vec<Server> {
    serde_json::from_value(v).unwrap()
}

/// What the session says that says `record` of itself, with server `ins_2` in the runtime.
fn said(record: Value) -> (Session, Vec<Server>) {
    let t = TestEnv::new();
    let (project, _lock) = t.session("shop", SHOP, record);
    let found = find(&t.root());
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].project, project);
    let all = servers(json!([{ "id": "ins_2", "name": SHOP, "state": "ready" }]));
    (found.into_iter().next().unwrap(), all)
}

#[test]
fn what_a_session_says_of_itself() {
    let address = "127.0.0.1:25565";
    let failed = |code: &str, message: &str| {
        State::Failed(Problem {
            code: code.into(),
            message: message.into(),
        })
    };
    let broken = json!({ "code": "build_failed", "message": "The build failed", "lines": ["x"] });
    for (record, state, at) in [
        // With a key that nobody knows yet.
        (
            json!({ "working": false, "server": "ins_2", "address": address, "mood": {} }),
            State::Ready,
            Some(address),
        ),
        (json!({ "working": true }), State::Working(None), None),
        (
            json!({ "working": true, "doing": "Building", "server": "ins_2", "address": address }),
            State::Working(Some("Building")),
            Some(address),
        ),
        // The older server goes on.
        (
            json!({ "working": false, "server": "ins_2", "address": address, "problem": broken }),
            failed("build_failed", "The build failed"),
            Some(address),
        ),
        (
            json!({ "working": false, "start_problem": broken }),
            failed("build_failed", "The build failed"),
            None,
        ),
        (
            json!({ "working": false }),
            failed("plugin_failed", "The plugin is not running on any server"),
            None,
        ),
        // Not in this runtime.
        (
            json!({ "working": false, "server": "ins_7", "address": address }),
            State::Unknown,
            None,
        ),
    ] {
        let (s, all) = said(record.clone());
        assert_eq!((s.state(&all), s.address(&all)), (state, at), "{record}");
    }
    // One that is asleep takes nobody.
    let (s, _) = said(json!({ "working": false, "server": "ins_2", "address": address }));
    let all = servers(json!([{ "id": "ins_2", "name": SHOP, "state": "asleep" }]));
    assert_eq!((s.state(&all), s.address(&all)), (State::Ready, None));
}

/// Empty, as with a full disk, cut off, or of a version with other types: it runs, and that is all.
#[test]
fn a_record_that_says_nothing() {
    let t = TestEnv::new();
    let (project, _lock) = t.session("shop", SHOP, json!({ "working": true }));
    let record = project.join(".propel/session.json");
    let state = || {
        let found = find(&t.root());
        assert_eq!(found.len(), 1);
        format!("{:?}", found[0].state(&[]))
    };
    assert_eq!(state(), "Working(None)");
    for text in ["", "{\"working\": tr", "null", "{}", r#"{"working":{"since":1}}"#] {
        std::fs::write(&record, text).unwrap();
        assert_eq!(state(), "Unknown", "{text}");
    }
    std::fs::remove_file(&record).unwrap();
    assert_eq!(state(), "Unknown");
}

/// In a container the ids are others, and a killed session leaves its record to the next one.
#[cfg(unix)]
#[test]
fn a_record_of_another_process_does_not_count() {
    let t = TestEnv::new();
    let (project, _lock) = t.session("shop", SHOP, json!({}));
    let record = json!({ "working": false, "server": "ins_2", "address": "127.0.0.1:1", "pid": 7 });
    std::fs::write(project.join(".propel/session.json"), record.to_string()).unwrap();
    let all = servers(json!([{ "id": "ins_2", "name": SHOP, "state": "ready" }]));
    let found = find(&t.root());
    assert_eq!(
        (found[0].state(&all), found[0].address(&all)),
        (State::Unknown, None)
    );
    // Its server still isn't anybody else's.
    assert!(found[0].has(&all[0]));
}

#[test]
fn files_without_a_session() {
    let t = TestEnv::new();
    assert!(find(&t.root()).is_empty(), "no list");
    // Killed: nobody holds the lock.
    let killed = t.listed_project("killed", "dev-000000000001");
    std::fs::write(killed.join(".propel/session.lock"), "").unwrap();
    std::fs::write(killed.join(".propel/session.json"), r#"{"working":true}"#).unwrap();
    t.listed_project("never", "dev-000000000002");
    let away = t.listed_project("away", "dev-000000000003");
    std::fs::remove_dir_all(away).unwrap();
    let list = t.root().path().join(LIST);
    for (i, text) in ["", "{", "[]", r#"{"project":7}"#, r#"{"folder":"/x"}"#]
        .iter()
        .enumerate()
    {
        std::fs::write(list.join(format!("dev-{i}.json")), text).unwrap();
    }
    std::fs::create_dir(list.join("dir.json")).unwrap();
    let (project, _lock) = t.session("shop", SHOP, json!({ "working": true }));
    // Nor is one that is only being written, or a folder that depends on where one looks from.
    std::fs::rename(list.join(format!("{SHOP}.json")), list.join("unfinished1.tmp")).unwrap();
    std::fs::write(list.join("dev-relative.json"), r#"{"project":"."}"#).unwrap();
    assert!(find(&t.root()).is_empty());
    std::fs::rename(list.join("unfinished1.tmp"), list.join(format!("{SHOP}.json"))).unwrap();
    // Two files, one project.
    std::fs::copy(list.join(format!("{SHOP}.json")), list.join("other.json")).unwrap();
    let found = find(&t.root());
    assert_eq!(found.iter().map(|s| &s.project).collect::<Vec<_>>(), [&project]);
}

/// `propel dev` looks whether a lock is free by taking it.
#[test]
fn one_that_only_looked_is_no_session() {
    let t = TestEnv::new();
    let project = t.listed_project("shop", SHOP);
    let looks = Locked::new(&project.join(".propel/session.lock"));
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(PAUSE);
            drop(looks);
        });
        assert!(find(&t.root()).is_empty());
    });
}

/// As on a network disk that is away: opening this waits for somebody who never comes.
#[cfg(unix)]
#[test]
fn a_folder_that_hangs_is_not_waited_for() {
    use std::os::unix::ffi::OsStrExt;
    let t = TestEnv::new();
    let hangs = t
        .listed_project("hangs", "dev-000000000001")
        .join(".propel/session.lock");
    let path = std::ffi::CString::new(hangs.as_os_str().as_bytes()).unwrap();
    // SAFETY: a C string that outlives the call.
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    let (project, _lock) = t.session("shop", SHOP, json!({ "working": true }));
    let begun = Instant::now();
    let found = find(&t.root());
    assert!(begun.elapsed() < PATIENCE * 3);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].project, project);
}

#[test]
fn whose_server_it_is() {
    let (s, _) = said(json!({ "working": false, "server": "ins_2" }));
    let one = |v: Value| servers(json!([v])).remove(0);
    for (server, its) in [
        (json!({ "id": "ins_2", "owner": "dev" }), true),
        (
            json!({ "id": "ins_3", "name": "dev-0123456789ab-shop-next" }),
            true,
        ),
        (json!({ "id": "ins_3", "name": "dev-ba9876543210-shop" }), false),
        (json!({ "id": "ins_3", "owner": "dev" }), false),
        (
            json!({ "id": "ins_3", "name": "dev-0123456789ab", "owner": "ci" }),
            false,
        ),
    ] {
        assert_eq!(s.has(&one(server.clone())), its, "{server}");
    }
}

#[test]
fn what_is_printed_cannot_move_the_cursor() {
    assert_eq!(printable("a\x1b[2Jb\tc\nd"), "a [2Jb c");
    assert_eq!(printable(""), "");
}
