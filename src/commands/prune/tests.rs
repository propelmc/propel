use crate::process::Output;
use crate::testkit::{TestEnv, engine_args, three_servers};
use serde_json::{Value, json};

/// Nothing runs, of each owner there is a snapshot, and `dead` is what the runtime would prune.
fn idle(dead: Value) -> TestEnv {
    let t = TestEnv::new();
    let (_, snapshots) = three_servers();
    t.awake(json!([]), snapshots);
    t.runner.on(
        |c| engine_args(c).starts_with(&["snapshots".into(), "prune".into()]),
        move |c| {
            Output::ok(if engine_args(c).contains(&"--dry-run".into()) {
                json!({ "dry_run": true, "freed_bytes": 9, "details": dead }).to_string()
            } else {
                r#"{"freed_bytes":2097152}"#.to_owned()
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
    // Woken, if it slept.
    assert_eq!(t.runner.engine_calls()[0], "connect --json");
}

#[test]
fn all_that_no_server_uses() {
    let t = idle(json!([]));
    let v = t.run(&["prune", "--all", "--json"]).json();
    assert_eq!(
        v,
        json!({ "schema": "propel.prune/v1", "removed": ["snp_box", "snp_dev"], "freed_bytes": 1402_u64 << 20, "in_use": [] })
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

/// The runtime's sweep would take a broken one of another program along.
#[test]
fn another_programs_broken_snapshot_stays() {
    let t = idle(json!([{ "what": "snp_ci", "reason": "lost", "bytes": 1 }]));
    let o = t.run(&["prune", "--all"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(removed(&t), ["snp_box", "snp_dev"]);
    assert!(
        o.err.contains("the snapshot nightly of another program"),
        "{}",
        o.err
    );
}

#[test]
fn no_runtime_no_snapshots() {
    let t = TestEnv::new();
    let o = t.run(&["prune"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.out.contains("Nothing to remove"), "{}", o.out);
    assert_eq!(t.run(&["prune", "--json"]).json()["removed"], json!([]));
}
