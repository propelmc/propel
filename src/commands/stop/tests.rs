use crate::process::Output;
use crate::testkit::{TestEnv, engine_args, three_servers};
use serde_json::json;

fn busy() -> TestEnv {
    let mut t = TestEnv::new();
    t.interactive = true;
    let (servers, snapshots) = three_servers();
    t.awake(servers, snapshots);
    t
}

/// The servers it ended.
fn ended(t: &TestEnv) -> Vec<String> {
    let calls = t.runner.calls();
    let kills = calls.iter().map(engine_args).filter(|a| a[0] == "kill");
    kills.map(|a| a[1].clone()).collect()
}

#[test]
fn a_box_ends_without_a_question() {
    let t = busy();
    for name in ["lab", "ins_1"] {
        let o = t.run(&["stop", name]);
        assert_eq!(o.code, 0, "{o:?}");
        assert!(o.out.contains("✓  Stopped lab\n"), "{}", o.out);
    }
    assert_eq!(ended(&t), ["ins_1", "ins_1"]);
    assert!(t.prompt.asked().is_empty());
}

#[test]
fn what_somebody_works_with_ends_after_a_question() {
    let t = busy();
    t.prompt.answer(Some(false));
    let o = t.run(&["stop", "dev-0123456789ab"]);
    assert_eq!(o.code, 130, "{o:?}");
    assert!(ended(&t).is_empty());
    t.prompt.answer(Some(true));
    assert_eq!(t.run(&["stop", "nightly"]).code, 0);
    assert_eq!(ended(&t), ["ins_3"]);
    assert_eq!(
        t.prompt.asked(),
        [
            "Stop dev-0123456789ab? A 'propel dev' session runs on it. What changed in its world since the last reload is lost.",
            "Stop nightly? 'ci' started it.",
        ]
    );
    assert_eq!(t.run(&["stop", "nightly", "--yes"]).code, 0);
    // For programs: never asked, terminal or not.
    let o = t.run(&["stop", "nightly", "--json"]);
    assert_eq!((o.code, o.out.as_str()), (14, ""));
    assert_eq!(t.prompt.asked().len(), 2);

    // Nobody to ask.
    let mut t = busy();
    t.interactive = false;
    let o = t.run(&["stop", "nightly"]);
    assert_eq!(o.code, 14);
    assert!(o.err.contains("Run it again with --yes"), "{}", o.err);
    assert!(ended(&t).is_empty() && t.prompt.asked().is_empty());
}

#[test]
fn all_are_those_of_propels_modules() {
    let t = busy();
    t.prompt.answer(Some(true));
    let o = t.run(&["stop", "--all"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(ended(&t), ["ins_1", "ins_2"]);
    assert_eq!(
        t.prompt.asked(),
        [
            "Stop 2 servers (lab, dev-0123456789ab)? What changed in the world of dev-0123456789ab since the last reload is lost."
        ]
    );
    assert!(
        o.err.contains("other programs started them: nightly."),
        "{}",
        o.err
    );
    let v = t.run(&["stop", "--all", "-y", "--json"]).json();
    assert_eq!(v["schema"], "propel.stop/v1");
    assert_eq!(
        v["stopped"][1],
        json!({ "id": "ins_2", "name": "dev-0123456789ab", "owner": "dev" })
    );
    assert_eq!(
        v["left"],
        json!([{ "id": "ins_3", "name": "nightly", "owner": "ci" }])
    );

    // Only others'.
    let t = TestEnv::new();
    t.awake(
        json!([{ "id": "ins_3", "name": "nightly", "state": "ready" }]),
        json!([]),
    );
    let o = t.run(&["stop", "--all"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(
        o.out.contains("No servers of Propel's modules are running"),
        "{}",
        o.out
    );
    assert!(ended(&t).is_empty());
}

#[test]
fn nothing_to_stop() {
    let t = busy();
    let o = t.run(&["stop", "lob"]);
    assert_eq!(o.code, 14);
    // Not the beginning of one either.
    for part in ["la", "ins_", "nightl", ""] {
        assert_eq!(t.run(&["stop", part, "--yes"]).code, 14, "{part}");
    }
    assert!(ended(&t).is_empty());
    assert!(
        o.err
            .contains("No server is called 'lob'\n  'propel status' shows what is running"),
        "{}",
        o.err
    );
    // Asleep or not there: nothing runs, and nothing is woken for it.
    let sleeps = TestEnv::new();
    sleeps.asleep();
    for t in [sleeps, TestEnv::new()] {
        let o = t.run(&["stop", "--all"]);
        assert_eq!(o.code, 0, "{o:?}");
        assert!(o.out.contains("No servers are running"), "{}", o.out);
        assert_eq!(t.run(&["stop", "lab"]).code, 14);
        assert!(
            t.runner
                .engine_calls()
                .iter()
                .all(|c| c == "connect --json --no-start")
        );
    }
    // One of the two, not both.
    assert_eq!(busy().run(&["stop"]).code, 14);
    assert_eq!(busy().run(&["stop", "lab", "--all"]).code, 14);
}

#[test]
fn one_that_does_not_end_keeps_none_of_the_others() {
    let t = busy();
    t.runner.on_engine("kill", |c| match engine_args(c)[1].as_str() {
        "ins_1" => Output::failed(
            1,
            r#"{"error":{"code":"flush_failed","message":"ins_1's world could not be saved, so it is still running (`kill --force` stops it with what its volume holds): no space left"}}"#,
        ),
        _ => Output::ok(r#"[{"id":"ins_2","state":"gone"}]"#),
    });
    let o = t.run(&["stop", "--all", "--yes"]);
    assert_eq!(o.code, 11, "{o:?}");
    assert!(
        o.out.contains("Stopped dev-0123456789ab") && !o.out.contains("Stopped lab"),
        "{}",
        o.out
    );
    assert_eq!(ended(&t), ["ins_1", "ins_2"]);
    // Without the option that only the runtime has.
    assert!(
        o.err
            .contains("lab's world can't be saved, so it still runs: no space left\n"),
        "{}",
        o.err
    );
    // A program learns what is gone.
    let o = t.run(&["stop", "--all", "--yes", "--json"]);
    assert_eq!((o.code, o.out.as_str()), (11, ""));
    let stopped = &o.err_json()["error"]["details"]["stopped"];
    assert_eq!((&stopped[0]["id"], &stopped[1]), (&json!("ins_2"), &json!(null)));
}

/// After the servers of [`three_servers`].
const LATER: &str = "2026-12-17T15:00:01Z";

/// A runtime whose first servers have ended, and that has the servers `now`, when they are to end.
fn replaced_by(now: serde_json::Value) -> TestEnv {
    replaced(three_servers().0, now)
}

/// The same with `first`, of which those called `ins_1` to `ins_3` have ended.
fn replaced(first: serde_json::Value, now: serde_json::Value) -> TestEnv {
    let mut t = TestEnv::new();
    t.interactive = true;
    t.awake(first.clone(), json!([]));
    let looks = std::sync::atomic::AtomicUsize::new(0);
    t.runner.on_engine("ls", move |_| {
        let first_look = looks.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0;
        Output::ok(if first_look { &first } else { &now }.to_string())
    });
    t.runner.on_engine("kill", |c| match engine_args(c)[1].as_str() {
        "ins_1" | "ins_2" | "ins_3" | "ins_gone" => Output::ok("[]"),
        id => Output::ok(json!([{ "id": id, "state": "gone" }]).to_string()),
    });
    t
}

/// While the question is open, a reload puts a new server in the place of the one that was looked up.
#[test]
fn one_that_was_replaced_meanwhile_ends_too() {
    let dev = "dev-0123456789ab";
    let next = format!("{dev}-next");
    for name in [dev, &next] {
        let t = replaced_by(json!([{ "id": "ins_9", "name": name, "state": "ready", "created_at": LATER }]));
        t.prompt.answer(Some(true));
        let o = t.run(&["stop", dev]);
        assert_eq!(o.code, 0, "{o:?}");
        assert_eq!(ended(&t), ["ins_2", "ins_9"]);
        assert!(o.out.contains(&format!("✓  Stopped {name}\n")), "{}", o.out);
        assert_eq!(t.prompt.asked().len(), 1);
    }
    let t = replaced_by(json!([{ "id": "ins_9", "name": dev, "state": "ready", "created_at": LATER }]));
    let v = t.run(&["stop", dev, "--yes", "--json"]).json();
    assert_eq!(v["stopped"][0]["id"], "ins_9");
}

/// The next server of a session couldn't be made while the question was open. The one it has was not asked
/// about.
#[test]
fn a_sessions_older_server_stays() {
    let (dev, next) = ("dev-0123456789ab", "dev-0123456789ab-next");
    let server = |id: &str, name: &str, second: u8| json!({ "id": id, "name": name, "state": "ready", "created_at": format!("2026-12-17T15:00:{second}Z") });
    let mine = server("ins_9", dev, 10);
    let before = json!([mine, server("ins_2", next, 20)]);
    let t = replaced(before.clone(), json!([mine]));
    t.prompt.answer(Some(true));
    let o = t.run(&["stop", next]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(ended(&t), ["ins_2"]);
    assert!(o.out.contains(&format!("{next} had already ended")), "{}", o.out);

    // Of two that are newer, the session has the older one.
    for now in [[30, 40], [40, 30]] {
        let [a, b] = [("ins_8", now[0]), ("ins_9", now[1])];
        let t = replaced(
            before.clone(),
            json!([server(a.0, dev, a.1), server(b.0, next, b.1)]),
        );
        t.run(&["stop", next, "--yes"]);
        let older = if a.1 < b.1 { a.0 } else { b.0 };
        assert_eq!(ended(&t), ["ins_2", older]);
    }
}

/// With `--all` the one that took over is on the list itself.
#[test]
fn what_ended_in_anothers_place_is_told_once() {
    let next = json!({ "id": "ins_9", "name": "dev-0123456789ab-next", "state": "ready",
        "created_at": "2026-12-17T15:00:20Z" });
    let old = json!({ "id": "ins_2", "name": "dev-0123456789ab", "state": "ready",
        "created_at": "2026-12-17T15:00:10Z" });
    let t = replaced(json!([old, next]), json!([next]));
    let o = t.run(&["stop", "--all", "--yes"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(ended(&t), ["ins_2", "ins_9"]);
    assert!(
        o.out.contains("Stopped dev-0123456789ab-next") && !o.out.contains("already ended"),
        "{}",
        o.out
    );
}

#[test]
fn one_that_is_gone_was_not_stopped() {
    let others =
        json!([{ "id": "ins_9", "name": "lab", "owner": "ci", "state": "ready", "created_at": LATER }]);
    let again =
        json!([{ "id": "ins_gone", "name": "lab", "owner": "box", "state": "ready", "created_at": LATER }]);
    // Nothing there, the name now another program's, and one that is replaced again.
    for (now, tried) in [
        (json!([]), &["ins_1"][..]),
        (others, &["ins_1"]),
        (again, &["ins_1", "ins_gone"]),
    ] {
        let t = replaced_by(now);
        let o = t.run(&["stop", "lab"]);
        assert_eq!(o.code, 0, "{o:?}");
        assert_eq!(ended(&t), tried);
        assert!(
            o.out.contains("lab had already ended") && !o.out.contains("Stopped"),
            "{}",
            o.out
        );
        assert!(!o.out.contains("No servers are running"), "{}", o.out);
    }
    let t = replaced_by(json!([]));
    assert_eq!(t.run(&["stop", "lab", "--json"]).json()["stopped"], json!([]));
}
