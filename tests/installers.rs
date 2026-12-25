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
    use propel::profiles::{self, fish_line, plain_line, posix_line};

    fn install_sh(t: &TestEnv) -> Command {
        let mut c = Command::new("/bin/sh");
        clean_env(t, &mut c);
        c.arg(repo_file("install.sh"))
            .env("PROPEL_INSTALL_BASE", t.server.url(""))
            .env("PROPEL_INSTALL_PUBKEY", key_line(&t.keys.public))
            .env("SHELL", "/bin/bash")
            // A terminal's locale: macOS's /bin/sh (bash 3.2) then reads a multibyte character
            // right after `$name` as part of the name (`set -u`: unbound variable).
            .env("LC_ALL", "C.UTF-8");
        c
    }

    fn home(t: &TestEnv) -> PathBuf {
        t.home()
    }

    /// What the installer appends to a profile for `t`'s `<root>/bin`.
    fn block(t: &TestEnv) -> String {
        profiles::block(&posix_line(&t.root().bin()))
    }

    /// `install.sh` with its own `home` (and `SHELL`), so one published release serves many.
    fn install_in(t: &TestEnv, home: &Path, shell: &str) -> Command {
        let mut c = install_sh(t);
        c.env("HOME", home).env("SHELL", shell);
        c
    }

    /// The installed `propel` as a shell in `home` runs it.
    fn propel_in(t: &TestEnv, home: &Path) -> Command {
        let mut c = Command::new(t.root().bin().join("propel"));
        clean_env(t, &mut c);
        c.env("HOME", home);
        c
    }

    const UNINSTALL: &[&str] = &["uninstall", "--all", "--yes"];

    /// `propel uninstall --all --yes` as a shell in `home` runs it.
    fn uninstall_in(t: &TestEnv, home: &Path) -> (i32, String, String) {
        run(&mut propel_in(t, home), UNINSTALL)
    }

    fn read(p: &Path) -> String {
        std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
    }

    /// The files under `home` (`.local/bin` entries included), sorted.
    fn files(home: &Path) -> Vec<String> {
        fn walk(d: &Path, base: &Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() && !p.is_symlink() {
                    walk(&p, base, out);
                } else {
                    out.push(p.strip_prefix(base).unwrap().display().to_string());
                }
            }
        }
        let mut v = Vec::new();
        walk(home, home, &mut v);
        v.sort();
        v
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
        // bash: login shells (~/.profile) and interactive ones (~/.bashrc).
        let home = home(&t);
        assert_eq!(files(&home), [".bashrc", ".profile"]);
        for f in [".bashrc", ".profile"] {
            assert_eq!(read(&home.join(f)), block(&t), "{f}");
        }
        assert!(
            err.contains(&format!(
                "Added {} to PATH in ~/.profile, ~/.bashrc",
                bin.display()
            )),
            "{err}"
        );

        // The Box one-liner on the same machine: Box beside Dev, on the same runtime.
        t.publish_module("box", "0.1.0", 1, "0.2.0", true);
        let mut c = install_sh(&t);
        c.env("PROPEL_FAKE_OS", "macos")
            .env("PROPEL_FAKE_ARCH", "aarch64");
        let (code, out, err) = run(&mut c, &["box"]);
        assert_eq!(code, 0, "{out}{err}");
        assert!(out.contains("Propel Box 0.1.0 installed"), "{out}");
        let state: serde_json::Value =
            serde_json::from_slice(&std::fs::read(t.root().installed_json()).unwrap()).unwrap();
        let mods: Vec<&String> = state["modules"].as_object().unwrap().keys().collect();
        assert_eq!(mods, ["box", "dev"]);
        assert_eq!(state["engine"]["active"], "0.2.0");

        // Again, with <root>/bin on PATH: no profile is touched twice; no modules: the next step
        // is suggested.
        let path = format!("{}:/usr/bin:/bin", bin.display());
        let (code, _, err) = run(install_sh(&t).env("PATH", path), &[]);
        assert_eq!(code, 0, "{err}");
        assert!(err.contains("  ➜  Next  propel install dev"), "{err}");
        assert!(!err.contains("Added"), "{err}");
        for f in [".bashrc", ".profile"] {
            assert_eq!(read(&home.join(f)), block(&t), "{f}");
        }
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
        // No profile, no link (a GitHub runner's ~/.local/bin included).
        let local = home(&t).join(".local/bin");
        std::fs::create_dir_all(&local).unwrap();
        assert_eq!(files(&home(&t)), Vec::<String>::new());
        let (code, _, err) = run(install_sh(&t).env("GITHUB_PATH", &gh), &[]);
        assert_eq!(code, 0, "{err}");
        assert_eq!(files(&home(&t)), Vec::<String>::new());
        let (code, _, err) = run(install_sh(&t).env("PROPEL_NO_MODIFY_PATH", "1"), &[]);
        assert_eq!(code, 0, "{err}");
        assert_eq!(files(&home(&t)), Vec::<String>::new());
        // No HOME (PROPEL_HOME is enough): nothing to write to.
        let (code, _, err) = run(install_sh(&t).env_remove("HOME"), &[]);
        assert_eq!(code, 0, "{err}");
        assert_eq!(files(&home(&t)), Vec::<String>::new());
    }

    #[test]
    fn each_shell_gets_its_profiles() {
        let t = TestEnv::new();
        publish_this_propel(&t, "0.1.0");
        let bin = t.root().bin();
        let home = |name: &str| {
            let h = t.dir.path().join(name);
            std::fs::create_dir_all(&h).unwrap();
            h
        };

        // zsh: ~/.zshenv (`zsh -c`), ${ZDOTDIR:-~}/.zshrc; an earlier installer's line counts.
        let h = home("zsh");
        let earlier = format!("setopt x{}", profiles::block(&plain_line(&bin)));
        std::fs::write(h.join(".zshrc"), &earlier).unwrap();
        let (code, _, err) = run(&mut install_in(&t, &h, "/bin/zsh"), &[]);
        assert_eq!(code, 0, "{err}");
        assert_eq!(files(&h), [".profile", ".zshenv", ".zshrc"]);
        assert_eq!(read(&h.join(".zshenv")), block(&t));
        assert_eq!(read(&h.join(".zshrc")), earlier);
        assert!(
            err.contains("PATH in ~/.profile, ~/.zshenv (open a new terminal"),
            "{err}"
        );
        // With ZDOTDIR, its .zshenv (a zsh inheriting it reads that one) and .zshrc too.
        let zdot = home("zdot");
        let (code, _, err) = run(install_in(&t, &h, "/bin/zsh").env("ZDOTDIR", &zdot), &[]);
        assert_eq!(code, 0, "{err}");
        assert_eq!(files(&zdot), [".zshenv", ".zshrc"]);
        assert_eq!(read(&zdot.join(".zshenv")), block(&t));
        // Out again, with the user's own lines kept; emptied profiles stay.
        let (code, out, err) = run(propel_in(&t, &h).env("ZDOTDIR", &zdot), UNINSTALL);
        assert_eq!(code, 0, "{out}{err}");
        assert_eq!(read(&h.join(".zshrc")), "setopt x\n");
        for f in [
            h.join(".profile"),
            h.join(".zshenv"),
            zdot.join(".zshenv"),
            zdot.join(".zshrc"),
        ] {
            assert_eq!(read(&f), "", "{}", f.display());
        }

        // bash -l reads ~/.bash_profile instead of ~/.profile when it exists, else ~/.bash_login.
        let h = home("bash");
        std::fs::write(h.join(".bash_login"), "x").unwrap();
        let (code, _, err) = run(&mut install_in(&t, &h, "/bin/bash"), &[]);
        assert_eq!(code, 0, "{err}");
        assert_eq!(read(&h.join(".bash_login")), format!("x{}", block(&t)));
        std::fs::write(h.join(".bash_profile"), "").unwrap();
        let (code, _, err) = run(&mut install_in(&t, &h, "/bin/bash"), &[]);
        assert_eq!(code, 0, "{err}");
        assert_eq!(read(&h.join(".bash_profile")), block(&t));
        assert_eq!(files(&h), [".bash_login", ".bash_profile", ".bashrc", ".profile"]);
        let (code, out, err) = uninstall_in(&t, &h);
        assert_eq!(code, 0, "{out}{err}");
        assert_eq!(read(&h.join(".bash_login")), "x\n");
        assert_eq!(
            read(&h.join(".bash_profile")),
            "",
            "kept: it decides what bash -l reads"
        );

        // fish: its own conf.d file (read by `fish -c` too), an earlier unscoped line replaced.
        let h = home("fish");
        let fish = h.join(".config/fish/conf.d/propel.fish");
        std::fs::create_dir_all(fish.parent().unwrap()).unwrap();
        let unscoped = format!("fish_add_path \"{}\"", bin.display());
        std::fs::write(&fish, profiles::block(&unscoped)).unwrap();
        let (code, _, err) = run(&mut install_in(&t, &h, "/usr/bin/fish"), &[]);
        assert_eq!(code, 0, "{err}");
        assert_eq!(read(&fish), profiles::block(&fish_line(&bin)));
        assert_eq!(files(&h), [".config/fish/conf.d/propel.fish", ".profile"]);
        let (code, out, err) = uninstall_in(&t, &h);
        assert_eq!(code, 0, "{out}{err}");
        assert_eq!(files(&h), [".profile"]);

        // fish with XDG_CONFIG_HOME: its directory there.
        let h = home("fish-xdg");
        let xdg = h.join("xdg");
        let (code, _, err) = run(
            install_in(&t, &h, "/usr/bin/fish").env("XDG_CONFIG_HOME", &xdg),
            &[],
        );
        assert_eq!(code, 0, "{err}");
        assert_eq!(files(&h), [".profile", "xdg/fish/conf.d/propel.fish"]);
        assert!(err.contains("~/xdg/fish/conf.d/propel.fish"), "{err}");
        let (code, out, err) = run(propel_in(&t, &h).env("XDG_CONFIG_HOME", &xdg), UNINSTALL);
        assert_eq!(code, 0, "{out}{err}");
        assert_eq!(files(&h), [".profile"]);

        // Any other shell: ~/.profile.
        let h = home("ksh");
        let (code, _, err) = run(&mut install_in(&t, &h, "/bin/ksh"), &[]);
        assert_eq!(code, 0, "{err}");
        assert_eq!(files(&h), [".profile"]);
    }

    /// A profile or a link that can't be written is said; the install goes on to the modules.
    #[test]
    fn unwritable_profiles_dont_stop_the_install() {
        let t = TestEnv::new();
        publish_this_propel(&t, "0.1.0");
        let h = home(&t);
        std::fs::create_dir_all(h.join(".local/bin")).unwrap();
        // A dangling dotfiles link, as into a store that is gone: appending to it fails.
        std::os::unix::fs::symlink("/nonexistent/zshenv", h.join(".zshenv")).unwrap();
        std::os::unix::fs::symlink("/nonexistent/x", h.join(".local/bin/propel")).unwrap();
        let (code, _, err) = run(install_sh(&t).env("SHELL", "/bin/zsh"), &["version"]);
        assert_eq!(code, 14, "`propel install version` ran: {err}");
        assert!(
            err.contains("Couldn't write ~/.zshenv; add this line to it yourself"),
            "{err}"
        );
        assert!(err.contains("PATH in ~/.profile, ~/.zshrc"), "{err}");
        assert!(err.contains("Left ~/.local/bin/propel alone"), "{err}");
    }

    /// `<root>` as typed (a trailing slash, `./x`) and as `propel` resolves it are one, so the
    /// uninstall takes out the install's lines.
    #[test]
    fn spellings_of_the_root() {
        let t = TestEnv::new();
        publish_this_propel(&t, "0.1.0");
        let h = home(&t);
        std::fs::create_dir_all(h.join(".local/bin")).unwrap();
        let typed = format!("{}/", t.root().path().display());
        let (code, _, err) = run(install_sh(&t).env("PROPEL_HOME", &typed), &[]);
        assert_eq!(code, 0, "{err}");
        assert_eq!(read(&h.join(".profile")), block(&t), "no doubled slash");
        let (code, out, err) = uninstall_in(&t, &h);
        assert_eq!(code, 0, "{out}{err}");
        assert_eq!(files(&h), [".bashrc", ".profile"]);
        assert_eq!(read(&h.join(".profile")), "");

        let (code, _, err) = run(
            install_sh(&t)
                .current_dir(t.dir.path())
                .env("PROPEL_HOME", "./root"),
            &[],
        );
        assert_eq!(code, 0, "{err}");
        assert!(read(&h.join(".profile")).contains("/./root/bin"));
        let (code, out, err) = uninstall_in(&t, &h);
        assert_eq!(code, 0, "{out}{err}");
        assert_eq!(read(&h.join(".profile")), "");
        assert_eq!(files(&h), [".bashrc", ".profile"], "links gone");
    }

    #[test]
    fn links_into_local_bin() {
        let t = TestEnv::new();
        publish_this_propel(&t, "0.1.0");
        let bin = t.root().bin();
        let h = home(&t);
        let local = h.join(".local/bin");
        // Neither there nor on PATH: not made.
        let (code, _, err) = run(&mut install_sh(&t), &[]);
        assert_eq!(code, 0, "{err}");
        assert!(!local.exists());
        // There: linked, to <root>/bin's.
        std::fs::create_dir_all(&local).unwrap();
        let (code, _, err) = run(&mut install_sh(&t), &[]);
        assert_eq!(code, 0, "{err}");
        for n in ["propel", "ppl"] {
            assert_eq!(std::fs::read_link(local.join(n)).unwrap(), bin.join(n), "{n}");
        }
        assert!(err.contains("Linked propel and ppl into ~/.local/bin"), "{err}");
        let (code, _, err) = run(&mut install_sh(&t), &[]);
        assert_eq!(code, 0, "{err}");
        assert!(!err.contains("Linked"), "once: {err}");
        let (code, out, err) = uninstall_in(&t, &h);
        assert_eq!(code, 0, "{out}{err}");
        assert!(std::fs::read_dir(&local).unwrap().next().is_none(), "links gone");

        // On PATH but missing: made. Another's file there stays, through an uninstall too.
        let h = t.dir.path().join("home2");
        let local = h.join(".local/bin");
        let path = format!("{}:/usr/bin:/bin", local.display());
        let (code, _, err) = run(install_in(&t, &h, "/bin/bash").env("PATH", &path), &[]);
        assert_eq!(code, 0, "{err}");
        assert!(local.join("propel").is_symlink());
        std::fs::remove_file(local.join("propel")).unwrap();
        std::fs::write(local.join("propel"), "mine").unwrap();
        std::fs::remove_file(local.join("ppl")).unwrap();
        std::os::unix::fs::symlink("/elsewhere/ppl", local.join("ppl")).unwrap();
        let (code, _, err) = run(install_in(&t, &h, "/bin/bash").env("PATH", &path), &[]);
        assert_eq!(code, 0, "{err}");
        assert!(
            err.contains("Left ~/.local/bin/propel alone: it isn't Propel's"),
            "{err}"
        );
        assert!(
            err.contains("Left ~/.local/bin/ppl alone: it leads to /elsewhere/ppl"),
            "{err}"
        );
        let (code, out, err) = uninstall_in(&t, &h);
        assert_eq!(code, 0, "{out}{err}");
        assert_eq!(read(&local.join("propel")), "mine");
        assert_eq!(
            std::fs::read_link(local.join("ppl")).unwrap(),
            Path::new("/elsewhere/ppl")
        );

        // A <root> a profile line can't hold: linked, and said so.
        let h = t.dir.path().join("home3");
        std::fs::create_dir_all(h.join(".local/bin")).unwrap();
        let root = t.dir.path().join("a$b");
        let (code, _, err) = run(install_in(&t, &h, "/bin/bash").env("PROPEL_HOME", &root), &[]);
        assert_eq!(code, 0, "{err}");
        assert!(err.contains("PATH yourself"), "{err}");
        assert_eq!(files(&h), [".local/bin/ppl", ".local/bin/propel"]);
    }

    /// A home the installer was given as `PROPEL_HOME` is `propel`'s in a new shell, where nothing
    /// sets it: through `~/.local/bin`'s links and `ppl`, `propel doctor` checks what a new shell
    /// finds, an update replaces it in place, and `propel uninstall --all` takes out its lines
    /// and links.
    #[test]
    fn a_custom_home_is_found_from_the_binary() {
        let t = TestEnv::new();
        publish_this_propel(&t, "0.1.0");
        let h = home(&t);
        let local = h.join(".local/bin");
        std::fs::create_dir_all(&local).unwrap();
        let custom = t.dir.path().join("custom");
        let bin = custom.join("bin");
        let (code, _, err) = run(install_sh(&t).env("PROPEL_HOME", &custom), &[]);
        assert_eq!(code, 0, "{err}");
        for f in [".profile", ".bashrc"] {
            assert_eq!(read(&h.join(f)), profiles::block(&posix_line(&bin)), "{f}");
        }
        let new_shell = |exe: &Path| {
            let mut c = Command::new(exe);
            clean_env(&t, &mut c);
            c.env_remove("PROPEL_HOME").env("SHELL", "/bin/bash");
            c
        };
        for exe in [local.join("propel"), local.join("ppl"), bin.join("ppl")] {
            let (_, out, err) = run(&mut new_shell(&exe), &["doctor", "--json"]);
            let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}{err}"));
            let rows = v["checks"].as_array().unwrap();
            let row = |id: &str| rows.iter().find(|r| r["id"] == id).cloned();
            let path = row("path").unwrap_or_else(|| panic!("{v}"));
            assert_eq!(
                path["summary"],
                format!("{} is not on PATH", bin.display()),
                "{}",
                exe.display()
            );
            // `bash -l -c` reads ~/.profile, which puts <custom>/bin on PATH.
            if Path::new("/bin/bash").is_file() {
                let shell = row("path.shell").unwrap_or_else(|| panic!("{v}"));
                assert_eq!(shell["status"], "pass", "{shell}");
            }
        }
        assert!(!h.join(".propel").exists());

        // An update replaces <custom>/bin/propel; ppl and the links still lead to it.
        publish_this_propel(&t, "0.2.0");
        let (code, out, err) = run(
            new_shell(&local.join("ppl")).env("PROPEL_FAKE_VERSION", "0.0.1"),
            &["update", "cli", "--yes", "--json"],
        );
        assert_eq!(code, 0, "{out}{err}");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["cli"]["changed"], true, "{out}");
        assert_eq!(
            std::fs::read(bin.join("propel")).unwrap(),
            std::fs::read(env!("CARGO_BIN_EXE_propel")).unwrap()
        );

        let (code, out, err) = run(&mut new_shell(&local.join("propel")), UNINSTALL);
        assert_eq!(code, 0, "{out}{err}");
        for f in [".profile", ".bashrc"] {
            assert_eq!(read(&h.join(f)), "", "{f}");
        }
        assert_eq!(files(&h), [".bashrc", ".profile"], "links gone");
        assert!(!custom.exists(), "{out}{err}");
    }

    /// The real shells this machine has, as a script or an agent starts them: `zsh -c` and
    /// `bash -l -c` with nothing but HOME and the system PATH find propel after the install,
    /// `propel doctor` says so, and after `propel uninstall --all` they don't.
    #[test]
    fn new_shells_find_propel() {
        let t = TestEnv::new();
        publish_this_propel(&t, "0.1.0");
        let propel = t.root().bin().join("propel");
        for (shell, args) in [("/bin/zsh", &["-c"][..]), ("/bin/bash", &["-l", "-c"][..])] {
            if !Path::new(shell).is_file() {
                continue;
            }
            let home = t.dir.path().join(shell.replace('/', "-"));
            std::fs::create_dir_all(&home).unwrap();
            let finds = || {
                let o = Command::new(shell)
                    .args(args)
                    .arg("command -v propel")
                    .env_clear()
                    .env("HOME", &home)
                    .env("PATH", profiles::SYSTEM_PATH)
                    .output()
                    .unwrap();
                String::from_utf8_lossy(&o.stdout).trim().to_owned()
            };
            // The host's login PATH (`bash -l` reads /etc/profile) may have a propel of its own.
            let ours = propel.display().to_string();
            assert_ne!(finds(), ours, "{shell}: not before");
            let (code, _, err) = run(&mut install_in(&t, &home, shell), &[]);
            assert_eq!(code, 0, "{shell}: {err}");
            assert_eq!(finds(), ours, "{shell}");

            let (_, out, err) = run(propel_in(&t, &home).env("SHELL", shell), &["doctor", "--json"]);
            let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}{err}"));
            let row = v["checks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["id"] == "path.shell")
                .unwrap_or_else(|| panic!("{shell}: {v}"))
                .clone();
            assert_eq!(row["status"], "pass", "{shell}: {row}");

            let (code, out, err) = uninstall_in(&t, &home);
            assert_eq!(code, 0, "{shell}: {out}{err}");
            assert_ne!(finds(), ours, "{shell}: not after");
        }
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
        // Signed, so a minisign on PATH lets it through to the check that refuses it.
        t.server.publish_signed(
            &t.keys,
            "propelmc/propel",
            "0.1.0",
            "SHA256SUMS",
            b"00  other\n".to_vec(),
            false,
        );
        let (code, _, err) = run(&mut install_sh(&t), &[]);
        assert_eq!(code, 1);
        assert!(err.contains("this release has no build for"), "{err}");
    }

    /// A `minisign` on PATH that logs its arguments, then exits with `code`.
    fn fake_minisign(t: &TestEnv, code: i32) -> PathBuf {
        let log = t.dir.path().join("minisign.args");
        std::fs::create_dir_all(t.path_dir()).unwrap();
        propel::testkit::write_exe(
            &t.path_dir().join("minisign"),
            &format!("#!/bin/sh\necho \"$*\" >> '{}'\nexit {code}\n", log.display()),
        );
        log
    }

    #[test]
    fn signatures_are_checked_with_minisign() {
        let t = TestEnv::new();
        publish_this_propel(&t, "0.1.0");
        let log = fake_minisign(&t, 0);
        let (code, _, err) = run(&mut install_sh(&t), &[]);
        assert_eq!(code, 0, "{err}");
        let args = std::fs::read_to_string(&log).unwrap();
        assert!(
            args.starts_with(&format!("-Vq -P {} -m ", key_line(&t.keys.public))),
            "{args}"
        );
        assert!(args.trim_end().ends_with("/SHA256SUMS"), "{args}");
        assert!(
            t.server
                .requests()
                .iter()
                .any(|r| r.ends_with("/SHA256SUMS.minisig")),
            "the signature is downloaded next to SHA256SUMS"
        );

        let t = TestEnv::new();
        publish_this_propel(&t, "0.1.0");
        fake_minisign(&t, 1);
        let (code, _, err) = run(&mut install_sh(&t), &["dev"]);
        assert_eq!(code, 1);
        assert!(
            err.contains("SHA256SUMS's signature doesn't verify with Propel's release key"),
            "{err}"
        );
        assert!(!t.root().bin().join("propel").exists());
    }

    /// With the real minisign (CI's Linux job installs it), a signature by another key fails.
    #[test]
    fn real_minisign_refuses_another_key() {
        if !["/usr/bin/minisign", "/bin/minisign"]
            .iter()
            .any(|p| Path::new(p).is_file())
        {
            return;
        }
        let t = TestEnv::new();
        publish_this_propel(&t, "0.1.0");
        let (code, _, err) = run(&mut install_sh(&t), &[]);
        assert_eq!(code, 0, "Propel's key verifies: {err}");
        let other = propel::testkit::Keys::generate();
        let (code, _, err) = run(
            install_sh(&t).env("PROPEL_INSTALL_PUBKEY", key_line(&other.public)),
            &[],
        );
        assert_eq!(code, 1);
        assert!(err.contains("signature doesn't verify"), "{err}");
    }

    /// A Mac that couldn't run a server hears so before anything is downloaded.
    #[test]
    fn a_mac_needs_apple_silicon_and_macos_15() {
        let t = TestEnv::new();
        let bin = t.dir.path().join("mac");
        std::fs::create_dir_all(&bin).unwrap();
        let path = format!("{}:{}", bin.display(), profiles::SYSTEM_PATH);
        for (arch, macos, refused) in [
            ("x86_64", "15.0", Some("needs a Mac with Apple silicon")),
            (
                "arm64",
                "14.7.1",
                Some("needs macOS 15 or later, and this Mac has 14.7.1"),
            ),
            ("arm64", "15.0", None),
            ("arm64", "26.4", None),
            ("arm64", "", None),
        ] {
            let tool = |name: &str, script: &str| {
                propel::testkit::write_exe(
                    &bin.join(name),
                    &format!("#!/bin/sh\ncase $* in\n{script}\nesac\n"),
                );
            };
            tool("uname", &format!("-s) echo Darwin ;;\n-m) echo {arch} ;;"));
            tool(
                "sysctl",
                &format!("*kern.osproductversion) echo '{macos}' ;;\n*) exit 1 ;;"),
            );
            let (code, _, err) = run(install_sh(&t).env("PATH", &path), &[]);
            // The test server has no build at all: who isn't refused fails at the download.
            assert_eq!(code, 1, "{err}");
            match refused {
                Some(why) => assert!(err.contains(why), "{err}"),
                None => assert!(!err.contains("needs"), "{macos}: {err}"),
            }
            assert_eq!(t.server.requests().is_empty(), refused.is_some());
        }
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
mod ps1 {
    use super::*;
    use common::run;

    /// The PowerShells this machine has: Windows PowerShell 5.1, and PowerShell 7 when installed.
    fn shells() -> Vec<&'static str> {
        let mut v = vec!["powershell.exe"];
        if Command::new("pwsh.exe")
            .args(["-NoProfile", "-Command", "exit 0"])
            .output()
            .is_ok_and(|o| o.status.success())
        {
            v.push("pwsh.exe");
        }
        v
    }

    fn install_ps1(t: &TestEnv, shell: &str) -> Command {
        let mut c = Command::new(shell);
        clean_env(t, &mut c);
        c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(repo_file("install.ps1"))
            .env("PROPEL_INSTALL_BASE", t.server.url(""))
            .env("PROPEL_INSTALL_PUBKEY", key_line(&t.keys.public))
            .env("GITHUB_PATH", t.dir.path().join("github_path"));
        c
    }

    #[test]
    fn installs_propel() {
        for shell in shells() {
            let t = TestEnv::new();
            publish_this_propel(&t, "0.1.0");
            let gh = t.dir.path().join("github_path");
            let (code, out, err) = run(&mut install_ps1(&t, shell), &["version"]);
            // `propel install version`: `version` is no module, so the install step fails after
            // propel is in place, and its exit code is the script's.
            assert_eq!(code, 14, "{shell}: {out}{err}");
            let bin = t.root().bin();
            assert!(bin.join("propel.exe").is_file());
            assert!(bin.join("ppl.exe").is_file());
            // The runner's TEMP may be an 8.3 short path, which PowerShell spells out in full.
            let listed = std::fs::read_to_string(&gh).unwrap();
            assert_eq!(
                std::fs::canonicalize(listed.trim()).unwrap(),
                std::fs::canonicalize(&bin).unwrap(),
                "{shell}"
            );
            // Again over the running copy's name: the old one is renamed aside.
            let (code, _, err) = run(&mut install_ps1(&t, shell), &[]);
            assert_eq!(code, 0, "{shell}: {err}");
            assert!(err.contains("Next  propel install dev"), "{shell}: {err}");
            // The new propel's first run (`--version`) removed what was renamed aside.
            assert!(!bin.join("propel.exe.old").exists(), "{shell}");
            assert!(!bin.join("ppl.exe.old").exists(), "{shell}");
        }
    }

    #[test]
    fn corrupt_or_missing_builds_install_nothing() {
        for shell in shells() {
            let t = TestEnv::new();
            publish_this_propel(&t, "0.1.0");
            t.server.publish(
                "propelmc/propel",
                "0.1.0",
                "propel-x86_64-pc-windows-msvc.exe",
                b"evil".to_vec(),
            );
            let (code, _, err) = run(&mut install_ps1(&t, shell), &[]);
            assert_eq!(code, 1, "{shell}: {err}");
            assert!(err.contains("the download is corrupt"), "{shell}: {err}");
            assert!(!t.root().bin().join("propel.exe").exists());

            let t = TestEnv::new();
            publish_this_propel(&t, "0.1.0");
            t.server.publish_signed(
                &t.keys,
                "propelmc/propel",
                "0.1.0",
                "SHA256SUMS",
                b"00  other\n".to_vec(),
                false,
            );
            let (code, _, err) = run(&mut install_ps1(&t, shell), &[]);
            assert_eq!(code, 1, "{shell}: {err}");
            assert!(err.contains("this release has no build for"), "{shell}: {err}");
            assert!(!t.root().bin().join("propel.exe").exists());
        }
    }

    #[test]
    fn pinned_versions() {
        for shell in shells() {
            let t = TestEnv::new();
            publish_this_propel(&t, "0.1.0");
            let (code, _, err) = run(install_ps1(&t, shell).env("PROPEL_VERSION", "v0.1.0"), &[]);
            assert_eq!(code, 0, "{shell}: {err}");
            assert!(
                t.server
                    .requests()
                    .iter()
                    .any(|r| r == "/propelmc/propel/releases/download/v0.1.0/SHA256SUMS")
            );
            let (code, _, err) = run(install_ps1(&t, shell).env("PROPEL_VERSION", "9.9.9"), &[]);
            assert_eq!(code, 1, "{shell}: {err}");
            assert!(err.contains("couldn't download"), "{shell}: {err}");
        }
    }

    /// A `minisign.cmd` on PATH that logs its arguments, then exits with `code`.
    fn fake_minisign(t: &TestEnv, code: i32) -> PathBuf {
        let log = t.dir.path().join("minisign.args");
        std::fs::create_dir_all(t.path_dir()).unwrap();
        std::fs::write(
            t.path_dir().join("minisign.cmd"),
            format!(
                "@echo off\r\necho %*>> \"{}\"\r\nexit /b {code}\r\n",
                log.display()
            ),
        )
        .unwrap();
        log
    }

    #[test]
    fn signatures_are_checked_with_minisign() {
        for shell in shells() {
            let t = TestEnv::new();
            publish_this_propel(&t, "0.1.0");
            let log = fake_minisign(&t, 0);
            let (code, _, err) = run(&mut install_ps1(&t, shell), &[]);
            assert_eq!(code, 0, "{shell}: {err}");
            let args = std::fs::read_to_string(&log).unwrap();
            assert!(
                args.starts_with(&format!("-Vq -P {} -m ", key_line(&t.keys.public))),
                "{shell}: {args}"
            );

            let t = TestEnv::new();
            publish_this_propel(&t, "0.1.0");
            fake_minisign(&t, 1);
            let (code, _, err) = run(&mut install_ps1(&t, shell), &[]);
            assert_eq!(code, 1, "{shell}: {err}");
            assert!(err.contains("signature doesn't verify"), "{shell}: {err}");
            assert!(!t.root().bin().join("propel.exe").exists());
        }
    }
}
