use super::*;
use serde_json::json;

fn server(v: serde_json::Value) -> Server {
    serde_json::from_value(v).unwrap()
}

#[test]
fn a_servers_owner() {
    let of = |v| server(v).owner().map(str::to_owned);
    assert_eq!(
        of(json!({ "owner": "ci", "name": "dev-0123456789ab" })),
        Some("ci".into())
    );
    for end in ["", "-next", "-shop", "-shop-next"] {
        let name = format!("dev-0123456789ab{end}");
        assert_eq!(of(json!({ "name": name })), Some("dev".into()));
    }
    // A person's name for one.
    for name in ["dev-server", "dev-0123456789abc", "dev-0123456789xy", "lab"] {
        assert_eq!(of(json!({ "name": name })), None, "{name}");
    }
    assert_eq!(
        of(json!({ "name": "lab", "snapshot_name": "box-paper" })),
        Some("box".into())
    );
    assert_eq!(of(json!({ "snapshot_name": "dev-l1-abc" })), Some("dev".into()));
    assert_eq!(of(json!({ "id": "ins_1" })), None);
    assert!(server(json!({ "owner": "host" })).is_ours());
    assert!(!server(json!({ "owner": "ci" })).is_ours());
}

#[test]
fn a_snapshots_owner() {
    let of = |mut v: serde_json::Value| {
        v["lifecycle"] = "ephemeral".into();
        serde_json::from_value::<Snapshot>(v).unwrap().owner()
    };
    let companion = json!({ "ports": [{ "guest": 7173 }] });
    assert_eq!(of(json!({ "name": "box-paper" })), Some("box"));
    for name in ["dev-l1-abc", "dev-0123456789abcdef"] {
        assert_eq!(of(json!({ "name": name })), Some("dev"), "{name}");
    }
    // A person's name for one.
    for name in [
        "dev-nightly",
        "dev-0123456789ab",
        "dev-0123456789abcdefg",
        "dev-0123456789abcdef-snap-1",
    ] {
        assert_eq!(of(json!({ "name": name })), None, "{name}");
    }
    assert_eq!(of(json!({ "name": null, "guest": companion })), Some("dev"));
    assert_eq!(of(json!({ "name": "mine", "guest": companion })), None);
    assert_eq!(of(json!({ "id": "snp_1" })), None);
}

/// Such a snapshot stays, whatever it is called: `prune` can't get it back.
#[test]
fn a_snapshot_that_cannot_be_made_again_is_nobodys() {
    let of = |v| serde_json::from_value::<Snapshot>(v).unwrap().owner();
    let layer = "dev-l1-0123456789abcdef";
    let taken = |name: Option<&str>, kind: &str| {
        of(
            json!({ "name": name, "lifecycle": "ephemeral", "lineage": { "kind": kind },
            "guest": { "ports": [{ "guest": 7173 }] } }),
        )
    };
    // Dev takes this one of a server that nobody has been on.
    assert_eq!(taken(Some(layer), "checkpoint"), Some("dev"));
    // A person took these of a server, by the names that the runtime gives them.
    assert_eq!(taken(Some("box-paper-1.21.11-snap-1"), "checkpoint"), None);
    assert_eq!(taken(Some(&format!("{layer}-snap-1")), "checkpoint"), None);
    assert_eq!(taken(Some("dev-0123456789abcdef-snap-1"), "checkpoint"), None);
    assert_eq!(taken(None, "checkpoint"), None);
    // What a sleeping server had in memory.
    assert_eq!(taken(None, "hibernate"), None);
    // Kinds that aren't known yet.
    assert_eq!(taken(Some(layer), "moved"), None);
    for lifecycle in [json!("durable"), json!("kept"), json!(null)] {
        assert_eq!(of(json!({ "name": "box-paper", "lifecycle": lifecycle })), None);
    }
    // The runtime's own.
    let base = json!({ "without": [], "with": [] });
    assert_eq!(
        of(json!({ "id": "snp_1", "lifecycle": "ephemeral", "base": base })),
        Some(RUNTIME)
    );
}

#[test]
fn what_takes_a_servers_place() {
    let s = |id: &str, name: Option<&str>, owner: Option<&str>| {
        server(json!({ "id": id, "name": name, "owner": owner }))
    };
    let lab = s("1", Some("lab"), Some("box"));
    assert!(s("2", Some("lab"), Some("box")).replaces(&lab));
    assert!(!s("1", Some("lab"), Some("box")).replaces(&lab), "the same one");
    assert!(!s("2", Some("lab"), Some("ci")).replaces(&lab));
    assert!(!s("2", Some("lab-2"), Some("box")).replaces(&lab));
    // Without a name.
    assert!(!s("2", None, None).replaces(&s("1", None, None)));
    // A session's servers take turns.
    let dev = s("1", Some("dev-0123456789ab"), None);
    assert!(s("2", Some("dev-0123456789ab-next"), None).replaces(&dev));
    assert!(!s("2", Some("dev-0123456789ac"), None).replaces(&dev));
}

/// A session's server was there before the next one, and stays when that one can't be made.
#[test]
fn an_older_server_takes_nobodys_place() {
    let s = |id: &str, name: &str, at: &str| server(json!({ "id": id, "name": name, "created_at": at }));
    let (dev, next) = ("dev-0123456789ab", "dev-0123456789ab-next");
    // The runtime leaves out zeros at the end.
    for (older, newer) in [
        ("2026-12-25T03:00:09.9Z", "2026-12-25T03:00:10Z"),
        ("2026-12-25T03:00:10Z", "2026-12-25T03:00:10.5Z"),
        ("2026-12-25T03:00:10.5Z", "2026-12-25T03:00:10.512Z"),
    ] {
        assert!(!s("1", dev, older).replaces(&s("2", next, newer)), "{older}");
        assert!(s("2", next, newer).replaces(&s("1", dev, older)), "{newer}");
    }
    // After a checkpoint the same server goes on.
    let at = "2026-12-25T03:00:10.5Z";
    assert!(s("2", dev, at).replaces(&s("1", dev, at)));
}

#[test]
fn what_is_lost_with_servers() {
    let s = |name: &str| server(json!({ "name": name }));
    let (a, b, lab) = (s("dev-0123456789ab"), s("dev-ba9876543210"), s("lab"));
    assert_eq!(loss(std::slice::from_ref(&lab)), None);
    assert_eq!(
        loss(std::slice::from_ref(&a)).unwrap(),
        "What changed in its world since the last reload is lost."
    );
    assert_eq!(
        loss(&[lab, a, b]).unwrap(),
        "What changed in the world of dev-0123456789ab and dev-ba9876543210 since the last reload is lost."
    );
}

#[test]
fn sizes() {
    for (bytes, text) in [
        (0, "0 MiB"),
        (1, "1 MiB"),
        (700 << 20, "700 MiB"),
        (1023 << 20, "1023 MiB"),
        (1 << 30, "1.0 GiB"),
        (1536 << 20, "1.5 GiB"),
        (2_047 << 20, "2.0 GiB"),
    ] {
        assert_eq!(size(bytes), text);
    }
}

#[test]
fn a_copy_in_memory_takes_no_disk() {
    let disk = |v| serde_json::from_value::<Snapshot>(v).unwrap().disk_bytes();
    let mem = json!({ "mem": { "bytes": 2000 } });
    assert_eq!(
        disk(json!({ "bytes": 2100, "hot_state": "present", "artifacts": mem })),
        100
    );
    assert_eq!(
        disk(json!({ "bytes": 2100, "hot_state": "missing", "artifacts": mem })),
        2100
    );
    // On a Mac the copy is a file on the disk, and `bytes` has what it really takes there.
    for (kind, size) in [("hugetlbfs", 100), ("disk", 2100)] {
        let mem = json!({ "mem": { "bytes": 2000, "tiers": { "hot": { "kind": kind } } } });
        assert_eq!(
            disk(json!({ "bytes": 2100, "hot_state": "present", "artifacts": mem })),
            size
        );
    }
}
