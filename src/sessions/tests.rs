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
    assert_eq!(found[0].project, Some(project));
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

/// What is said of the entries in the list: its file, whether it runs, and whether its folder is known.
fn listed(t: &TestEnv) -> Vec<(String, bool, bool)> {
    let of = |s: &Session| (s.name(), s.runs, s.project.is_some());
    let mut v: Vec<_> = find(&t.root()).iter().map(of).collect();
    v.sort();
    v
}

#[test]
fn files_without_a_session() {
    let t = TestEnv::new();
    assert!(find(&t.root()).is_empty(), "no list");
    // Killed: nobody holds the lock.
    let killed = t.listed_project("killed", "dev-000000000001");
    std::fs::write(killed.join(".propel/session.json"), r#"{"working":true}"#).unwrap();
    assert!(find(&t.root()).is_empty());
    // One that is only being written.
    let (project, _lock) = t.session("shop", SHOP, json!({ "working": true }));
    let list = t.root().path().join(LIST);
    std::fs::rename(list.join(format!("{SHOP}.json")), list.join("unfinished1.tmp")).unwrap();
    assert!(find(&t.root()).is_empty());
    std::fs::rename(list.join("unfinished1.tmp"), list.join(format!("{SHOP}.json"))).unwrap();
    // Two files, one project.
    std::fs::copy(list.join(format!("{SHOP}.json")), list.join("other.json")).unwrap();
    let found = find(&t.root());
    let projects: Vec<_> = found.iter().map(|s| s.project.as_ref().unwrap()).collect();
    assert_eq!(projects, [&project]);
    // It ended while somebody looked.
    assert!(look(&list.join("gone.json"), &|_| ()).is_none());
}

/// It isn't known to be over, so nobody may take its server away.
#[test]
fn one_that_cannot_be_looked_at_may_still_run() {
    let t = TestEnv::new();
    let away = t.listed_project("away", "dev-000000000001");
    std::fs::remove_dir_all(away).unwrap();
    // `.propel` was deleted under it.
    let deleted = t.listed_project("deleted", "dev-000000000002");
    std::fs::remove_dir_all(deleted.join(".propel")).unwrap();
    let odd = t.listed_project("odd", "dev-000000000003");
    std::fs::remove_file(odd.join(".propel/session.lock")).unwrap();
    std::fs::create_dir(odd.join(".propel/session.lock")).unwrap();
    let list = t.root().path().join(LIST);
    let entries = ["", "{", r#"{"project":7}"#, r#"{"project":"."}"#];
    for (i, text) in entries.iter().enumerate() {
        std::fs::write(list.join(format!("entry-{i}.json")), text).unwrap();
    }
    std::fs::create_dir(list.join("folder.json")).unwrap();
    let row = |name: &str, known| (name.to_owned(), false, known);
    assert_eq!(
        listed(&t),
        [
            row("dev-000000000001", true),
            row("dev-000000000002", true),
            row("dev-000000000003", true),
            row("entry-0", false),
            row("entry-1", false),
            row("entry-2", false),
            row("entry-3", false),
            row("folder", false),
        ]
    );
    for s in find(&t.root()) {
        assert_eq!((s.state(&[]), s.address(&[])), (State::Unknown, None));
        assert!(s.project.is_some() || s.place().ends_with(".json"), "{s:?}");
    }
    let theirs = servers(json!([{ "id": "ins_2", "name": "dev-000000000001-away" }]));
    assert!(find(&t.root()).iter().any(|s| s.has(&theirs[0])));
}

#[cfg(unix)]
#[test]
fn a_lock_that_may_not_be_read() {
    use std::os::unix::fs::PermissionsExt;
    if crate::testkit::this_uid() == 0 {
        return;
    }
    let t = TestEnv::new();
    let (project, _lock) = t.session("shop", SHOP, json!({ "working": true }));
    let mode = |m| {
        let lock = project.join(".propel/session.lock");
        std::fs::set_permissions(lock, std::fs::Permissions::from_mode(m)).unwrap();
    };
    mode(0);
    assert_eq!(listed(&t), [(SHOP.to_owned(), false, true)]);
    mode(0o600);
    assert_eq!(listed(&t), [(SHOP.to_owned(), true, true)]);
}

/// None of these is read, and none is waited for.
#[cfg(unix)]
#[test]
fn only_small_regular_files_are_read() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::symlink;
    let t = TestEnv::new();
    let (project, _lock) = t.session("shop", SHOP, json!({ "working": true }));
    let pipe = t.dir.path().join("pipe");
    let path = std::ffi::CString::new(pipe.as_os_str().as_bytes()).unwrap();
    // SAFETY: a C string that outlives the call.
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    let entry = t.root().path().join(LIST).join(format!("{SHOP}.json"));
    let good = std::fs::read(&entry).unwrap();
    let long = [&good[..], &vec![b' '; 64 << 10]].concat();
    let begun = Instant::now();
    for file in [&entry, &project.join(".propel/session.json")] {
        let kept = std::fs::read(file).unwrap();
        let state = || {
            let found = find(&t.root());
            assert_eq!(found.len(), 1);
            (found[0].runs, format!("{:?}", found[0].state(&[])))
        };
        assert_eq!(state(), (true, "Working(None)".into()));
        for special in [Path::new("/dev/zero"), &pipe] {
            std::fs::remove_file(file).unwrap();
            symlink(special, file).unwrap();
            assert_eq!(state(), (file != &entry, "Unknown".into()), "{special:?}");
        }
        std::fs::remove_file(file).unwrap();
        std::fs::write(file, [&kept[..], &long[good.len()..]].concat()).unwrap();
        assert_eq!(state(), (file != &entry, "Unknown".into()), "too long");
        // A link to a regular file is as good.
        std::fs::remove_file(file).unwrap();
        let other = t.dir.path().join(file.file_name().unwrap());
        std::fs::write(&other, &kept).unwrap();
        symlink(&other, file).unwrap();
        assert_eq!(state(), (true, "Working(None)".into()));
    }
    assert!(begun.elapsed() < PATIENCE, "nothing hung");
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

/// As on a network disk that is away. More of them than are looked at at once.
#[test]
fn a_folder_that_hangs_is_not_waited_for() {
    let hangs = |f: &Path, so_far: &dyn Fn(Session)| {
        if f.ends_with("over.json") {
            return None;
        }
        so_far(Session::unsure(f, Some("/shop".into())));
        std::thread::sleep(Duration::from_secs(30));
        None
    };
    let mut files = vec![PathBuf::from("over.json")];
    files.extend((0..THREADS + 24).map(|i| PathBuf::from(format!("{i}.json"))));
    let begun = Instant::now();
    let found = gather(files, Duration::from_millis(300), hangs);
    assert!(begun.elapsed() < Duration::from_secs(10));
    assert_eq!(found.len(), THREADS + 24);
    assert!(found.iter().all(|s| !s.runs));
    assert_eq!(found.iter().filter(|s| s.project.is_some()).count(), THREADS);
}

#[test]
fn where_they_run() {
    let one = |project: &str, runs| Session {
        runs,
        ..Session::unsure(Path::new("/list/x.json"), Some(project.into()))
    };
    let say = |v: &[Session]| sentence(v).unwrap_or_default();
    assert_eq!(say(&[]), "");
    assert_eq!(
        say(&[one("/a", true), one("/b", true)]),
        "'propel dev' still runs in /a, /b"
    );
    assert_eq!(say(&[one("/a", false)]), "'propel dev' may still run in /a");
    assert_eq!(
        say(&[one("/a", false), one("/b", true)]),
        "'propel dev' still runs in /b, and may still run in /a"
    );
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

/// And another folder isn't shown as this one.
#[test]
fn what_is_printed_does_nothing_to_a_terminal() {
    assert_eq!(printable("/a\x1b[2Jb\tc\nd"), "/a\u{fffd}[2Jb\u{fffd}c\u{fffd}d");
    assert_eq!(
        printable("\u{202e}a\u{2066}b\u{200f}c\u{61c}\u{2028}"),
        "\u{fffd}a\u{fffd}b\u{fffd}c\u{fffd}\u{fffd}"
    );
    assert_eq!(printable("/ő/شop"), "/ő/شop");
}
