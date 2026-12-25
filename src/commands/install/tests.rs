use super::*;
use crate::ctx::Os;
use crate::process::Output;
use crate::testkit::{TestEnv, installed, write_exe};

/// Engine 0.2.0 and dev 0.1.0 (needing 0.2.0) published as latest; a working engine and sudo.
fn published() -> TestEnv {
    let t = TestEnv::new();
    t.publish_engine("0.2.0", 1, true);
    t.publish_module("dev", "0.1.0", 1, "0.2.0", true);
    t.engine_ok();
    t.fake_tool("sudo");
    t
}

fn module_bin(t: &TestEnv, version: &str) -> PathBuf {
    t.root().module_version_dir("dev", version).join("bin/propel-dev")
}

#[test]
fn specs() {
    assert_eq!(
        parse_spec("dev").unwrap(),
        Spec {
            known: manifest::known("dev").unwrap(),
            version: None
        }
    );
    assert_eq!(parse_spec("dev@0.1.0").unwrap().version.as_deref(), Some("0.1.0"));
    assert_eq!(
        parse_spec("dev@v0.1.0").unwrap().version.as_deref(),
        Some("0.1.0")
    );
    assert!(
        parse_spec("dev@latest")
            .unwrap_err()
            .message
            .contains("not a version")
    );
    let e = parse_spec("engine").unwrap_err();
    assert!(e.message.contains("not a module") && e.hint.unwrap().contains("'propel update runtime'"));
    let e = parse_spec("devv").unwrap_err();
    assert_eq!(e.hint.as_deref(), Some("The modules you can install: dev, box"));
    assert_eq!(
        parse_spec("box@0.1.0").unwrap(),
        Spec {
            known: manifest::known("box").unwrap(),
            version: Some("0.1.0".into())
        }
    );
    // `run` is the alias for `box run`, not a module of its own.
    let e = parse_spec("run").unwrap_err();
    assert_eq!(e.code, "invalid_argument");
    assert!(
        e.message.contains("`propel run` is short for `propel box run`"),
        "{}",
        e.message
    );
    assert_eq!(e.hint.as_deref(), Some("Run 'propel install box' to install it"));
    // Propel Host is reserved, not released.
    let e = parse_spec("host").unwrap_err();
    assert_eq!(e.code, "not_found");
    assert_eq!(e.message, "Propel Host isn't available yet");
}

#[test]
fn fresh_install_on_linux_with_sudo() {
    let t = published();
    let o = t.run(&["install", "dev", "--yes"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.out.contains("✓  Propel runtime 0.2.0"), "{}", o.out);
    assert!(o.out.contains("✓  Propel runtime set up"), "{}", o.out);
    assert!(o.out.contains("✓  Propel Dev 0.1.0 installed"), "{}", o.out);
    assert!(o.err.contains("Next: 'propel dev --help'"));
    assert!(o.out.ends_with("\n\n"));
    assert!(!format!("{o:?}").contains("propel-engine"));
    let s = t.state();
    let e = s.engine.as_ref().unwrap();
    assert_eq!(
        (e.active.as_str(), e.previous.as_deref(), e.api),
        ("0.2.0", None, 1)
    );
    assert!(e.linux_system_installed);
    assert_eq!(e.provisioned.as_deref(), Some("0.2.0"));
    let m = &s.modules["dev"];
    assert_eq!(
        (m.version.as_str(), m.entry.as_str(), m.doctor),
        ("0.1.0", "bin/propel-dev", true)
    );
    assert_eq!(m.engine.min, "0.2.0");
    assert_eq!(s.cli.as_ref().unwrap().version, "0.1.0");
    assert!(module_bin(&t, "0.1.0").is_file());
    assert!(
        t.root()
            .module_version_dir("dev", "0.1.0")
            .join("lib/app.jar")
            .is_file()
    );
    assert!(crate::fsx::is_executable(
        &t.root().engine_exe("0.2.0", &t.platform)
    ));
    assert_eq!(
        t.runner.engine_calls(),
        [
            "sudo ",
            "sudo setup --json",
            "version --json",
            "connect --json --no-start"
        ]
    );
    assert!(t.runner.calls()[0].inherit, "sudo -v gets the terminal");
    // Staging is empty again.
    assert_eq!(
        std::fs::read_dir(t.root().staging())
            .map(|d| d.count())
            .unwrap_or(0),
        0
    );
}

#[test]
fn installs_as_root_without_sudo_and_with_ci() {
    let mut t = published();
    t.euid = Some(0);
    t.ci = true;
    let o = t.run(&["install", "dev"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(t.runner.engine_calls()[0], "setup --json --ci");
    assert!(t.prompt.asked().is_empty());
}

#[test]
fn asks_before_sudo() {
    let mut t = published();
    t.interactive = true;
    t.prompt.answer(Some(true));
    let o = t.run(&["install", "dev"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(t.prompt.asked(), ["Continue with sudo?"]);
    assert!(
        o.err
            .contains("Propel needs root permission once to set up its Linux service and KVM access.")
    );

    let mut t = published();
    t.interactive = true;
    t.prompt.answer(Some(false));
    let o = t.run(&["install", "dev"]);
    // Declining is propel-dev's `⚠ Cancelled` (exit 130), not an error.
    assert_eq!(o.code, 130, "{o:?}");
    assert!(o.err.ends_with("  ⚠  Cancelled\n"), "{}", o.err);
    assert!(!o.err.contains("✗"), "{}", o.err);
    assert!(t.state().modules.is_empty());
    assert!(!t.root().module_dir("dev").join("0.1.0").exists());
    assert!(
        !t.root().engine_dir("0.2.0").exists(),
        "the new engine is removed again"
    );
}

#[test]
fn non_interactive_without_yes_needs_yes() {
    let t = published();
    let o = t.run(&["install", "dev"]);
    assert_eq!(o.code, 14);
    assert!(o.err.contains("--yes"), "{}", o.err);
    assert_eq!(t.state(), crate::state::Installed::default());
}

#[test]
fn sudo_missing_or_refusing() {
    let t = TestEnv::new();
    t.publish_engine("0.2.0", 1, true);
    t.publish_module("dev", "0.1.0", 1, "0.2.0", true);
    t.engine_ok();
    let o = t.run(&["install", "dev", "--yes"]);
    assert_eq!(o.code, 13);
    assert!(o.err.contains("sudo isn't installed"), "{}", o.err);

    let t = published();
    t.runner.on(|c| c.args == ["-v"], |_| Output::failed(1, ""));
    let o = t.run(&["install", "dev", "--yes"]);
    assert!(o.err.contains("sudo didn't grant it"), "{}", o.err);
}

#[test]
fn macos_and_windows_set_up_without_sudo() {
    let t = TestEnv::new().with_os(Os::Macos);
    t.publish_engine("0.2.0", 1, true);
    t.publish_module("dev", "0.1.0", 1, "0.2.0", true);
    t.engine_ok();
    let o = t.run(&["install", "dev"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(
        o.err
            .contains("Setting up the Propel runtime (the first time downloads about 200 MB)…")
    );
    assert!(
        o.err.contains("  Downloading assets…\n"),
        "progress is streamed: {}",
        o.err
    );
    assert_eq!(t.runner.engine_calls()[0], "setup --json");
    let e = t.state().engine.unwrap();
    assert!(!e.linux_system_installed);
    assert_eq!(e.provisioned.as_deref(), Some("0.2.0"));

    let t = TestEnv::new().with_os(Os::Windows);
    t.publish_engine("0.2.0", 1, true);
    t.publish_module("dev", "0.1.0", 1, "0.2.0", true);
    t.engine_ok();
    let o = t.run(&["install", "dev"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(t.state().modules["dev"].entry, "bin/propel-dev.cmd");
    assert!(
        t.root()
            .module_version_dir("dev", "0.1.0")
            .join("bin/propel-dev.cmd")
            .is_file()
    );
    assert!(
        t.root()
            .engine_exe("0.2.0", &t.platform)
            .ends_with("propel-engine.exe")
    );
}

#[test]
fn keeps_a_satisfying_engine() {
    let t = published();
    let mut s = installed(None, &[]);
    s.engine = Some(t.managed_engine("0.2.0"));
    t.save_state(&s);
    t.system_engine("0.2.0");
    t.publish_engine("0.3.0", 1, true);
    let o = t.run(&["install", "dev"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(t.state().engine.unwrap().active, "0.2.0");
    assert!(
        !t.server.requests().iter().any(|r| r.contains("engine.json")),
        "{:?}",
        t.server.requests()
    );
    assert!(!t.runner.engine_calls().iter().any(|c| c.contains("setup")));
}

#[test]
fn repairs_an_unprovisioned_host() {
    let t = published();
    let mut s = installed(None, &[]);
    s.engine = Some(t.managed_engine("0.2.0"));
    t.save_state(&s);
    // The service runs another version: set up again (no download).
    t.system_engine("0.1.9");
    let o = t.run(&["install", "dev", "--yes"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(t.runner.engine_calls().contains(&"sudo setup --json".to_owned()));
    assert!(!t.server.requests().iter().any(|r| r.contains("engine.json")));
}

#[test]
fn reinstalls_a_missing_engine_binary() {
    let t = published();
    let mut s = installed(None, &[]);
    s.engine = Some(t.managed_engine("0.2.0"));
    t.save_state(&s);
    t.system_engine("0.2.0");
    std::fs::remove_file(t.root().engine_exe("0.2.0", &t.platform)).unwrap();
    let o = t.run(&["install", "dev"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(t.root().engine_exe("0.2.0", &t.platform).is_file());
    assert!(
        t.server
            .requests()
            .contains(&"/propelmc/engine/releases/download/v0.2.0/engine.json".to_owned())
    );
}

#[test]
fn upgrades_when_required_and_keeps_one_previous() {
    let t = published();
    let mut s = installed(None, &[]);
    s.engine = Some(t.managed_engine("0.2.0"));
    s.engine.as_mut().unwrap().previous = Some("0.1.0".into());
    write_exe(&t.root().engine_exe("0.1.0", &t.platform), "");
    t.save_state(&s);
    t.publish_engine("0.3.0", 1, true);
    t.publish_module("dev", "0.2.0", 1, "0.3.0", true);
    let o = t.run(&["install", "dev", "--yes", "--json"]);
    assert_eq!(o.code, 0, "{o:?}");
    let v = o.json();
    assert_eq!(v["schema"], "propel.install/v1");
    let m = &v["modules"][0];
    assert_eq!(
        (m["name"].as_str(), m["version"].as_str()),
        (Some("dev"), Some("0.2.0"))
    );
    assert_eq!(m["runtime"], m["engine"]);
    assert_eq!(m["engine"]["changed"], true);
    assert_eq!(m["engine"]["version"], "0.3.0");
    assert_eq!(m["engine"]["previous"], "0.2.0");
    assert_eq!(m["engine"]["setup"]["schema"], "propel.setup/v1");
    let e = t.state().engine.unwrap();
    assert_eq!(
        (e.active.as_str(), e.previous.as_deref()),
        ("0.3.0", Some("0.2.0"))
    );
    assert!(!t.root().engine_dir("0.1.0").exists(), "older engines are pruned");
    assert!(t.root().engine_dir("0.2.0").exists());
}

#[test]
fn api_conflicts_are_refused() {
    let t = published();
    let mut s = installed(None, &[]);
    t.installed_module(&mut s, "host", "1.0.0", "1.0.0");
    s.modules.get_mut("host").unwrap().engine.api = 2;
    t.save_state(&s);
    let o = t.run(&["install", "dev", "--yes"]);
    assert_eq!(o.code, 14);
    assert!(
        o.err.contains("Propel Host needs Propel runtime API 2"),
        "{}",
        o.err
    );
    assert!(o.err.contains("Propel Dev needs API 1"), "{}", o.err);
}

#[test]
fn unsatisfiable_minimum() {
    let t = TestEnv::new();
    t.publish_engine("0.4.0", 1, true);
    t.publish_module("dev", "0.1.0", 1, "0.5.0", true);
    let o = t.run(&["install", "dev", "--yes"]);
    assert_eq!(o.code, 14);
    assert!(o.err.contains("needs Propel runtime 0.5.0 or newer"), "{}", o.err);
    assert!(!t.root().installed_json().exists());
}

#[test]
fn pinned_versions() {
    let t = published();
    t.publish_module("dev", "0.2.0", 1, "0.2.0", true);
    let o = t.run(&["install", "dev@0.1.0", "--yes"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(t.state().modules["dev"].version, "0.1.0");
    let o = t.run(&["install", "dev@9.9.9", "--yes"]);
    assert_eq!(o.code, 11);
    assert!(o.err.contains("404"), "{}", o.err);
}

/// Propel Box installs like Propel Dev: from `propelmc/propel-box`, its `module.json` signed as
/// `propel-box v0.1.0 module.json`, its archive checked against the manifest's SHA-256.
#[test]
fn installs_box() {
    let t = TestEnv::new();
    t.publish_engine("0.2.0", 1, true);
    t.publish_module("box", "0.1.0", 1, "0.2.0", true);
    t.engine_ok();
    t.fake_tool("sudo");
    let o = t.run(&["install", "box", "--yes"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(o.out.contains("✓  Propel Box 0.1.0 installed"), "{}", o.out);
    assert!(o.err.contains("Next: 'propel box --help'"), "{}", o.err);
    let m = &t.state().modules["box"];
    assert_eq!(
        (m.version.as_str(), m.entry.as_str()),
        ("0.1.0", "bin/propel-box")
    );
    assert!(
        t.root()
            .module_version_dir("box", "0.1.0")
            .join("bin/propel-box")
            .is_file()
    );
    let reqs = t.server.requests();
    for want in [
        "/propelmc/propel-box/releases/latest/download/module.json",
        "/propelmc/propel-box/releases/latest/download/module.json.minisig",
        "/propelmc/propel-box/releases/download/v0.1.0/propel-box-0.1.0-x86_64-unknown-linux-gnu.tar.gz",
    ] {
        assert!(reqs.iter().any(|r| r.contains(want)), "{want}: {reqs:?}");
    }
    // The signature's trusted comment is Box's own.
    let sig = String::from_utf8(
        crate::http::Http::default()
            .get(
                &t.server
                    .url("/propelmc/propel-box/releases/download/v0.1.0/module.json.minisig"),
                crate::http::SMALL_LIMIT,
            )
            .unwrap(),
    )
    .unwrap();
    assert!(
        sig.contains("trusted comment: propel-box v0.1.0 module.json"),
        "{sig}"
    );

    // A tampered archive is refused and leaves nothing behind.
    let t2 = TestEnv::new();
    t2.publish_engine("0.2.0", 1, true);
    t2.publish_module("box", "0.1.0", 1, "0.2.0", true);
    t2.engine_ok();
    t2.fake_tool("sudo");
    t2.server.publish(
        "propelmc/propel-box",
        "0.1.0",
        "propel-box-0.1.0-x86_64-unknown-linux-gnu.tar.gz",
        b"tampered".to_vec(),
    );
    let o = t2.run(&["install", "box", "--yes"]);
    assert_eq!(o.code, 11, "{o:?}");
    assert!(o.err.contains("is corrupt"), "{}", o.err);
    assert!(!t2.root().module_dir("box").exists());
    assert!(!t2.root().installed_json().exists());
}

/// Box installed after Dev shares Dev's engine: no engine download, no second setup; both
/// modules recorded, both runnable.
#[test]
fn box_shares_devs_engine() {
    let t = published();
    t.publish_module("box", "0.1.0", 1, "0.2.0", true);
    assert_eq!(t.run(&["install", "dev", "--yes"]).code, 0);
    t.system_engine("0.2.0");
    t.publish_engine("0.3.0", 1, true);
    let before = (t.server.requests().len(), t.runner.engine_calls().len());
    let o = t.run(&["install", "box"]);
    assert_eq!(o.code, 0, "{o:?}");
    let fetched = &t.server.requests()[before.0..];
    assert!(!fetched.iter().any(|r| r.contains("engine")), "{fetched:?}");
    assert!(
        !t.runner.engine_calls()[before.1..]
            .iter()
            .any(|c| c.contains("setup")),
        "{:?}",
        t.runner.engine_calls()
    );
    let s = t.state();
    assert_eq!(s.engine.as_ref().unwrap().active, "0.2.0");
    assert_eq!(s.modules.keys().collect::<Vec<_>>(), ["box", "dev"]);
    // Both in one go, on a fresh machine: one engine.
    let t = published();
    t.publish_module("box", "0.1.0", 1, "0.2.0", true);
    let o = t.run(&["install", "dev", "box", "--yes", "--json"]);
    assert_eq!(o.code, 0, "{o:?}");
    let v = o.json();
    assert_eq!(v["modules"][0]["name"], "dev");
    assert_eq!(v["modules"][1]["name"], "box");
    let engine_downloads = t
        .server
        .requests()
        .iter()
        .filter(|r| r.contains("propel-engine-"))
        .count();
    assert_eq!(engine_downloads, 1, "{:?}", t.server.requests());
}

#[test]
fn reinstalling_the_same_version_is_a_no_op() {
    let t = published();
    assert_eq!(t.run(&["install", "dev", "--yes"]).code, 0);
    t.system_engine("0.2.0");
    let before = t.server.requests().len();
    let o = t.run(&["install", "dev"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert!(
        o.out.contains("Propel Dev 0.1.0 is already installed"),
        "{}",
        o.out
    );
    let fetched: Vec<String> = t.server.requests()[before..].to_vec();
    assert!(fetched.iter().all(|r| r.contains("module.json")), "{fetched:?}");
    let v = t.run(&["install", "dev", "--json"]).json();
    assert_eq!(v["modules"][0]["unchanged"], true);
}

#[test]
fn corrupt_downloads_change_nothing() {
    let t = published();
    let file = "propel-dev-0.1.0-x86_64-unknown-linux-gnu.tar.gz";
    t.server
        .publish("propelmc/propel-dev", "0.1.0", file, b"tampered".to_vec());
    let o = t.run(&["install", "dev", "--yes"]);
    assert_eq!(o.code, 11);
    assert!(o.err.contains("is corrupt"), "{}", o.err);
    assert!(!t.root().installed_json().exists());
    assert!(!t.root().engine_dir("0.2.0").exists());
    // The next run starts from a clean staging directory.
    std::fs::create_dir_all(t.root().staging().join("leftover")).unwrap();
    t.publish_module("dev", "0.1.0", 1, "0.2.0", true);
    assert_eq!(t.run(&["install", "dev", "--yes"]).code, 0);
    assert!(!t.root().staging().join("leftover").exists());

    let t = published();
    t.server.publish(
        manifest::ENGINE_REPO,
        "0.2.0",
        "propel-engine-x86_64-unknown-linux-musl",
        b"x".to_vec(),
    );
    assert_eq!(t.run(&["install", "dev", "--yes"]).code, 11);
    assert!(!t.root().engine_dir("0.2.0").exists());
}

#[test]
fn unsigned_manifests_are_refused() {
    let t = published();
    t.server.publish(
        "propelmc/propel-dev",
        "0.1.0",
        "module.json.minisig",
        t.keys.sign(b"other").into_bytes(),
    );
    let o = t.run(&["install", "dev", "--yes"]);
    assert_eq!(o.code, 11);
    assert!(
        o.err.contains("module.json's signature doesn't verify"),
        "{}",
        o.err
    );
}

#[test]
fn broken_module_archives() {
    let t = published();
    let tgz = crate::testkit::tar_gz(&[crate::testkit::Entry::File("README", b"x", 0o644)]);
    publish_module_with_archive(&t, tgz);
    let o = t.run(&["install", "dev", "--yes"]);
    assert_eq!(o.code, 14);
    assert!(o.err.contains("its archive has no bin/propel-dev"), "{}", o.err);
    let evil = crate::testkit::tar_gz(&[crate::testkit::Entry::File("../evil", b"x", 0o644)]);
    publish_module_with_archive(&t, evil);
    let o = t.run(&["install", "dev", "--yes"]);
    assert!(o.err.contains("leaves the archive"), "{}", o.err);
    assert!(!t.root().path().join("staging/evil").exists());
}

/// Re-publishes dev 0.1.0 with `tgz` as its Linux archive.
fn publish_module_with_archive(t: &TestEnv, tgz: Vec<u8>) {
    let file = "propel-dev-0.1.0-x86_64-unknown-linux-gnu.tar.gz";
    t.server
        .publish("propelmc/propel-dev", "0.1.0", file, tgz.clone());
    let m = serde_json::json!({
        "schema_version": 1, "name": "dev", "version": "0.1.0", "entry": "bin/propel-dev",
        "engine": {"api": 1, "min": "0.2.0"},
        "targets": {"x86_64-unknown-linux-gnu": {"file": file, "sha256": crate::testkit::sha256(&tgz)}},
    });
    t.server.publish_signed(
        &t.keys,
        "propelmc/propel-dev",
        "0.1.0",
        "module.json",
        serde_json::to_vec(&m).unwrap(),
        true,
    );
}

#[test]
fn unsupported_platforms() {
    let mut t = published();
    t.platform.arch = "riscv64".into();
    let o = t.run(&["install", "dev", "--yes"]);
    assert_eq!(o.code, 13);
    assert!(o.err.contains("doesn't support linux on riscv64"), "{}", o.err);
    let t = TestEnv::new().with_os(Os::Macos);
    publish_module_with_archive(&t, vec![]);
    let o = t.run(&["install", "dev"]);
    assert!(o.err.contains("isn't available for this platform"), "{}", o.err);
}

#[test]
fn setup_failure_rolls_back() {
    let t = published();
    let mut s = installed(None, &[]);
    s.engine = Some(t.managed_engine("0.2.0"));
    t.save_state(&s);
    t.publish_engine("0.3.0", 1, true);
    t.publish_module("dev", "0.2.0", 1, "0.3.0", true);
    t.runner.on_engine("setup", |_| {
        Output::failed(8, r#"{"error":{"code":"env_unsupported","message":"KVM is unusable","details":{"remedy":"sudo propel-engine setup"}}}"#)
    });
    let o = t.run(&["install", "dev", "--yes"]);
    assert_eq!(o.code, 13, "{o:?}");
    assert!(o.err.contains("KVM is unusable"));
    assert!(
        o.err
            .contains("Propel runtime 0.3.0 was rolled back: 0.2.0 stays active"),
        "{}",
        o.err
    );
    assert!(o.err.contains("propel update runtime"));
    assert!(!o.err.contains("propel-engine"));
    let after = t.state();
    assert_eq!(after.engine.unwrap().active, "0.2.0");
    assert!(after.modules.is_empty());
    assert!(!t.root().engine_dir("0.3.0").exists());
    assert!(!t.root().module_dir("dev").join("0.2.0").exists());
}

#[test]
fn a_new_engine_that_fails_its_checks_is_rolled_back() {
    let t = published();
    let mut s = installed(None, &[]);
    s.engine = Some(t.managed_engine("0.2.0"));
    t.save_state(&s);
    t.publish_engine("0.3.0", 1, true);
    t.publish_module("dev", "0.2.0", 1, "0.3.0", true);
    t.runner.on_engine("connect", |c| {
        if crate::testkit::version_of(&crate::testkit::engine_path(c)) == "0.3.0" {
            Output::failed(
                3,
                r#"{"error":{"code":"version_mismatch","message":"API 2 daemon"}}"#,
            )
        } else {
            Output::ok("{}")
        }
    });
    let o = t.run(&["install", "dev", "--yes"]);
    assert_eq!(o.code, 13, "{o:?}");
    assert!(o.err.contains("rolled back"), "{}", o.err);
    // Setup ran with 0.3.0, then again with 0.2.0 to put the host back.
    let setups: Vec<String> = t
        .runner
        .calls()
        .iter()
        .filter(|c| {
            crate::testkit::engine_args(c)
                .first()
                .is_some_and(|a| a == "setup")
        })
        .map(|c| crate::testkit::version_of(&crate::testkit::engine_path(c)))
        .collect();
    assert_eq!(setups, ["0.3.0", "0.2.0"]);
    assert_eq!(t.state().engine.unwrap().active, "0.2.0");

    // A version that isn't what the release says, and a failed re-setup.
    let t = published();
    t.runner.on_engine("version", |_| {
        Output::ok(r#"{"version":"9.9.9","build_id":"x","api":1}"#)
    });
    let o = t.run(&["install", "dev", "--yes"]);
    assert!(o.err.contains("reports version 9.9.9"), "{}", o.err);
    assert!(t.state().engine.is_none());
}

#[test]
fn restart_pending_is_a_warning() {
    let t = published();
    t.runner
        .on_engine("setup", |_| Output::ok(r#"{"system":{"restart_pending":true}}"#));
    let o = t.run(&["install", "dev", "--yes"]);
    assert_eq!(o.code, 0);
    assert!(
        o.err
            .contains("⚠  Propel's service switches to the new runtime once its servers stop: 'propel status' shows them"),
        "{}",
        o.err
    );
}

#[test]
fn propel_engine_override_leaves_the_runtime_alone() {
    let mut t = TestEnv::new();
    t.publish_module("dev", "0.1.0", 1, "0.2.0", true);
    t.env.set("PROPEL_ENGINE", "/opt/dev/propel-engine");
    let o = t.run(&["install", "dev", "--json"]);
    assert_eq!(o.code, 0, "{o:?}");
    let v = o.json();
    assert_eq!(v["modules"][0]["engine"]["override"], "/opt/dev/propel-engine");
    assert!(t.state().engine.is_none());
    assert!(t.runner.calls().is_empty());
    let o = t.run(&["install", "dev"]);
    assert!(o.err.contains("PROPEL_ENGINE is set"), "{}", o.err);
}

#[test]
fn several_modules_at_once() {
    let t = published();
    // Every name is checked before anything is installed.
    let o = t.run(&["install", "dev", "host", "--yes"]);
    assert_eq!(o.code, 14, "{o:?}");
    assert!(o.err.contains("Propel Host isn't available yet"), "{}", o.err);
    assert!(t.state().modules.is_empty() && t.runner.calls().is_empty());
    let o = t.run(&["install", "dev", "dev@0.1.0", "--yes", "--quiet"]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(o.out, "");
    let s = t.state();
    assert_eq!(s.modules.keys().collect::<Vec<_>>(), ["dev"]);
    assert_eq!(
        t.runner
            .engine_calls()
            .iter()
            .filter(|c| c.contains("setup"))
            .count(),
        1
    );
}

#[test]
fn locked_roots_and_invalid_names() {
    let t = published();
    let _held = crate::fsx::RootLock::acquire(&t.root().lock_file()).unwrap();
    let o = t.run(&["install", "dev"]);
    assert_eq!(o.code, 13);
    assert!(o.err.contains("another propel command"), "{}", o.err);
    let o = t.run(&["install", "nope"]);
    assert!(o.err.contains("no Propel module called \"nope\""), "{}", o.err);
}

#[test]
fn needs_of_the_installed_modules() {
    let mut s = installed(None, &["dev", "host"]);
    s.modules.get_mut("host").unwrap().engine.min = "0.3.0".into();
    let n = needs(&s, Some("dev"), None).unwrap();
    assert_eq!(n.len(), 1);
    assert_eq!(n[0].min, semver::Version::new(0, 3, 0));
    s.modules.get_mut("host").unwrap().engine.min = "bad".into();
    assert!(needs(&s, None, None).is_err());
}

#[test]
fn linux_setup_detection() {
    let t = TestEnv::new();
    let ctx = t.ctx();
    let mut e = crate::state::EngineState::new("0.2.0", 1);
    assert!(needs_setup(&ctx, &e, true));
    assert!(needs_setup(&ctx, &e, false), "never set up");
    e.linux_system_installed = true;
    assert!(needs_setup(&ctx, &e, false), "socket not enabled");
    t.system_engine("0.2.0");
    assert!(!needs_setup(&ctx, &e, false));
    e.active = "0.3.0".into();
    assert!(needs_setup(&ctx, &e, false), "the service runs another version");
    let mac = TestEnv::new().with_os(Os::Macos);
    let ctx = mac.ctx();
    e.provisioned = Some("0.3.0".into());
    assert!(!needs_setup(&ctx, &e, false));
    e.provisioned = None;
    assert!(needs_setup(&ctx, &e, false));
}

#[test]
fn reuses_an_intact_engine_copy() {
    let t = published();
    assert_eq!(t.run(&["install", "dev", "--yes"]).code, 0);
    // The same version placed again: kept, not downloaded.
    let ctx = t.ctx();
    let g = crate::cli::Global::default();
    let mut r = Run {
        ctx: &ctx,
        global: &g,
        ui: crate::ui::Ui::new(
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            crate::ui::Style { color: false },
            crate::ui::Style { color: false },
            crate::ui::Mode::Human,
            false,
        ),
        out: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
    };
    let txn = Txn::begin(&ctx).unwrap();
    let m = txn.releases(&ctx).engine(None).unwrap();
    let before = t.server.requests().len();
    assert_eq!(place_engine(&mut r, &txn, &m).unwrap(), None);
    assert_eq!(t.server.requests().len(), before);
}
