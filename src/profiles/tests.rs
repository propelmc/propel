use super::*;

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
        let after = strip(&format!("{before}{}", block(&line)), &ours).unwrap();
        let want = if before == "a" { "a\n" } else { before };
        assert_eq!(after, want, "{before:?}");
    }
    // A bare line (doctor's fix), CRLF, and others kept.
    let text = format!(
        "x\r\n{}\r\n{MARKER}\nexport PATH=\"/other:$PATH\"\ny\n",
        plain_line(Path::new("/b"))
    );
    assert_eq!(
        strip(&text, &ours).unwrap(),
        "x\r\n# Propel\nexport PATH=\"/other:$PATH\"\ny\n"
    );
    // A comment alone, or a line that only contains ours, stays.
    assert_eq!(strip(&format!("# Propel\n  {line}\n"), &ours), None);
    assert_eq!(strip("", &ours), None);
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
    let r = remove(&e, &bin);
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
    assert_eq!(remove(&e, &bin), Removed::default());

    // A link spelled through the symlinked root is ours too.
    std::os::unix::fs::symlink(alias.join("bin/propel"), lb.join("propel")).unwrap();
    assert_eq!(remove(&e, &bin).links, [lb.join("propel")]);

    // ~/.local/bin as <bin> itself: its files are propel, not links to it.
    let r = remove(&e, &lb);
    assert!(r.links.is_empty());
    // No HOME: nothing to look at.
    let mut e = env(&home, "/bin/zsh");
    e.remove("HOME");
    assert_eq!(remove(&e, &bin), Removed::default());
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
    let lb = home.join(".local/bin");
    std::fs::create_dir_all(&lb).unwrap();
    std::fs::create_dir_all(home.join(".config/fish/conf.d")).unwrap();
    std::fs::write(home.join(".zshenv"), format!("x\n{}\n", plain_line(&bin))).unwrap();
    std::os::unix::fs::symlink(bin.join("ppl"), lb.join("ppl")).unwrap();
    let mode = |p: &Path, m| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
    mode(&home, 0o555);
    mode(&lb, 0o555);
    let r = remove(&env(&home, "/bin/zsh"), &bin);
    mode(&home, 0o755);
    mode(&lb, 0o755);
    assert!(r.profiles.is_empty() && r.links.is_empty(), "{r:?}");
    assert_eq!(r.kept.len(), 2, "{:?}", r.kept);
    // fish's emptied file in a read-only directory can't be removed either.
    std::fs::write(home.join(FISH_FILE), block(&fish_line(&bin))).unwrap();
    let conf = home.join(".config/fish/conf.d");
    mode(&conf, 0o555);
    let r = remove(&env(&home, "/bin/zsh"), &bin);
    mode(&conf, 0o755);
    assert_eq!(r.kept.len(), 1, "{r:?}");
    assert!(r.kept[0].contains("propel.fish"), "{r:?}");
    // A profile link that leads nowhere can't be rewritten.
    std::fs::remove_file(home.join(".zshenv")).unwrap();
    std::fs::remove_file(home.join(FISH_FILE)).unwrap();
    assert!(rewrite(&home.join(".zshenv"), "x", false).is_err());
}
