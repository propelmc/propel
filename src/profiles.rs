//! The PATH entries `install.sh` makes so that new shells find `propel`, interactive or not (its
//! `add_to_path` is the other half): `propel doctor` asks a new non-interactive shell for
//! `propel` ([`fresh_shell`]) and `propel uninstall --all` takes the entries out ([`remove`]).
//! Unix only: on Windows `install.ps1` sets the user's `Path`, which every new process gets.
//!
//! - **Profile lines.** `# Propel`, then [`posix_line`] (`<bin>` first on PATH unless it is on
//!   it already), appended once to `~/.profile`; to `~/.bash_profile`, else `~/.bash_login`, when
//!   one exists (`bash -l` reads that one instead of `.profile`); and by `$SHELL` to zsh's
//!   `~/.zshenv` (read by every zsh, `zsh -c` included) and `${ZDOTDIR:-~}/.zshrc`, bash's
//!   `~/.bashrc`, or fish's `~/.config/fish/conf.d/propel.fish` ([`fish_line`]). Earlier
//!   installers, and `propel doctor`'s fixes, write [`plain_line`]: the same entry.
//! - **Links.** `~/.local/bin/propel` and `ppl`, symlinks to `<bin>/propel` and `<bin>/ppl`, when
//!   that directory existed or was on PATH: wherever it is on the session's PATH, a program that
//!   reads no profile at all (non-interactive bash) finds them too.
//!
//! [`remove`] takes out exactly those: a line equal to one of the three (with the `# Propel`
//! comment and the blank line the installer put before it), a profile that leaves empty, and a
//! link to `<bin>`'s namesake. Anything else in those files, and every other file in
//! `~/.local/bin`, stays. A profile that is a symlink (dotfiles) is rewritten where it points.

use crate::ctx::Env;
use crate::error::Error;
use crate::process::Cmd;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What `install.sh` writes to a POSIX profile: `<bin>` first on PATH, once.
pub fn posix_line(bin: &Path) -> String {
    let b = bin.display();
    format!(r#"case ":$PATH:" in *":{b}:"*) ;; *) export PATH="{b}:$PATH" ;; esac"#)
}

/// What earlier installers wrote, and `propel doctor`'s fixes do.
pub fn plain_line(bin: &Path) -> String {
    format!(r#"export PATH="{}:$PATH""#, bin.display())
}

/// fish's line, in `conf.d/propel.fish`.
pub fn fish_line(bin: &Path) -> String {
    format!(r#"fish_add_path "{}""#, bin.display())
}

/// The directory `install.sh` links `propel` and `ppl` into.
pub fn local_bin(home: &Path) -> PathBuf {
    home.join(".local/bin")
}

/// The system PATH a new non-interactive shell starts from: what launchd gives macOS apps, and
/// the directories every Linux has.
pub const SYSTEM_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

/// How long the new shell may take to answer.
pub const FRESH_SHELL_TIMEOUT: Duration = Duration::from_secs(5);

/// `$SHELL` started as a script or a coding agent starts it, asked for `propel`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreshShell {
    /// `zsh -c`, for messages.
    pub how: String,
    /// `<shell> [-l] -c 'command -v propel'` with only HOME, USER, LOGNAME, SHELL, TMPDIR and
    /// [`SYSTEM_PATH`].
    pub cmd: Cmd,
    /// A command that puts `<bin>` on that shell's PATH: the line for the file it reads.
    pub fix: String,
}

/// The check for `$SHELL`, `None` when it isn't set or isn't one of zsh, bash, fish, sh, dash
/// and ksh. zsh and fish run as `-c`, which reads `~/.zshenv` and fish's `conf.d`. bash, sh, dash
/// and ksh run as `-l -c`: a non-interactive one reads no file and has only the PATH it inherits,
/// which the login session's profile (the same files `-l` reads) gave its parents.
pub fn fresh_shell(env: &Env, bin: &Path) -> Option<FreshShell> {
    let shell = env.str("SHELL")?;
    let home = PathBuf::from(env.str("HOME")?);
    let name = Path::new(shell).file_name()?.to_str()?.to_owned();
    let (login, file, line) = match name.as_str() {
        "zsh" => (false, ".zshenv", plain_line(bin)),
        "fish" => (false, ".config/fish/conf.d/propel.fish", fish_line(bin)),
        "bash" => (true, bash_login_file(&home), plain_line(bin)),
        "sh" | "dash" | "ksh" => (true, ".profile", plain_line(bin)),
        _ => return None,
    };
    let mut fix = format!("echo '{line}' >> ~/{file}");
    if let Some((dir, _)) = file.rsplit_once('/') {
        fix = format!("mkdir -p ~/{dir} && {fix}");
    }
    let mut cmd = Cmd::new(shell).clear_env().timeout(FRESH_SHELL_TIMEOUT);
    if login {
        cmd = cmd.arg("-l");
    }
    cmd = cmd.args(["-c", "command -v propel"]);
    cmd = cmd.env("PATH", Some(SYSTEM_PATH.into()));
    for k in ["HOME", "USER", "LOGNAME", "SHELL", "TMPDIR"] {
        if let Some(v) = env.get(k) {
            cmd = cmd.env(k, Some(v.to_owned()));
        }
    }
    Some(FreshShell {
        how: format!("{name} {}-c", if login { "-l " } else { "" }),
        cmd,
        fix,
    })
}

/// The file `bash -l` reads under `home`: the first of `.bash_profile` and `.bash_login` that
/// exists, else `.profile`.
fn bash_login_file(home: &Path) -> &'static str {
    [".bash_profile", ".bash_login"]
        .into_iter()
        .find(|f| home.join(f).is_file())
        .unwrap_or(".profile")
}

/// What [`remove`] took out, and what it couldn't.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Removed {
    /// Profiles a line came out of.
    pub profiles: Vec<PathBuf>,
    /// Links removed from `~/.local/bin`.
    pub links: Vec<PathBuf>,
    /// Why a profile or a link stayed.
    pub kept: Vec<String>,
}

/// Every file `install.sh` may have written a line to, whatever the shell was.
fn profiles(env: &Env) -> Vec<PathBuf> {
    let Some(home) = env.str("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    let mut v: Vec<PathBuf> = [
        ".profile",
        ".bash_profile",
        ".bash_login",
        ".bashrc",
        ".zshenv",
        ".zshrc",
        ".config/fish/conf.d/propel.fish",
    ]
    .iter()
    .map(|f| home.join(f))
    .collect();
    if let Some(z) = env.str("ZDOTDIR") {
        let rc = Path::new(z).join(".zshrc");
        if !v.contains(&rc) {
            v.push(rc);
        }
    }
    v
}

/// Takes `<bin>`'s PATH entries out of the shell profiles and `~/.local/bin`.
pub fn remove(env: &Env, bin: &Path) -> Removed {
    let mut r = Removed::default();
    let ours = [posix_line(bin), plain_line(bin), fish_line(bin)];
    for p in profiles(env) {
        let Ok(text) = std::fs::read_to_string(&p) else {
            continue;
        };
        let Some(rest) = strip(&text, &ours) else {
            continue;
        };
        match rewrite(&p, &rest) {
            Ok(()) => r.profiles.push(p),
            Err(e) => r.kept.push(e.message),
        }
    }
    let Some(home) = env.str("HOME") else {
        return r;
    };
    let dir = local_bin(Path::new(home));
    if dir == bin {
        return r;
    }
    for n in ["propel", "ppl"] {
        let link = dir.join(n);
        if std::fs::read_link(&link).is_ok_and(|t| t == bin.join(n)) {
            match std::fs::remove_file(&link) {
                Ok(()) => r.links.push(link),
                Err(e) => r.kept.push(Error::io(link.display(), &e).message),
            }
        }
    }
    r
}

/// `text` without the lines in `ours` (and the `# Propel` comment and blank line before one);
/// `None` when it has none.
fn strip(text: &str, ours: &[String]) -> Option<String> {
    let bare = |l: &str| l.trim_end_matches(['\n', '\r']).to_owned();
    let mut out: Vec<&str> = Vec::new();
    let mut changed = false;
    for l in text.split_inclusive('\n') {
        if !ours.contains(&bare(l)) {
            out.push(l);
            continue;
        }
        changed = true;
        if out.last().is_some_and(|p| bare(p) == "# Propel") {
            out.pop();
            if out.last().is_some_and(|p| bare(p).is_empty()) {
                out.pop();
            }
        }
    }
    changed.then(|| out.concat())
}

/// Writes `text` to the profile `p` (where it points, keeping its permissions); an empty one
/// that is no symlink goes.
fn rewrite(p: &Path, text: &str) -> crate::error::Result<()> {
    let io = |e: std::io::Error| Error::io(p.display(), &e);
    let link = std::fs::symlink_metadata(p).map_err(io)?.is_symlink();
    if text.is_empty() && !link {
        return std::fs::remove_file(p).map_err(io);
    }
    let real = std::fs::canonicalize(p).map_err(io)?;
    let perms = std::fs::metadata(&real).map_err(io)?.permissions();
    crate::fsx::write_atomic(&real, text.as_bytes())?;
    std::fs::set_permissions(&real, perms).map_err(io)
}

#[cfg(test)]
mod tests;
