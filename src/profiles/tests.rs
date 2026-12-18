use super::*;
#[cfg(unix)]
use crate::testkit::FakeRunner;
#[cfg(unix)]
use std::sync::Arc;

/// fish's file under `~/.config`, where fish looks without `XDG_CONFIG_HOME`.
#[cfg(unix)]
const FISH_FILE: &str = ".config/fish/conf.d/propel.fish";

/// [`remove`] where fish runs nothing.
#[cfg(unix)]
fn rm(env: &Env, bin: &Path) -> Removed {
    remove(env, &Arc::new(FakeRunner::default()), bin)
}

#[cfg(unix)] // only fresh_shells, which is Unix-only
fn env(home: &Path, shell: &str) -> Env {
    use std::ffi::OsString;
    Env::from_pairs([
        ("HOME", home.as_os_str().to_owned()),
        ("SHELL", OsString::from(shell)),
        ("USER", OsString::from("u")),
        ("PATH", OsString::from("/opt/mine:/usr/bin")),
        ("SECRET", OsString::from("x")),
    ])
}

#[test]
fn lines() {
    let bin = Path::new("/home/u/.propel/bin");
    assert_eq!(
        posix_line(bin),
        r#"case ":$PATH:" in *":/home/u/.propel/bin:"*) ;; *) export PATH="/home/u/.propel/bin:$PATH" ;; esac"#
    );
    assert_eq!(plain_line(bin), r#"export PATH="/home/u/.propel/bin:$PATH""#);
    assert_eq!(fish_line(bin), r#"fish_add_path -g "/home/u/.propel/bin""#);
    assert_eq!(block("x"), "\n# Propel\nx\n");
    for l in [posix_line(bin), plain_line(bin), fish_line(bin)] {
        assert_eq!(line_dir(&l), Some("/home/u/.propel/bin"), "{l}");
    }
    assert_eq!(
        line_dir(r#"fish_add_path "/b""#),
        Some("/b"),
        "an earlier installer's"
    );
    for other in [
        r#"case ":$PATH:" in *":/a:"*) ;; *) export PATH="/b:$PATH" ;; esac"#,
        r#"case ":$PATH:" in *":/a"#,
        r#"case ":$PATH:" in *":/a:"*) ;; *) export PATH="/a:$PATH""#,
        r#"export PATH="/a""#,
        "  export PATH=\"/a:$PATH\"",
        "fish_add_path /a",
        "",
    ] {
        assert_eq!(line_dir(other), None, "{other}");
    }
    assert!(line_safe(bin));
    for c in ["\"", "$", "`", "\\"] {
        assert!(!line_safe(Path::new(&format!("/a{c}b"))), "{c}");
    }
}

/// The line itself, run by the shells this machine has (no profile of the user's read).
#[cfg(unix)]
#[test]
fn posix_line_puts_bin_first_once() {
    let bin = Path::new("/p/bin");
    let script = format!(
        "PATH=/usr/bin:/bin\n{l}\n{l}\necho \"$PATH\"\n",
        l = posix_line(bin)
    );
    let home = tempfile::tempdir().unwrap();
    for (sh, flags) in [
        ("/bin/sh", &[][..]),
        ("/bin/bash", &["--norc", "--noprofile"][..]),
        ("/bin/zsh", &["-f"][..]),
    ] {
        if !Path::new(sh).is_file() {
            continue;
        }
        let o = std::process::Command::new(sh)
            .args(flags)
            .args(["-c", &script])
            .env_clear()
            .env("HOME", home.path())
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&o.stdout),
            "/p/bin:/usr/bin:/bin\n",
            "{sh}"
        );
    }
}

#[test]
#[cfg(unix)] // Unix shell paths and quoting; Windows paths never reach a shell profile
fn fresh_shells() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path();
    let bin = Path::new("/p/bin");
    let s = fresh_shell(&env(home, "/bin/zsh"), bin).unwrap();
    assert_eq!(s.how, "zsh -c");
    assert_eq!(s.cmd.program, Path::new("/bin/zsh"));
    assert_eq!(s.cmd.args, ["-c", "command -v propel"]);
    assert!(s.cmd.clear_env);
    assert_eq!(s.cmd.timeout, Some(FRESH_SHELL_TIMEOUT));
    let vars: Vec<&str> = s.cmd.env.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        vars,
        ["PATH", "HOME", "USER", "SHELL"],
        "only these, the system PATH"
    );
    assert_eq!(s.cmd.env[0].1.as_deref(), Some(std::ffi::OsStr::new(SYSTEM_PATH)));
    assert_eq!(s.fix, r#"echo 'export PATH="/p/bin:$PATH"' >> ~/.zshenv"#);

    // ZDOTDIR goes along to zsh, which then reads its .zshenv.
    let mut e = env(home, "/bin/zsh");
    e.set("ZDOTDIR", home.join("z"));
    let s = fresh_shell(&e, bin).unwrap();
    assert!(s.cmd.env.iter().any(|(k, _)| k == "ZDOTDIR"));
    assert_eq!(
        s.fix,
        r#"mkdir -p ~/z && echo 'export PATH="/p/bin:$PATH"' >> ~/z/.zshenv"#
    );
    e.set("ZDOTDIR", "/etc/zdot");
    assert!(
        fresh_shell(&e, bin)
            .unwrap()
            .fix
            .ends_with(" >> /etc/zdot/.zshenv")
    );
    e.set("SHELL", "/bin/bash");
    assert!(
        !fresh_shell(&e, bin)
            .unwrap()
            .cmd
            .env
            .iter()
            .any(|(k, _)| k == "ZDOTDIR")
    );

    let s = fresh_shell(&env(home, "/usr/local/bin/fish"), bin).unwrap();
    assert_eq!(s.how, "fish -c");
    assert_eq!(
        s.fix,
        r#"mkdir -p ~/.config/fish/conf.d && echo 'fish_add_path -g "/p/bin"' >> ~/.config/fish/conf.d/propel.fish"#
    );

    // fish's directory is $XDG_CONFIG_HOME/fish when that is absolute; it goes along too.
    let mut e = env(home, "/usr/local/bin/fish");
    e.set("XDG_CONFIG_HOME", home.join("xdg"));
    let s = fresh_shell(&e, bin).unwrap();
    assert!(s.fix.ends_with(" >> ~/xdg/fish/conf.d/propel.fish"), "{}", s.fix);
    assert!(s.cmd.env.iter().any(|(k, _)| k == "XDG_CONFIG_HOME"));
    e.set("XDG_CONFIG_HOME", "rel");
    let s = fresh_shell(&e, bin).unwrap();
    assert!(
        s.fix.ends_with(" >> ~/.config/fish/conf.d/propel.fish"),
        "{}",
        s.fix
    );
    assert!(!s.cmd.env.iter().any(|(k, _)| k == "XDG_CONFIG_HOME"));
    e.set("XDG_CONFIG_HOME", home.join("xdg"));
    e.set("SHELL", "/bin/zsh");
    assert!(
        !fresh_shell(&e, bin)
            .unwrap()
            .cmd
            .env
            .iter()
            .any(|(k, _)| k == "XDG_CONFIG_HOME"),
        "fish's alone"
    );

    // A directory to make is quoted on its own.
    e.set("XDG_CONFIG_HOME", home.join("my config"));
    e.set("SHELL", "/usr/bin/fish");
    assert_eq!(
        fresh_shell(&e, bin).unwrap().fix,
        r#"mkdir -p ~/'my config/fish/conf.d' && echo 'fish_add_path -g "/p/bin"' >> ~/'my config/fish/conf.d/propel.fish'"#
    );

    // bash -l reads .bash_profile, else .bash_login, else .profile.
    let bash = || fresh_shell(&env(home, "/bin/bash"), bin).unwrap();
    assert_eq!(bash().how, "bash -l -c");
    assert_eq!(bash().cmd.args, ["-l", "-c", "command -v propel"]);
    assert!(bash().fix.ends_with(" >> ~/.profile"), "{}", bash().fix);
    std::fs::write(home.join(".bash_login"), "").unwrap();
    assert!(bash().fix.ends_with(" >> ~/.bash_login"), "{}", bash().fix);
    std::fs::write(home.join(".bash_profile"), "").unwrap();
    assert!(bash().fix.ends_with(" >> ~/.bash_profile"), "{}", bash().fix);

    for sh in ["/bin/sh", "/bin/dash", "/bin/ksh"] {
        let s = fresh_shell(&env(home, sh), bin).unwrap();
        assert!(s.how.ends_with(" -l -c"), "{}", s.how);
        assert!(s.fix.ends_with(" >> ~/.profile"), "{}", s.fix);
    }
    // TMPDIR goes along when set.
    let mut e = env(home, "/bin/zsh");
    e.set("TMPDIR", "/tmp/x");
    assert!(
        fresh_shell(&e, bin)
            .unwrap()
            .cmd
            .env
            .iter()
            .any(|(k, _)| k == "TMPDIR")
    );

    // A quote in the path is quoted; what a profile line can't hold is said instead.
    let s = fresh_shell(&env(home, "/bin/zsh"), Path::new("/o'b/bin")).unwrap();
    assert_eq!(s.fix, r#"echo 'export PATH="/o'\''b/bin:$PATH"' >> ~/.zshenv"#);
    let s = fresh_shell(&env(home, "/bin/zsh"), Path::new("/a$b/bin")).unwrap();
    assert_eq!(s.fix, "add /a$b/bin to PATH in ~/.zshenv, quoting it by hand");

    // Unknown shells, and no SHELL or HOME: no check.
    assert!(fresh_shell(&env(home, "/bin/tcsh"), bin).is_none());
    assert!(fresh_shell(&env(home, "/"), bin).is_none());
    let mut e = env(home, "/bin/zsh");
    e.remove("SHELL");
    assert!(fresh_shell(&e, bin).is_none());
    let mut e = env(home, "/bin/zsh");
    e.remove("HOME");
    assert!(fresh_shell(&e, bin).is_none());
}

#[test]
fn quoting() {
    assert_eq!(quote("/a/b.c"), "/a/b.c");
    assert_eq!(quote("a b"), "'a b'");
    assert_eq!(quote("o'b"), r"'o'\''b'");
}

#[test]
fn strips_only_ours() {
    let ours = |l: &str| line_dir(l) == Some("/b");
    let line = posix_line(Path::new("/b"));
    // What the installer appended comes out exactly, whatever was there before.
    for before in ["", "a\n", "a\n\n", "a"] {
        for unmarked in [false, true] {
            let after = strip(&format!("{before}{}", block(&line)), &ours, unmarked).unwrap();
            let want = if before == "a" { "a\n" } else { before };
            assert_eq!(after, want, "{before:?}");
        }
    }
    // A bare line (doctor's fix) only with `unmarked`; CRLF, and others kept.
    let text = format!(
        "x\r\n{}\r\n{MARKER}\nexport PATH=\"/other:$PATH\"\ny\n",
        plain_line(Path::new("/b"))
    );
    assert_eq!(
        strip(&text, &ours, true).unwrap(),
        "x\r\n# Propel\nexport PATH=\"/other:$PATH\"\ny\n"
    );
    assert_eq!(strip(&text, &ours, false), None);
    // A comment alone, or a line that only contains ours, stays.
    assert_eq!(strip(&format!("# Propel\n  {line}\n"), &ours, true), None);
    assert_eq!(strip("", &ours, true), None);
}

#[cfg(unix)]
#[test]
fn removes_lines_and_links() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let bin = d.path().join("root/bin");
    std::fs::create_dir_all(home.join(".local/bin")).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    let w = |f: &str, s: &str| {
        let p = home.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    };
    w(".zshenv", &block(&posix_line(&bin)));
    w(".zshrc", &format!("alias x=y\n{}", block(&plain_line(&bin))));
    w(".bashrc", "untouched\n");
    w(
        FISH_FILE,
        &block(r#"fish_add_path "PLACEHOLDER""#).replace("PLACEHOLDER", &bin.display().to_string()),
    );
    // install.sh's spelling of <bin> may differ: a doubled slash, a `.`, or a symlinked directory.
    let alias = d.path().join("alias");
    std::os::unix::fs::symlink(d.path().join("root"), &alias).unwrap();
    let spelled = format!("{}//./bin", d.path().join("root").display());
    w(".bash_profile", &block(&plain_line(Path::new(&spelled))));
    w(".bash_login", &block(&posix_line(&alias.join("bin"))));
    // A dotfiles symlink is rewritten where it points, keeping its mode.
    let dotfiles = d.path().join("dotfiles/profile");
    std::fs::create_dir_all(dotfiles.parent().unwrap()).unwrap();
    std::fs::write(&dotfiles, block(&posix_line(&bin))).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&dotfiles, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::os::unix::fs::symlink(&dotfiles, home.join(".profile")).unwrap();
    // ZDOTDIR's files too.
    let zdot = d.path().join("zdot");
    std::fs::create_dir_all(&zdot).unwrap();
    std::fs::write(zdot.join(".zshrc"), format!("z\n{}", block(&posix_line(&bin)))).unwrap();
    std::fs::write(zdot.join(".zshenv"), block(&posix_line(&bin))).unwrap();
    // Links: ours go (one through the symlinked root), another's stays.
    let lb = home.join(".local/bin");
    std::os::unix::fs::symlink(bin.join("propel"), lb.join("propel")).unwrap();
    std::os::unix::fs::symlink("/elsewhere/ppl", lb.join("ppl")).unwrap();
    std::fs::write(bin.join("propel"), "").unwrap();

    let mut e = env(&home, "/bin/zsh");
    e.set("ZDOTDIR", &zdot);
    let r = rm(&e, &bin);
    assert!(r.kept.is_empty(), "{:?}", r.kept);
    let mut got = r.profiles.clone();
    got.sort();
    let mut want = vec![
        home.join(".profile"),
        home.join(".bash_profile"),
        home.join(".bash_login"),
        home.join(".zshenv"),
        home.join(".zshrc"),
        home.join(FISH_FILE),
        zdot.join(".zshrc"),
        zdot.join(".zshenv"),
    ];
    want.sort();
    assert_eq!(got, want);
    assert_eq!(r.links, [lb.join("propel")]);
    // Emptied profiles stay (an empty .bash_profile still matters); fish's own file goes.
    for f in [".zshenv", ".bash_profile", ".bash_login"] {
        assert_eq!(std::fs::read_to_string(home.join(f)).unwrap(), "", "{f}");
    }
    assert!(!home.join(FISH_FILE).exists());
    assert_eq!(
        std::fs::read_to_string(home.join(".zshrc")).unwrap(),
        "alias x=y\n"
    );
    assert_eq!(
        std::fs::read_to_string(home.join(".bashrc")).unwrap(),
        "untouched\n"
    );
    assert_eq!(std::fs::read_to_string(zdot.join(".zshrc")).unwrap(), "z\n");
    assert!(home.join(".profile").is_symlink(), "the link stays");
    assert_eq!(std::fs::read_to_string(&dotfiles).unwrap(), "");
    assert_eq!(
        std::fs::metadata(&dotfiles).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!lb.join("propel").exists());
    assert!(lb.join("ppl").is_symlink());
    // Again: nothing left to take out.
    assert_eq!(rm(&e, &bin), Removed::default());

    // A link spelled through the symlinked root is ours too.
    std::os::unix::fs::symlink(alias.join("bin/propel"), lb.join("propel")).unwrap();
    assert_eq!(rm(&e, &bin).links, [lb.join("propel")]);

    // ~/.local/bin as <bin> itself: its files are propel, not links to it.
    let r = rm(&e, &lb);
    assert!(r.links.is_empty());
    // No HOME: nothing to look at.
    let mut e = env(&home, "/bin/zsh");
    e.remove("HOME");
    assert_eq!(rm(&e, &bin), Removed::default());
}

#[cfg(unix)]
#[test]
fn what_cant_be_changed_is_kept() {
    use std::os::unix::fs::PermissionsExt;
    if crate::testkit::this_uid() == 0 {
        return; // root writes read-only directories anyway
    }
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let bin = d.path().join("bin");
    crate::testkit::write_exe(&bin.join("propel"), "");
    let lb = home.join(".local/bin");
    std::fs::create_dir_all(&lb).unwrap();
    std::fs::create_dir_all(home.join(".config/fish/conf.d")).unwrap();
    std::fs::write(home.join(".zshenv"), format!("x\n{}\n", plain_line(&bin))).unwrap();
    std::os::unix::fs::symlink(bin.join("ppl"), lb.join("ppl")).unwrap();
    let mode = |p: &Path, m| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
    mode(&home, 0o555);
    mode(&lb, 0o555);
    let r = rm(&env(&home, "/bin/zsh"), &bin);
    mode(&home, 0o755);
    mode(&lb, 0o755);
    assert!(r.profiles.is_empty() && r.links.is_empty(), "{r:?}");
    assert_eq!(r.kept.len(), 2, "{:?}", r.kept);
    // fish's emptied file in a read-only directory can't be removed either.
    std::fs::write(home.join(FISH_FILE), block(&fish_line(&bin))).unwrap();
    let conf = home.join(".config/fish/conf.d");
    mode(&conf, 0o555);
    let r = rm(&env(&home, "/bin/zsh"), &bin);
    mode(&conf, 0o755);
    assert_eq!(r.kept.len(), 1, "{r:?}");
    assert!(r.kept[0].contains("propel.fish"), "{r:?}");
    // A profile link that leads nowhere can't be rewritten.
    std::fs::remove_file(home.join(".zshenv")).unwrap();
    std::fs::remove_file(home.join(FISH_FILE)).unwrap();
    assert!(rewrite(&home.join(".zshenv"), "x", false).is_err());
}

#[test]
fn reads_fish_user_paths() {
    let text = "# This file contains fish universal variable definitions.\n# VERSION: 3.0\n\
        SETUVAR fish_greeting:\\x1d\n\
        SETUVAR --export --path fish_user_paths:/opt/homebrew/bin\\x1e/home/u/\\x2epropel/bin\\x1e/caf\\u00e9\\x1e/\\U0001f680\\x1e/a\\\\b\n";
    assert_eq!(
        fish_user_paths(text),
        [
            "/opt/homebrew/bin",
            "/home/u/.propel/bin",
            "/café",
            "/🚀",
            "/a\\b"
        ]
    );
    assert_eq!(fish_user_paths("SETUVAR fish_user_paths:/a"), ["/a"]);
    // As fish 3.6 and 4.8 write `fish_add_path /root/.propel/bin "/a b/café" /opt/x`.
    assert_eq!(
        fish_user_paths(r"SETUVAR fish_user_paths:/opt/x\x1e/a\x20b/caf\u00e9\x1e/root/\x2epropel/bin"),
        ["/opt/x", "/a b/café", "/root/.propel/bin"]
    );
    for none in [
        "",
        "SETUVAR other:/a",
        "SET fish_user_paths:/a",
        "SETUVAR fish_user_paths:/a\\q",
        "SETUVAR fish_user_paths:/a\\x2",
        "SETUVAR fish_user_paths:/a\\xzz",
        "SETUVAR fish_user_paths:/a\\Uffffffff",
        "SETUVAR fish_user_paths:/a\\",
    ] {
        assert!(fish_user_paths(none).is_empty(), "{none}");
    }
}

/// `fish_variables` with `entries` as `fish_user_paths`, as fish writes it.
#[cfg(unix)]
fn fish_variables(entries: &[impl AsRef<str>]) -> String {
    let enc = |p: &str| {
        p.chars()
            .map(|c| match c {
                c if c.is_ascii_alphanumeric() || c == '/' || c == '_' => c.to_string(),
                c => format!("\\x{:02x}", c as u32),
            })
            .collect::<String>()
    };
    let v: Vec<String> = entries.iter().map(|e| enc(e.as_ref())).collect();
    format!(
        "# VERSION: 3.0\nSETUVAR fish_greeting:hi\nSETUVAR --path fish_user_paths:{}\n",
        v.join("\\x1e")
    )
}

/// fish's universal `fish_user_paths` (an earlier installer's unscoped `fish_add_path`): erased
/// by fish, in `~/.config/fish` and `$XDG_CONFIG_HOME/fish`, and what fish leaves said.
#[cfg(unix)]
#[test]
fn removes_fish_universal_paths() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let bin = d.path().join("root/bin");
    crate::testkit::write_exe(&bin.join("propel"), "");
    let alias = d.path().join("alias");
    std::os::unix::fs::symlink(d.path().join("root"), &alias).unwrap();
    let alias_bin = alias.join("bin").display().to_string();
    let bin_s = bin.display().to_string();
    let xdg = d.path().join("xdg");
    let vars = home.join(".config/fish/fish_variables");
    let xvars = xdg.join("fish/fish_variables");
    for (f, conf) in [
        (&vars, home.join(FISH_FILE)),
        (&xvars, xdg.join("fish/conf.d/propel.fish")),
    ] {
        std::fs::create_dir_all(conf.parent().unwrap()).unwrap();
        std::fs::write(&conf, block(&format!("fish_add_path \"{bin_s}\""))).unwrap();
        std::fs::write(f, fish_variables(&["/opt/x", &bin_s, &alias_bin])).unwrap();
    }
    let mut e = env(&home, "/usr/bin/fish");
    e.set("XDG_CONFIG_HOME", &xdg);
    // fish: erases what it is given, as `set -U -e` would.
    let runner = Arc::new(FakeRunner::default());
    let f = xvars.clone();
    runner.on(
        |c| c.program == Path::new("/usr/bin/fish"),
        move |c| {
            let gone: Vec<String> = c.args[2..]
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            let text = std::fs::read_to_string(&f).unwrap();
            let left: Vec<String> = fish_user_paths(&text)
                .into_iter()
                .filter(|p| !gone.contains(p))
                .collect();
            std::fs::write(&f, fish_variables(&left)).unwrap();
            crate::process::Output::ok("")
        },
    );
    let r = remove(&e, &runner, &bin);
    assert!(r.kept.is_empty(), "{:?}", r.kept);
    let calls = runner.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].args[..2], ["-c", FISH_ERASE]);
    assert_eq!(calls[0].args[2..], [bin_s.as_str(), alias_bin.as_str()]);
    assert_eq!(calls[0].timeout, Some(FRESH_SHELL_TIMEOUT));
    assert_eq!(
        calls[0].env,
        [
            ("HOME".to_owned(), Some(home.clone().into_os_string())),
            ("XDG_CONFIG_HOME".to_owned(), Some(xdg.clone().into_os_string())),
        ]
    );
    // fish's own (XDG's); ~/.config/fish's, which this fish never reads, stays as it was.
    assert_eq!(
        r.profiles,
        [
            home.join(FISH_FILE),
            xdg.join("fish/conf.d/propel.fish"),
            xvars.clone()
        ]
    );
    assert_eq!(
        fish_user_paths(&std::fs::read_to_string(&xvars).unwrap()),
        ["/opt/x"]
    );
    assert_eq!(
        fish_user_paths(&std::fs::read_to_string(&vars).unwrap()),
        ["/opt/x", bin_s.as_str(), alias_bin.as_str()]
    );
    // Nothing left: fish isn't run.
    assert_eq!(remove(&e, &runner, &bin), Removed::default());
    assert_eq!(runner.calls().len(), 1);

    // Without fish on PATH (nor as SHELL), or with one that changes nothing: said, with the
    // command that erases it. (No XDG_CONFIG_HOME: ~/.config/fish.)
    std::fs::write(&vars, fish_variables(&[&bin_s])).unwrap();
    let mut e = env(&home, "/bin/zsh");
    let r = rm(&e, &bin);
    assert!(r.profiles.is_empty(), "{r:?}");
    assert_eq!(r.kept.len(), 1, "{r:?}");
    assert!(r.kept[0].contains(&format!("still has {bin_s}")), "{r:?}");
    assert!(
        r.kept[0].ends_with(&format!("fish -c '{FISH_ERASE}' {}", quote(&bin_s))),
        "the script that erases it: {r:?}"
    );
    let path = d.path().join("path");
    std::fs::create_dir_all(&path).unwrap();
    crate::testkit::write_exe(&path.join("fish"), "");
    e.set("PATH", format!("/nonexistent:relative:{}", path.display()));
    let runner = Arc::new(FakeRunner::default());
    let r = remove(&e, &runner, &bin);
    assert_eq!(r.kept.len(), 1, "{r:?}");
    assert_eq!(runner.calls()[0].program, path.join("fish"));
    // A relative SHELL isn't run: PATH's fish is.
    e.set("SHELL", "fish");
    let runner = Arc::new(FakeRunner::default());
    let _ = remove(&e, &runner, &bin);
    assert_eq!(runner.calls()[0].program, path.join("fish"));
}

/// A `<bin>` shared with other programs (`PROPEL_HOME=~/.local`): only what the installer marked
/// comes out; a bare line and fish's entry may be the user's own.
#[cfg(unix)]
#[test]
fn a_shared_bin_keeps_its_other_entries() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let bin = home.join(".local/bin");
    crate::testkit::write_exe(&bin.join("propel"), "");
    crate::testkit::write_exe(&bin.join("uv"), "");
    let bare = plain_line(&bin);
    std::fs::write(
        home.join(".zshenv"),
        format!("{bare}\n{}", block(&posix_line(&bin))),
    )
    .unwrap();
    let vars = home.join(".config/fish/fish_variables");
    std::fs::create_dir_all(vars.parent().unwrap()).unwrap();
    let fish_vars = fish_variables(&[bin.display().to_string()]);
    std::fs::write(&vars, &fish_vars).unwrap();
    let runner = Arc::new(FakeRunner::default());
    let r = remove(&env(&home, "/usr/bin/fish"), &runner, &bin);
    assert_eq!(r.profiles, [home.join(".zshenv")], "{r:?}");
    assert!(r.kept.is_empty(), "{r:?}");
    assert_eq!(
        std::fs::read_to_string(home.join(".zshenv")).unwrap(),
        format!("{bare}\n")
    );
    assert_eq!(std::fs::read_to_string(&vars).unwrap(), fish_vars);
    assert!(runner.calls().is_empty());
}
