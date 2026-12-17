//! What a release publishes, checked against what reads it: scripts/cli-manifest.sh's cli.json
//! (`propel update cli`) and SHA256SUMS (the installers), the release targets every file names,
//! and the committed release key.

use propel::ctx::{Os, Platform};
use propel::testkit::ENGINE_TARGETS as TARGETS;
#[cfg(unix)]
use propel::testkit::sha256;
use std::collections::BTreeSet;
use std::path::Path;
#[cfg(unix)]
use std::process::Command;

fn repo_text(name: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(name)).unwrap()
}

/// The release targets are written down in several places; they all name the same four.
#[test]
fn every_release_target_list_agrees() {
    let want: BTreeSet<&str> = TARGETS.into_iter().collect();

    // What `propel` downloads for each supported machine.
    let mut supported = BTreeSet::new();
    for os in [Os::Linux, Os::Macos, Os::Windows] {
        for arch in ["x86_64", "aarch64"] {
            let p = Platform {
                os,
                arch: arch.to_owned(),
            };
            if let Ok(t) = p.static_target() {
                supported.insert(t);
            }
        }
    }
    assert_eq!(
        supported.iter().map(String::as_str).collect::<BTreeSet<_>>(),
        want,
        "ctx.rs static_target"
    );

    // release.yml's build matrix.
    let release = repo_text(".github/workflows/release.yml");
    let built: BTreeSet<&str> = release
        .lines()
        .filter_map(|l| l.trim().strip_prefix("- { target: "))
        .map(|l| l.split(',').next().unwrap().trim())
        .collect();
    assert_eq!(built, want, "release.yml's matrix");

    // scripts/cli-manifest.sh's `targets=(…)`.
    let script = repo_text("scripts/cli-manifest.sh");
    let listed: BTreeSet<&str> = script
        .lines()
        .find_map(|l| l.strip_prefix("targets=("))
        .unwrap()
        .trim_end_matches(')')
        .split_whitespace()
        .collect();
    assert_eq!(listed, want, "cli-manifest.sh");

    // The installers: install.sh builds `$arch-unknown-linux-musl` for both Linux arches.
    let sh = repo_text("install.sh");
    assert!(sh.contains("echo \"$arch-unknown-linux-musl\""), "install.sh");
    assert!(sh.contains("echo aarch64-apple-darwin"), "install.sh");
    assert!(
        repo_text("install.ps1").contains("$Target = 'x86_64-pc-windows-msvc'"),
        "install.ps1"
    );
}

#[cfg(unix)]
fn script(dir: &Path, version: &str) -> std::process::Output {
    Command::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/cli-manifest.sh"))
        .arg(dir)
        .arg(version)
        .output()
        .unwrap()
}

#[cfg(unix)]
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
    let text = repo_text(".github/minisign.pub");
    assert!(text.starts_with("untrusted comment: "));
    let key = text.lines().nth(1).unwrap();
    minisign_verify::PublicKey::from_base64(key).unwrap();
}
