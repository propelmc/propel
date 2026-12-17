//! What the binary and installer tests share: running a built `propel` against a `TestEnv`.

#![allow(dead_code, reason = "each test binary uses a part")]

use propel::testkit::{ENGINE_TARGETS, TestEnv, sha256};
use std::path::PathBuf;
use std::process::{Command, Output};

/// `propel` with a clean environment: `<dir>/home`, `<dir>/root`, `PATH` = `<dir>/path` and
/// the system directories, every hook pointing at `t`.
pub fn propel(t: &TestEnv) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_propel"));
    clean_env(t, &mut c);
    c
}

/// `c`'s environment: only what `t` and the platform need, with the debug build's hooks.
pub fn clean_env(t: &TestEnv, c: &mut Command) {
    let key = t.dir.path().join("minisign.pub");
    std::fs::write(&key, &t.keys.public).unwrap();
    let mut path = vec![t.path_dir()];
    if cfg!(unix) {
        path.extend([PathBuf::from("/usr/bin"), PathBuf::from("/bin")]);
    } else if let Some(p) = std::env::var_os("PATH") {
        path.extend(std::env::split_paths(&p));
    }
    c.env_clear()
        .env("PATH", std::env::join_paths(path).unwrap())
        .env("HOME", t.dir.path().join("home"))
        .env("PROPEL_HOME", t.root().path())
        .env("PROPEL_FAKE_RELEASES", t.server.url(""))
        .env("PROPEL_FAKE_PUBKEY", &key)
        .env("PROPEL_FAKE_SYSROOT", t.sysroot());
    // LLVM_PROFILE_FILE: `cargo llvm-cov` counts what the binary runs too.
    for k in [
        "LLVM_PROFILE_FILE",
        "SYSTEMROOT",
        "SYSTEMDRIVE",
        "WINDIR",
        "PROCESSOR_ARCHITECTURE",
        "APPDATA",
        "PROGRAMDATA",
        "TEMP",
        "TMP",
        "COMSPEC",
        "LOCALAPPDATA",
        "USERPROFILE",
        "PATHEXT",
        "PSModulePath",
    ] {
        if let Some(v) = std::env::var_os(k) {
            c.env(k, v);
        }
    }
}

pub fn run(c: &mut Command, args: &[&str]) -> (i32, String, String) {
    let Output {
        status,
        stdout,
        stderr,
    } = c.args(args).output().unwrap();
    (
        status.code().unwrap_or(-1),
        String::from_utf8_lossy(&stdout).into_owned(),
        String::from_utf8_lossy(&stderr).into_owned(),
    )
}

/// Engine `version` for macOS, as a shell script answering the machine CLI.
pub fn publish_script_engine(t: &TestEnv, version: &str) {
    let script = format!(
        r#"#!/bin/sh
case "$1" in
version) echo '{{"version":"{version}","build_id":"b-{version}","api":1}}' ;;
setup) echo 'Downloading assets' >&2; echo '{{"schema":"propel.setup/v1","system":{{"restart_pending":false}}}}' ;;
connect) echo '{{"api":1,"running":false,"endpoint":"x","token_file":null,"engine":{{"version":"{version}","build_id":"b-{version}"}},"backend":null,"features":[]}}' ;;
doctor) echo '{{"schema":"propel.doctor/v1","ok":true,"checks":[]}}' ;;
*) echo '{{"error":{{"code":"internal","message":"unexpected propel-engine '"$1"'"}}}}' >&2; exit 1 ;;
esac
"#
    );
    let target = "aarch64-apple-darwin";
    let file = format!("propel-engine-{target}");
    t.server
        .publish("propelmc/engine", version, &file, script.clone().into_bytes());
    let m = serde_json::json!({
        "schema_version": 1, "version": version, "build_id": format!("b-{version}"), "api": 1,
        "targets": { target: { "file": file, "sha256": sha256(script.as_bytes()) } },
    });
    t.server.publish_signed(
        &t.keys,
        "propelmc/engine",
        version,
        "engine.json",
        serde_json::to_vec(&m).unwrap(),
        true,
    );
}

/// This build of `propel` published as front door release `version` for every target.
pub fn publish_this_propel(t: &TestEnv, version: &str) {
    publish_propel(t, version, &std::fs::read(env!("CARGO_BIN_EXE_propel")).unwrap());
}

/// `bin` published as front door release `version` (the latest) for every target, with
/// `cli.json` and `SHA256SUMS`, each signed with `t`'s key. On Unix both are what the release
/// workflow's scripts/cli-manifest.sh writes, so the installers and `propel update cli` are
/// tested against the real format.
pub fn publish_propel(t: &TestEnv, version: &str, bin: &[u8]) {
    let dir = tempfile::tempdir().unwrap();
    let mut assets = vec![];
    for target in ENGINE_TARGETS {
        let file = if target.contains("windows") {
            format!("propel-{target}.exe")
        } else {
            format!("propel-{target}")
        };
        std::fs::write(dir.path().join(&file), bin).unwrap();
        assets.push(file);
    }
    if cfg!(unix) {
        let o = std::process::Command::new(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/cli-manifest.sh"),
        )
        .arg(dir.path())
        .arg(version)
        .output()
        .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    } else {
        let mut sums = String::new();
        let mut targets = serde_json::Map::new();
        for (target, file) in ENGINE_TARGETS.iter().zip(&assets) {
            sums.push_str(&format!("{}  {file}\n", sha256(bin)));
            targets.insert(
                (*target).to_owned(),
                serde_json::json!({ "file": file, "sha256": sha256(bin) }),
            );
        }
        let m = serde_json::json!({ "schema_version": 1, "version": version, "targets": targets });
        std::fs::write(dir.path().join("SHA256SUMS"), sums).unwrap();
        std::fs::write(dir.path().join("cli.json"), serde_json::to_vec(&m).unwrap()).unwrap();
    }
    for f in &assets {
        t.server.publish("propelmc/propel", version, f, bin.to_vec());
    }
    for f in ["SHA256SUMS", "cli.json"] {
        let body = std::fs::read(dir.path().join(f)).unwrap();
        t.server
            .publish_signed(&t.keys, "propelmc/propel", version, f, body, true);
    }
    let assets: Vec<&str> = assets.iter().map(String::as_str).collect();
    t.server.latest("propelmc/propel", version, &assets);
}

/// The key line of a `minisign.pub` file.
pub fn key_line(public: &str) -> String {
    public.lines().nth(1).unwrap().trim().to_owned()
}
