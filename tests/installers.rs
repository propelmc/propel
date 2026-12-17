//! `install.sh` and `install.ps1` against a local release server: download, SHA-256 check,
//! `<root>/bin`, PATH, then `propel install <modules>` with the binary they installed.

mod common;

use common::{clean_env, key_line, publish_this_propel};
use propel::testkit::TestEnv;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_file(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(name)
}

#[test]
fn installers_carry_the_release_key() {
    let key = key_line(&std::fs::read_to_string(repo_file(".github/minisign.pub")).unwrap());
    for f in ["install.sh", "install.ps1"] {
        let text = std::fs::read_to_string(repo_file(f)).unwrap();
        assert!(
            text.contains(&key),
            "{f} doesn't carry .github/minisign.pub's key {key}"
        );
    }
}

#[cfg(unix)]
mod sh {
    use super::*;
    use common::{publish_script_engine, run};

    fn install_sh(t: &TestEnv) -> Command {
        let mut c = Command::new("/bin/sh");
        clean_env(t, &mut c);
        c.arg(repo_file("install.sh"))
            .env("PROPEL_INSTALL_BASE", t.server.url(""))
            .env("PROPEL_INSTALL_PUBKEY", key_line(&t.keys.public))
            .env("SHELL", "/bin/bash");
        c
    }

    fn profile(t: &TestEnv) -> PathBuf {
        let home = t.dir.path().join("home");
        if cfg!(target_os = "macos") {
            home.join(".bash_profile")
        } else {
            home.join(".bashrc")
        }
    }

    #[test]
    fn installs_propel_and_modules() {
        let t = TestEnv::new();
        publish_this_propel(&t, "0.1.0");
        publish_script_engine(&t, "0.2.0");
        t.publish_module("dev", "0.1.0", 1, "0.2.0", true);
        let mut c = install_sh(&t);
        c.env("PROPEL_FAKE_OS", "macos")
            .env("PROPEL_FAKE_ARCH", "aarch64");
        let (code, out, err) = run(&mut c, &["dev"]);
        assert_eq!(code, 0, "{out}{err}");
        let bin = t.root().bin();
        assert!(bin.join("propel").is_file());
        assert_eq!(std::fs::read_link(bin.join("ppl")).unwrap(), Path::new("propel"));
        assert!(
            err.contains(&format!(
                "propel {} in {}",
                env!("CARGO_PKG_VERSION"),
                bin.display()
            )),
            "{err}"
        );
        assert!(out.contains("Propel Dev 0.1.0 installed"), "{out}");
        let p = std::fs::read_to_string(profile(&t)).unwrap();
        assert_eq!(
            p,
            format!("\n# Propel\nexport PATH=\"{}:$PATH\"\n", bin.display())
        );

        // Again: the profile isn't touched twice; no modules: the next step is suggested.
        let (code, _, err) = run(&mut install_sh(&t), &[]);
        assert_eq!(code, 0, "{err}");
        assert!(err.contains("Next  propel install dev"), "{err}");
        assert_eq!(std::fs::read_to_string(profile(&t)).unwrap(), p);
        assert!(!bin.join(".propel.new").exists());
    }

    #[test]
    fn github_actions_and_opt_outs() {
        let t = TestEnv::new();
        publish_this_propel(&t, "0.1.0");
        let gh = t.dir.path().join("github_path");
        let (code, _, err) = run(install_sh(&t).env("GITHUB_PATH", &gh), &[]);
        assert_eq!(code, 0, "{err}");
        assert_eq!(
            std::fs::read_to_string(&gh).unwrap(),
            format!("{}\n", t.root().bin().display())
        );
        assert!(!profile(&t).exists());
        let (code, _, _) = run(install_sh(&t).env("PROPEL_NO_MODIFY_PATH", "1"), &[]);
        assert_eq!(code, 0);
        assert!(!profile(&t).exists());
        let fish = t.dir.path().join("home/.config/fish/conf.d/propel.fish");
        let (code, _, _) = run(install_sh(&t).env("SHELL", "/usr/bin/fish"), &[]);
        assert_eq!(code, 0);
        assert!(std::fs::read_to_string(fish).unwrap().contains("fish_add_path"));
    }

    #[test]
    fn pinned_versions() {
        let t = TestEnv::new();
        publish_this_propel(&t, "0.1.0");
        let (code, _, err) = run(install_sh(&t).env("PROPEL_VERSION", "v0.1.0"), &[]);
        assert_eq!(code, 0, "{err}");
        assert!(
            t.server
                .requests()
                .iter()
                .any(|r| r == "/propelmc/propel/releases/download/v0.1.0/SHA256SUMS")
        );
        let (code, _, err) = run(install_sh(&t).env("PROPEL_VERSION", "9.9.9"), &[]);
        assert_eq!(code, 1);
        assert!(err.contains("couldn't download"), "{err}");
    }

    #[test]
    fn corrupt_downloads_install_nothing() {
        let t = TestEnv::new();
        publish_this_propel(&t, "0.1.0");
        let file = if cfg!(target_os = "macos") {
            "propel-aarch64-apple-darwin"
        } else {
            "propel-x86_64-unknown-linux-musl"
        };
        let file = if cfg!(target_arch = "aarch64") && cfg!(target_os = "linux") {
            "propel-aarch64-unknown-linux-musl"
        } else {
            file
        };
        t.server
            .publish("propelmc/propel", "0.1.0", file, b"evil".to_vec());
        let (code, _, err) = run(&mut install_sh(&t), &["dev"]);
        assert_eq!(code, 1);
        assert!(err.contains("the download is corrupt"), "{err}");
        assert!(!t.root().bin().join("propel").exists());

        let t = TestEnv::new();
        publish_this_propel(&t, "0.1.0");
        t.server
            .publish("propelmc/propel", "0.1.0", "SHA256SUMS", b"00  other\n".to_vec());
        let (code, _, err) = run(&mut install_sh(&t), &[]);
        assert_eq!(code, 1);
        assert!(err.contains("this release has no build for"), "{err}");
    }

    #[test]
    fn options_are_refused() {
        let t = TestEnv::new();
        let (code, _, err) = run(&mut install_sh(&t), &["--yes"]);
        assert_eq!(code, 1);
        assert!(err.contains("unknown option --yes"), "{err}");
    }
}

#[cfg(windows)]
#[test]
fn install_ps1() {
    let t = TestEnv::new();
    publish_this_propel(&t, "0.1.0");
    let gh = t.dir.path().join("github_path");
    let mut c = Command::new("powershell.exe");
    clean_env(&t, &mut c);
    c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(repo_file("install.ps1"))
        .env("PROPEL_INSTALL_BASE", t.server.url(""))
        .env("PROPEL_INSTALL_PUBKEY", key_line(&t.keys.public))
        .env("GITHUB_PATH", &gh);
    let (code, out, err) = common::run(&mut c, &["version"]);
    // `propel install version`: `version` is no module, so the install step fails after propel is in place.
    assert_eq!(code, 2, "{out}{err}");
    let bin = t.root().bin();
    assert!(bin.join("propel.exe").is_file());
    assert!(bin.join("ppl.exe").is_file());
    assert_eq!(
        std::fs::read_to_string(&gh).unwrap().trim(),
        bin.display().to_string()
    );
    // Again over the running copy's name: the old one is renamed aside.
    let mut c = Command::new("powershell.exe");
    clean_env(&t, &mut c);
    c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(repo_file("install.ps1"))
        .env("PROPEL_INSTALL_BASE", t.server.url(""))
        .env("PROPEL_INSTALL_PUBKEY", key_line(&t.keys.public))
        .env("GITHUB_PATH", &gh);
    let (code, _, err) = common::run(&mut c, &[]);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("Next  propel install dev"), "{err}");
}
