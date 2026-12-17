//! What a release publishes, checked against what reads it: scripts/cli-manifest.sh's cli.json
//! (`propel update cli`) and SHA256SUMS (the installers), and the committed release key.

#![cfg(unix)]

use propel::testkit::sha256;
use std::path::Path;
use std::process::Command;

const TARGETS: [&str; 4] = [
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
];

fn script(dir: &Path, version: &str) -> std::process::Output {
    Command::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/cli-manifest.sh"))
        .arg(dir)
        .arg(version)
        .output()
        .unwrap()
}

#[test]
fn cli_manifest_is_what_propel_reads() {
    let d = tempfile::tempdir().unwrap();
    for t in TARGETS {
        let file = if t.contains("windows") {
            format!("propel-{t}.exe")
        } else {
            format!("propel-{t}")
        };
        std::fs::write(d.path().join(file), t).unwrap();
    }
    let o = script(d.path(), "1.2.3");
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let m = propel::manifest::parse_cli(&std::fs::read(d.path().join("cli.json")).unwrap()).unwrap();
    assert_eq!(m.version, "1.2.3");
    assert_eq!(m.targets.keys().map(String::as_str).collect::<Vec<_>>().len(), 4);
    for t in TARGETS {
        assert_eq!(m.targets[t].sha256, sha256(t.as_bytes()));
    }
    assert_eq!(
        m.targets["x86_64-pc-windows-msvc"].file,
        "propel-x86_64-pc-windows-msvc.exe"
    );
    let sums = std::fs::read_to_string(d.path().join("SHA256SUMS")).unwrap();
    assert_eq!(sums.lines().count(), 4);
    assert!(sums.contains(&format!(
        "{}  propel-aarch64-apple-darwin\n",
        sha256(b"aarch64-apple-darwin")
    )));

    assert!(
        !script(d.path(), "v1.2.3").status.success(),
        "a tag isn't a version"
    );
    std::fs::remove_file(d.path().join("propel-aarch64-apple-darwin")).unwrap();
    let o = script(d.path(), "1.2.4");
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("propel-aarch64-apple-darwin is missing"));
}

#[test]
fn the_release_key_is_a_minisign_key() {
    let text =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/minisign.pub")).unwrap();
    assert!(text.starts_with("untrusted comment: "));
    let key = text.lines().nth(1).unwrap();
    minisign_verify::PublicKey::from_base64(key).unwrap();
}
