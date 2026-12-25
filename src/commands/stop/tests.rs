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
            "Stop dev-0123456789ab? A 'propel dev' session runs on it",
            "Stop nightly? 'ci' started it",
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
    assert_eq!(t.prompt.asked(), ["Stop 2 servers (lab, dev-0123456789ab)?"]);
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
        "ins_1" => Output::failed(1, r#"{"error":{"code":"flush_failed","message":"disk"}}"#),
        _ => Output::ok("[]"),
    });
    let o = t.run(&["stop", "--all", "--yes"]);
    assert_eq!(o.code, 11, "{o:?}");
    assert!(
        o.out.contains("Stopped dev-0123456789ab") && !o.out.contains("Stopped lab"),
        "{}",
        o.out
    );
    assert_eq!(ended(&t), ["ins_1", "ins_2"]);
}
