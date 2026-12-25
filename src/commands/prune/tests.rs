use crate::process::Output;
use crate::testkit::{TestEnv, engine_args, three_servers};
use serde_json::{Value, json};

/// Nothing runs, of each owner there is a snapshot, and `dead` is what the runtime would prune.
fn idle(dead: Value) -> TestEnv {
    let (_, snapshots) = three_servers();
    idle_with(snapshots, dead)
}

fn idle_with(snapshots: Value, dead: Value) -> TestEnv {
    let t = TestEnv::new();
    t.awake(json!([]), snapshots);
    t.runner.on(
        |c| engine_args(c).starts_with(&["snapshots".into(), "prune".into()]),
        move |c| {
            Output::ok(if engine_args(c).contains(&"--dry-run".into()) {
                json!({ "dry_run": true, "freed_bytes": 9, "details": dead }).to_string()
            } else {
                r#"{"freed_bytes":2097152,"details":[{"what":"images/x.ext4","reason":"unreferenced","bytes":2097152}]}"#
                    .to_owned()
            })
        },
    );
    t
}

/// What it had removed: `rm` ids, and `sweep`.
fn removed(t: &TestEnv) -> Vec<String> {
    (t.runner.calls().iter().map(engine_args))
        .filter_map(|a| match a.get(1)?.as_str() {
            "rm" => Some(a[2].clone()),
            "prune" if !a.contains(&"--dry-run".into()) => {
                assert_eq!(a[2..], ["--keep-expired", "--keep-stale", "--json"]);
                Some("sweep".to_owned())
            }
            _ => None,
        })
        .collect()
}

#[test]
fn only_the_dead_ones_of_propels_modules() {
    let dead = |id: &str| json!({ "what": id, "reason": "expired", "bytes": 1 });
    let t = idle(json!([dead("snp_box"), dead("snp_ci")]));
    let o = t.run(&["prune"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(removed(&t), ["snp_box", "sweep"]);
    assert!(o.out.contains("✓  Removed 1 snapshot (702 MiB)\n"), "{}", o.out);
    assert!(
        o.err
            .contains("'propel prune --all' also removes the 1 snapshot that can be made again (700 MiB)"),
        "{}",
        o.err
    );
    assert!(
        o.err
            .contains("1 other stays: nightly. Propel doesn't know that it can be made again"),
        "{}",
        o.err
    );
    // Woken, if it slept.
    assert_eq!(t.runner.engine_calls()[0], "connect --json");
}

#[test]
fn all_that_no_server_uses() {
    let t = idle(json!([]));
    let v = t.run(&["prune", "--all", "--json"]).json();
    assert_eq!(
        v,
        json!({ "schema": "propel.prune/v1", "removed": ["snp_box", "snp_dev"], "freed_bytes": 1402_u64 << 20, "in_use": [], "left": ["snp_ci"] })
    );
    assert_eq!(removed(&t), ["snp_box", "snp_dev", "sweep"]);

    let t = TestEnv::new();
    let (servers, snapshots) = three_servers();
    t.awake(servers, snapshots);
    let o = t.run(&["prune", "--all"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(removed(&t), ["sweep"]);
    assert!(o.out.contains("Nothing to remove"), "{}", o.out);
    assert!(o.err.contains("Servers still use 2 snapshots"), "{}", o.err);
}

/// Between looking and removing.
#[test]
fn others_are_faster() {
    let t = idle(json!([]));
    t.runner.on(
        |c| engine_args(c).get(1).is_some_and(|a| a == "rm"),
        |c| {
            let code = if engine_args(c)[2] == "snp_box" {
                "in_use"
            } else {
                "not_found"
            };
            Output::failed(
                2,
                format!(r#"{{"error":{{"code":"{code}","message":"m","details":{{"kind":"snapshot"}}}}}}"#),
            )
        },
    );
    let v = t.run(&["prune", "--all", "--json"]).json();
    assert_eq!((&v["removed"], &v["in_use"]), (&json!([]), &json!(["snp_box"])));
    let o = t.run(&["prune", "--all"]);
    assert!(o.out.contains("Removed leftovers (2 MiB)"), "{}", o.out);
    t.runner.on(
        |c| engine_args(c).get(1).is_some_and(|a| a == "rm"),
        |_| Output::failed(1, r#"{"error":{"code":"internal","message":"m"}}"#),
    );
    assert_eq!(t.run(&["prune", "--all"]).code, 1);
}

/// The runtime is still at work on a snapshot.
#[test]
fn a_busy_store_is_waited_for() {
    use super::{PATIENCE, patiently};
    use crate::error::Error;
    use std::cell::Cell;
    use std::time::Duration;
    let busy = || Error::new("in_use", "store \"/x\" is in use").with_details(json!({ "kind": "store" }));
    let tries = Cell::new(0);
    let ask = || {
        tries.set(tries.get() + 1);
        if tries.get() < 2 { Err(busy()) } else { Ok(()) }
    };
    patiently(Duration::from_secs(5), ask).unwrap();
    assert_eq!(tries.get(), 2);
    let e = patiently::<()>(Duration::ZERO, || Err(busy())).unwrap_err();
    assert_eq!(e.message, "Propel is still making or saving a snapshot");
    // Anything else at once.
    let e = patiently::<()>(PATIENCE, || Err(Error::internal("m"))).unwrap_err();
    assert_eq!(e.message, "m");
}

/// Only a snapshot that a server started from just now is "in use" here. Another reason is a failure.
#[test]
fn in_use_for_another_reason_is_an_error() {
    let t = idle(json!([]));
    t.runner.on(
        |c| engine_args(c).get(1).is_some_and(|a| a == "rm"),
        |c| match engine_args(c)[2].as_str() {
            "snp_box" => Output::ok("{}"),
            _ => Output::failed(
                2,
                r#"{"error":{"code":"in_use","message":"m","details":{"kind":"transfer"}}}"#,
            ),
        },
    );
    let o = t.run(&["prune", "--all"]);
    assert_eq!(o.code, 13, "{o:?}");
    // What is gone by then is said.
    assert!(
        o.err.contains("1 snapshot (700 MiB) had been removed by then"),
        "{}",
        o.err
    );
    let details = t.run(&["prune", "--all", "--json"]).err_json()["error"]["details"].clone();
    assert_eq!(
        details,
        json!({ "kind": "transfer", "removed": ["snp_box"], "freed_bytes": 700_u64 << 20 })
    );
}

/// It promises that all it removes can be made again.
#[test]
fn what_cannot_be_made_again_stays() {
    let kept = |id: &str, name: Option<&str>, lifecycle: &str, lineage: Value| {
        json!({ "id": id, "name": name, "lifecycle": lifecycle, "lineage": lineage,
            "guest": { "ports": [{ "guest": 7173 }] }, "bytes": 1 })
    };
    let snapshots = json!([
        // Of a box that somebody played on.
        kept(
            "snp_1",
            Some("box-paper-snap-1"),
            "ephemeral",
            json!({ "kind": "checkpoint" })
        ),
        // The memory of a server in a volume, and that server is gone.
        kept("snp_2", None, "durable", json!({ "kind": "hibernate" })),
        kept("snp_3", None, "ephemeral", json!({ "kind": "tomorrows" })),
        kept("snp_4", Some("nightly"), "ephemeral", json!(null)),
    ]);
    let dead = |id: &str| json!({ "what": id, "reason": "expired", "bytes": 1 });
    let t = idle_with(snapshots, json!([dead("snp_1"), dead("snp_2"), dead("snp_3")]));
    for args in [&["prune"][..], &["prune", "--all"]] {
        let o = t.run(args);
        assert_eq!(o.code, 0, "{o:?}");
        assert!(
            o.err.contains(
                "4 others stay: box-paper-snap-1, snp_2, snp_3, …. Propel doesn't know that they can"
            ),
            "{}",
            o.err
        );
    }
    assert_eq!(removed(&t), ["sweep", "sweep"]);
    let v = t.run(&["prune", "--all", "--json"]).json();
    assert_eq!(v["left"], json!(["snp_1", "snp_2", "snp_3", "snp_4"]));
}

/// The runtime's sweep would take a broken one of another program along.
#[test]
fn another_programs_broken_snapshot_stays() {
    let t = idle(json!([{ "what": "snp_ci", "reason": "lost", "bytes": 1 }]));
    let o = t.run(&["prune", "--all"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(removed(&t), ["snp_box", "snp_dev"]);
    assert!(
        o.err.contains("the snapshot nightly is broken") && o.err.contains("then run 'propel prune' again"),
        "{}",
        o.err
    );
    // A program learns it too.
    let o = t.run(&["prune", "--all", "--json"]);
    assert!(o.json()["removed"].is_array());
    assert!(
        o.err.contains("The leftovers of interrupted work stay too"),
        "{}",
        o.err
    );
    // So does one that can't be read any more.
    let damaged = json!([{ "id": "snp_x", "state": "broken", "error": "manifest: EOF" }]);
    let t = idle_with(
        damaged,
        json!([{ "what": "snp_x", "reason": "broken", "bytes": 1 }]),
    );
    let o = t.run(&["prune"]);
    assert!(o.err.contains("the snapshot snp_x is broken"), "{}", o.err);
    assert!(removed(&t).is_empty());
}

/// It holds nothing, and the runtime removes it some day anyway.
#[test]
fn a_half_removed_snapshot_is_a_leftover() {
    let remains = json!([{ "id": "snp_x", "state": "broken", "error": "no manifest" }]);
    let t = idle_with(
        remains,
        json!([{ "what": "snp_x", "reason": "broken", "detail": "no manifest", "bytes": 1 }]),
    );
    let o = t.run(&["prune"]);
    assert_eq!(removed(&t), ["sweep"]);
    assert!(o.out.contains("Removed leftovers (2 MiB)"), "{}", o.out);
    assert!(!o.err.contains("stay"), "{}", o.err);
}

/// A runtime with layered builds: it makes bases and removes them itself. The sweep may take some.
#[test]
fn the_runtimes_own_are_left_to_it() {
    let base = json!({ "id": "snp_b", "lifecycle": "ephemeral", "base": { "without": [], "with": [] },
        "hot_state": "present", "bytes": 5_u64 << 20,
        "artifacts": { "mem": { "bytes": 4_u64 << 20 } } });
    let gone = json!([{ "what": "snp_b", "reason": "superseded", "bytes": 5_u64 << 20 }]);
    let t = idle_with(json!([]), gone.clone());
    t.runner.on_engine("connect", |_| {
        Output::ok(
            r#"{"api":1,"running":true,"endpoint":"unix:/r/propel.sock","engine":{"version":"0.4.0","build_id":"b"},"features":["snapshots.layers"]}"#,
        )
    });
    t.runner.on(
        |c| engine_args(c)[..] == ["snapshots", "ls", "--bases", "--json"],
        move |_| Output::ok(json!([base]).to_string()),
    );
    t.runner.on(
        |c| engine_args(c).contains(&"--keep-stale".into()),
        move |_| Output::ok(json!({ "freed_bytes": 5_u64 << 20, "details": gone }).to_string()),
    );
    let o = t.run(&["prune", "--all"]);
    assert_eq!(removed(&t), ["sweep"]);
    assert!(!o.err.contains("stay"), "{}", o.err);
    // Of the disk, without the copy in memory.
    assert!(o.out.contains("Removed leftovers (1 MiB)"), "{}", o.out);
}

#[test]
fn no_runtime_no_snapshots() {
    let t = TestEnv::new();
    let o = t.run(&["prune"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.out.contains("Nothing to remove"), "{}", o.out);
    assert_eq!(t.run(&["prune", "--json"]).json()["removed"], json!([]));
}
