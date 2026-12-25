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
    for name in ["dev-0123456789ab", "dev-0123456789ab-next"] {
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
    let of = |v| serde_json::from_value::<Snapshot>(v).unwrap().owner();
    let companion = json!({ "ports": [{ "guest": 7173 }] });
    assert_eq!(of(json!({ "name": "box-paper" })), Some("box"));
    assert_eq!(of(json!({ "name": "dev-l1-abc" })), Some("dev"));
    assert_eq!(of(json!({ "name": null, "guest": companion })), Some("dev"));
    assert_eq!(of(json!({ "name": "mine", "guest": companion })), None);
    assert_eq!(of(json!({ "id": "snp_1" })), None);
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
        disk(json!({ "bytes": 2100, "hot_state": "absent", "artifacts": mem })),
        2100
    );
}
