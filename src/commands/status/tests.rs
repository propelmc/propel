use super::*;
use crate::process::Output;
use crate::testkit::{TestEnv, three_servers};

fn busy() -> TestEnv {
    let t = TestEnv::new();
    let (servers, snapshots) = three_servers();
    t.awake(servers, snapshots);
    t
}

#[test]
fn every_server_is_shown_with_whose_it_is() {
    let o = busy().run(&["status"]);
    assert_eq!(o.code, 0, "{o:?}");
    let top = "\n  ✈  Propel v0.1.0\n\n  ➜  Runtime  0.4.0, awake, 4.5 GiB promised to servers\n  \
               ➜  Snapshots  1 of box (700 MiB), 1 of dev (700 MiB), 1 other (700 MiB)\n\n";
    assert!(o.out.starts_with(top), "{}", o.out);
    let table: Vec<Vec<&str>> = (o.out.lines().skip(6))
        .map(|l| l.split("  ").map(str::trim).filter(|c| !c.is_empty()).collect())
        .collect();
    let days = table[1][4];
    assert!(days.ends_with(" d"), "{days}");
    let rows = [
        ["NAME", "FROM", "MEMORY", "ADDRESS", "UP", "STOP IT WITH"],
        [
            "lab",
            "box",
            "2.0 GiB",
            "127.0.0.1:25600",
            days,
            "propel box stop lab",
        ],
        [
            "dev-0123456789ab",
            "dev",
            "1.5 GiB",
            "127.0.0.1:25610",
            days,
            "propel stop dev-0123456789ab",
        ],
        [
            "nightly",
            "ci",
            "1.0 GiB",
            "127.0.0.1:25620",
            days,
            "propel stop nightly",
        ],
    ];
    assert_eq!(table[..4], rows);
    // Aligned.
    let at = |l: usize, what: &str| o.out.lines().nth(6 + l).unwrap().find(what);
    assert_eq!(at(0, "FROM"), at(1, "box"));
    assert_eq!(at(0, "MEMORY"), at(2, "1.5 GiB"));
    assert_eq!(o.err, "\n  'propel stop NAME' ends any of them\n");
}

#[test]
fn json() {
    let v = busy().run(&["status", "--json"]).json();
    assert_eq!(v["schema"], "propel.status/v1");
    assert_eq!(
        v["runtime"],
        serde_json::json!({ "version": "0.4.0", "running": true })
    );
    assert_eq!(v["memory_mib"], 4608);
    assert_eq!(
        v["servers"][2],
        serde_json::json!({
            "id": "ins_3", "name": "nightly", "owner": "ci", "project": null, "state": "ready", "memory_mib": 1024,
            "address": "127.0.0.1:25620", "created_at": "2026-12-17T15:00:00.123Z",
        })
    );
    assert_eq!(
        v["snapshots"][1],
        serde_json::json!({ "owner": "box", "count": 1, "bytes": 700_u64 << 20 })
    );
    assert!(v["snapshots"][0]["owner"].is_null());
}

/// Older runtimes say less, and what is asleep has given its memory back.
#[test]
fn what_is_not_known_or_not_used() {
    let t = TestEnv::new();
    t.awake(
        json!([
            { "id": "ins_1", "snapshot": "gone", "state": "starting" },
            { "id": "ins_2", "name": "x", "snapshot": "snp_1", "state": "asleep", "owner": "host" },
        ]),
        json!([{ "id": "snp_1", "fingerprint": { "memory_mib": 512 } }]),
    );
    let o = t.run(&["status"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.out.contains("Runtime  0.4.0, awake\n"), "{}", o.out);
    let row = |l: usize| {
        o.out
            .lines()
            .nth(6 + l)
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert_eq!(row(1), "ins_1 - - starting - propel stop ins_1");
    assert_eq!(row(2), "x host 512 MiB asleep - propel stop x");
}

#[test]
fn a_sleeping_runtime_is_not_woken() {
    let t = TestEnv::new();
    t.asleep();
    let o = t.run(&["status"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(
        o.out.contains("Runtime  0.4.0, asleep: it starts when needed\n"),
        "{}",
        o.out
    );
    assert_eq!(t.runner.engine_calls(), ["connect --json --no-start"]);
    let v = t.run(&["status", "--json"]).json();
    assert_eq!(
        (&v["runtime"]["running"], &v["servers"]),
        (&false.into(), &json!([]))
    );
}

#[test]
fn an_empty_or_an_absent_runtime() {
    let t = TestEnv::new();
    t.awake(json!([]), json!([]));
    let o = t.run(&["status"]);
    assert!(
        o.out
            .contains("Runtime  0.4.0, awake\n\n  No servers are running\n"),
        "{}",
        o.out
    );
    assert!(!o.out.contains("Snapshots"));

    let t = TestEnv::new();
    let o = t.run(&["status"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.out.contains("Runtime  not installed\n"), "{}", o.out);
    assert!(o.err.contains("'propel install box'"), "{}", o.err);
    assert!(t.run(&["status", "--json"]).json()["runtime"].is_null());
    assert!(t.runner.calls().is_empty());
}

#[test]
fn a_runtime_that_hangs_is_an_error() {
    let t = TestEnv::new();
    t.hanging();
    let o = t.run(&["status"]);
    assert_eq!(o.code, 13);
    assert!(
        o.err
            .contains("the Propel runtime doesn't answer\n  Run 'propel doctor'"),
        "{}",
        o.err
    );
    // Also one that begins to answer.
    let t = busy();
    t.runner.on_engine("ls", |c| Output {
        timed_out: c.timeout.is_some(),
        ..Output::default()
    });
    let v = t.run(&["status", "--json"]).err_json();
    assert_eq!(v["error"]["code"], "daemon_unreachable");
}

/// What it asks goes to the runtime that it found, which starts no other.
#[test]
fn it_asks_the_runtime_that_answered() {
    let t = busy();
    t.run(&["--host", "http://h:1", "status"]);
    let hosts: Vec<_> = (t.runner.calls().iter())
        .map(|c| {
            c.env
                .iter()
                .find(|(k, _)| k == "PROPEL_HOST")
                .unwrap()
                .1
                .clone()
                .unwrap()
        })
        .collect();
    assert_eq!(
        hosts,
        ["http://h:1", "unix:/r/propel.sock", "unix:/r/propel.sock"]
    );
}

#[test]
fn ages() {
    for (s, text) in [
        (0, "0 s"),
        (59, "59 s"),
        (60, "1 min"),
        (7200, "2 h"),
        (200_000, "2 d"),
    ] {
        assert_eq!(age(s), text);
    }
}

/// A runtime with layered builds keeps some for itself, and only shows them when asked.
#[test]
fn the_runtimes_own_snapshots_count_too() {
    let t = TestEnv::new();
    let (servers, snapshots) = three_servers();
    t.awake(servers, snapshots.clone());
    let connect = |features: &'static str| {
        t.runner.on_engine("connect", move |_| {
            Output::ok(format!(
                r#"{{"api":1,"running":true,"endpoint":"unix:/r/propel.sock","engine":{{"version":"0.4.0","build_id":"b"}},"features":[{features}]}}"#
            ))
        });
    };
    let asked = |t: &TestEnv| {
        t.runner
            .engine_calls()
            .iter()
            .filter(|c| c.contains("--bases"))
            .count()
    };
    connect(r#""blobs""#);
    assert!(!t.run(&["status"]).out.contains("of the runtime"));
    assert_eq!(asked(&t), 0);

    connect(r#""blobs","snapshots.layers""#);
    // What asks it here is older than it and doesn't know the option.
    t.runner.on(
        |c| crate::testkit::engine_args(c).contains(&"--bases".into()),
        |_| {
            Output::failed(
                2,
                r#"{"error":{"code":"invalid_argument","message":"unexpected argument"}}"#,
            )
        },
    );
    let o = t.run(&["status"]);
    assert_eq!((o.code, asked(&t)), (0, 1), "{o:?}");
    assert!(o.out.contains("1 of box"), "{}", o.out);

    let mut all = snapshots;
    let base = serde_json::json!({ "id": "snp_b", "lifecycle": "ephemeral", "bytes": 300_u64 << 20,
        "base": { "without": [], "with": [] } });
    all.as_array_mut().unwrap().push(base);
    t.runner.on(
        |c| crate::testkit::engine_args(c).contains(&"--bases".into()),
        move |_| Output::ok(all.to_string()),
    );
    let o = t.run(&["status"]);
    assert!(
        o.out
            .contains("1 of dev (700 MiB), 1 of the runtime (300 MiB), 1 other (700 MiB)"),
        "{}",
        o.out
    );
}

/// Their servers are in their lines, and nowhere else.
#[test]
fn sessions_have_lines_of_their_own() {
    let t = busy();
    let address = "127.0.0.1:25580";
    let (shop, _a) = t.session(
        "shop",
        "dev-0123456789ab-shop",
        json!({ "working": false, "server": "ins_2", "address": address }),
    );
    let (lobby, _b) = t.session(
        "lobby",
        "dev-ba9876543210-lobby",
        json!({ "working": false, "problem": { "code": "build_failed", "message": "The build failed\n…" } }),
    );
    let (web, _c) = t.session(
        "web",
        "dev-aaaaaaaaaaaa-web",
        json!({ "working": true, "doing": "Building the snapshot" }),
    );
    let o = t.run(&["status"]);
    assert_eq!(o.code, 0, "{o:?}");
    let lines: Vec<Vec<&str>> = (o.out.lines().skip(6))
        .map(|l| l.split("  ").map(str::trim).filter(|c| !c.is_empty()).collect())
        .collect();
    let [shop, lobby, web] = [&shop, &lobby, &web].map(|p| p.to_str().unwrap());
    assert_eq!(lines[1][0], "lab");
    assert_eq!(lines[2][0], "nightly");
    assert_eq!(lines[3], [""; 0]);
    assert_eq!(
        lines[4..8],
        [
            vec!["DEV SESSION IN", "ADDRESS", "MEMORY", "STATE"],
            vec![lobby, "-", "-", "failed: The build failed"],
            vec![shop, address, "1.5 GiB", "ready"],
            vec![web, "-", "-", "working: Building the snapshot"],
        ]
    );
    assert!(o.out.contains("4.5 GiB promised"), "{}", o.out);
    assert_eq!(
        o.err,
        "\n  'propel stop NAME' ends any of them\n\n  \
         'propel dev stop' in a session's folder saves its world and ends it\n"
    );

    let v = t.run(&["status", "--json"]).json();
    let projects: Vec<_> = (0..3).map(|i| v["servers"][i]["project"].clone()).collect();
    assert_eq!(json!(projects), json!([null, shop, null]));
    let list = t.root().path().join("dev-cache/sessions");
    let entry = |project: &str| {
        let name = [
            (shop, "dev-0123456789ab-shop"),
            (lobby, "dev-ba9876543210-lobby"),
            (web, "dev-aaaaaaaaaaaa-web"),
        ];
        let name = name.iter().find(|x| x.0 == project).unwrap().1;
        list.join(format!("{name}.json"))
    };
    assert_eq!(
        v["sessions"],
        json!([
            { "project": lobby, "entry": entry(lobby), "runs": true, "state": "failed", "doing": null, "server": null, "address": null,
              "problem": { "code": "build_failed", "message": "The build failed\n…" } },
            { "project": shop, "entry": entry(shop), "runs": true, "state": "ready", "doing": null, "server": "ins_2", "address": address,
              "problem": null },
            { "project": web, "entry": entry(web), "runs": true, "state": "working", "doing": "Building the snapshot", "server": null,
              "address": null, "problem": null },
        ])
    );
}

/// They run also where nothing else does.
#[test]
fn sessions_without_a_runtime_that_is_awake() {
    let sleeps = TestEnv::new();
    sleeps.asleep();
    for (t, runtime) in [(sleeps, "0.4.0, asleep"), (TestEnv::new(), "not installed")] {
        let (_, _a) = t.session("shop", "dev-0123456789ab", json!({ "working": true }));
        let (_, _b) = t.session(
            "web",
            "dev-ba9876543210",
            json!({ "working": false, "server": "ins_2", "address": "127.0.0.1:1" }),
        );
        let o = t.run(&["status"]);
        assert_eq!(o.code, 0, "{o:?}");
        assert!(o.out.contains(runtime), "{}", o.out);
        assert!(o.out.contains("shop  -        -       working\n"), "{}", o.out);
        // Its server isn't here.
        assert!(o.out.contains("web   -        -       not known\n"), "{}", o.out);
        assert!(o.err.contains("Not known: it has only just begun"), "{}", o.err);
        let v = t.run(&["status", "--json"]).json();
        assert_eq!(
            (&v["sessions"][1]["state"], &v["sessions"][1]["address"]),
            (&json!(null), &json!(null))
        );
    }
    let t = TestEnv::new();
    t.awake(json!([]), json!([]));
    let (_, _lock) = t.session("shop", "dev-0123456789ab", json!({ "working": true }));
    let o = t.run(&["status"]);
    assert!(!o.out.contains("No servers are running"), "{}", o.out);
    assert_eq!(t.run(&["status", "--json"]).json()["memory_mib"], 0);
}

/// Listed, with the way to have it off the list.
#[test]
fn one_that_may_still_run_is_not_known() {
    let t = busy();
    let shop = t.listed_project("shop", "dev-0123456789ab");
    std::fs::remove_dir_all(&shop).unwrap();
    let entry = t.root().path().join("dev-cache/sessions/dev-0123456789ab.json");
    let o = t.run(&["status"]);
    assert_eq!(o.code, 0, "{o:?}");
    let line = format!("{}  -        1.5 GiB  not known\n", shop.display());
    assert!(o.out.contains(&line), "{}", o.out);
    let hint = format!(
        "Whether one still runs in {} can't be told. If none does, delete {}\n",
        shop.display(),
        entry.display()
    );
    assert!(o.err.contains(&hint), "{}", o.err);
    assert!(!o.err.contains("Not known: it has"), "{}", o.err);
    let v = t.run(&["status", "--json"]).json();
    assert_eq!(
        v["sessions"],
        json!([{ "project": shop, "entry": entry, "runs": null, "state": null, "doing": null,
                 "problem": null, "server": null, "address": null }])
    );
    // Its file is of no use.
    std::fs::write(&entry, "").unwrap();
    let o = t.run(&["status"]);
    assert!(o.out.contains(entry.to_str().unwrap()), "{}", o.out);
}
