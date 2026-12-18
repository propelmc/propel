//! The PATH entries `install.sh` makes so that new shells find `propel`, interactive or not (its
//! `add_to_path` is the other half): `propel doctor` asks a new non-interactive shell for
//! `propel` ([`fresh_shell`]) and `propel uninstall --all` takes the entries out ([`remove`]).
//! Unix only: on Windows `install.ps1` sets the user's `Path`, which every new process gets.
//!
//! - **Profile lines.** [`MARKER`], then [`posix_line`] (`<bin>` first on PATH unless it is on
//!   it already), appended once ([`block`]) to `~/.profile`; to `~/.bash_profile`, else
//!   `~/.bash_login`, when one exists (`bash -l` reads that one instead of `.profile`); and by
//!   `$SHELL`: zsh `~/.zshenv` (read by every zsh, `zsh -c` included) and, with `ZDOTDIR` set,
//!   `$ZDOTDIR/.zshenv` (which a zsh that inherits it reads instead), and `${ZDOTDIR:-~}/.zshrc`;
//!   bash `~/.bashrc` (non-interactive bash reads no file at all); fish its own
//!   `~/.config/fish/conf.d/propel.fish` with [`fish_line`] (`-g`: fish's default universal
//!   variable would outlive the file). Earlier installers, and `propel doctor`'s fixes, write
//!   [`plain_line`] (fish: the unscoped `fish_add_path`): the same entry.
//! - **Links.** `~/.local/bin/propel` and `ppl`, symlinks to `<bin>/propel` and `<bin>/ppl`, when
//!   that directory existed or was on PATH: wherever it is on the session's PATH, a program that
//!   reads no profile at all finds them too. A file of another's there is never replaced.
//!
//! [`remove`] takes out exactly those: a line of one of those shapes whose directory is `<bin>`
//! (the same path however spelled: `install.sh` joins strings, `propel` resolves paths; or the
//! same directory once symlinks are resolved), with the [`MARKER`] and blank line the installer
//! put before it, and a link to `<bin>`'s namesake. Anything else stays: other lines, other
//! files in `~/.local/bin`, and a profile left empty (an empty `~/.bash_profile` still decides
//! what `bash -l` reads), but for fish's file, which is Propel's own. A profile that is a symlink
//! (dotfiles) is rewritten where it points, keeping its permissions. It knows the `ZDOTDIR` of
//! the shell it runs in, not the installer's.

use crate::ctx::Env;
use crate::error::Result;
use crate::fsx;
use crate::process::Cmd;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The comment before each line the installer adds.
pub const MARKER: &str = "# Propel";

/// What the installer appends for `line`: a blank line, [`MARKER`], `line`.
pub fn block(line: &str) -> String {
    format!("\n{MARKER}\n{line}\n")
}

const POSIX_HEAD: &str = r#"case ":$PATH:" in *":"#;
const POSIX_MID: &str = r#":"*) ;; *) export PATH=""#;
const POSIX_TAIL: &str = r#":$PATH" ;; esac"#;
const PLAIN_HEAD: &str = r#"export PATH=""#;
const PLAIN_TAIL: &str = r#":$PATH""#;
const FISH_HEADS: [&str; 2] = [r#"fish_add_path -g ""#, r#"fish_add_path ""#];

/// What `install.sh` writes to a POSIX profile: `<bin>` first on PATH, once.
pub fn posix_line(bin: &Path) -> String {
    let b = bin.display();
    format!("{POSIX_HEAD}{b}{POSIX_MID}{b}{POSIX_TAIL}")
}

/// What earlier installers wrote, and `propel doctor`'s fixes do.
pub fn plain_line(bin: &Path) -> String {
    format!("{PLAIN_HEAD}{}{PLAIN_TAIL}", bin.display())
}

/// fish's line, in `conf.d/propel.fish`.
pub fn fish_line(bin: &Path) -> String {
    format!(r#"{}{}""#, FISH_HEADS[0], bin.display())
}

/// The directory a line of one of the installer's shapes puts on PATH.
fn line_dir(line: &str) -> Option<&str> {
    if let Some(rest) = line.strip_prefix(POSIX_HEAD) {
        let (a, b) = rest.split_once(POSIX_MID)?;
        return (b.strip_suffix(POSIX_TAIL)? == a).then_some(a);
    }
    if let Some(rest) = line.strip_prefix(PLAIN_HEAD) {
        return rest.strip_suffix(PLAIN_TAIL);
    }
    FISH_HEADS
        .iter()
        .find_map(|h| line.strip_prefix(h)?.strip_suffix('"'))
}

/// Whether a profile line or a link target names `bin` (`real`: `bin` with symlinks resolved).
fn names(p: &Path, bin: &Path, real: Option<&Path>) -> bool {
    p == bin || real.is_some_and(|r| std::fs::canonicalize(p).is_ok_and(|c| c == r))
}

/// Whether `install.sh` can write `bin` into a profile line: none of `"`, `$`, `` ` ``, `\`.
pub fn line_safe(bin: &Path) -> bool {
    !bin.to_string_lossy().contains(['"', '$', '`', '\\'])
}

fn home(env: &Env) -> Option<PathBuf> {
    env.str("HOME").map(PathBuf::from)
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
    /// `<shell> [-l] -c 'command -v propel'` with only HOME, USER, LOGNAME, SHELL, TMPDIR,
    /// ZDOTDIR (zsh) and [`SYSTEM_PATH`].
    pub cmd: Cmd,
    /// What puts `<bin>` on that shell's PATH: a command appending the line to the file it reads.
    pub fix: String,
}

/// The check for `$SHELL`, `None` without `SHELL` or `HOME` or for a shell other than zsh, bash,
/// fish, sh, dash and ksh. zsh and fish run as `-c`, which reads `${ZDOTDIR:-~}/.zshenv` and
/// fish's `conf.d`. bash, sh, dash and ksh run as `-l -c`: a non-interactive one reads no file
/// and has only the PATH it inherits, which the login session's profile (the files `-l` reads)
/// gave its parents.
pub fn fresh_shell(env: &Env, bin: &Path) -> Option<FreshShell> {
    let shell = env.str("SHELL")?;
    let home = home(env)?;
    let name = Path::new(shell).file_name()?.to_str()?;
    let zdotdir = env.str("ZDOTDIR").filter(|_| name == "zsh").map(PathBuf::from);
    let (flags, file, line): (&[&str], PathBuf, String) = match name {
        "zsh" => (
            &["-c"],
            zdotdir.as_deref().unwrap_or(&home).join(".zshenv"),
            plain_line(bin),
        ),
        "fish" => (
            &["-c"],
            home.join(".config/fish/conf.d/propel.fish"),
            fish_line(bin),
        ),
        "bash" => (&["-l", "-c"], home.join(bash_login_file(&home)), plain_line(bin)),
        "sh" | "dash" | "ksh" => (&["-l", "-c"], home.join(".profile"), plain_line(bin)),
        _ => return None,
    };
    let shown = match file.strip_prefix(&home) {
        Ok(rel) => format!("~/{}", quote(&rel.to_string_lossy())),
        Err(_) => quote(&file.to_string_lossy()),
    };
    let fix = if !line_safe(bin) {
        format!("add {} to PATH in {shown}, quoting it by hand", bin.display())
    } else {
        let mut fix = format!("echo {} >> {shown}", quote(&line));
        if let Some((dir, _)) = shown.rsplit_once('/')
            && file.parent().is_some_and(|d| d != home && !d.is_dir())
        {
            fix = format!("mkdir -p {dir} && {fix}");
        }
        fix
    };
    let mut cmd = Cmd::new(shell)
        .clear_env()
        .timeout(FRESH_SHELL_TIMEOUT)
        .args(flags)
        .arg("command -v propel")
        .env("PATH", Some(SYSTEM_PATH.into()));
    for k in ["HOME", "USER", "LOGNAME", "SHELL", "TMPDIR"] {
        if let Some(v) = env.get(k) {
            cmd = cmd.env(k, Some(v.to_owned()));
        }
    }
    if let Some(z) = zdotdir {
        cmd = cmd.env("ZDOTDIR", Some(z.into_os_string()));
    }
    Some(FreshShell {
        how: format!("{name} {}", flags.join(" ")),
        cmd,
        fix,
    })
}

/// `s` as one shell word: as is when it is plain, else single-quoted.
fn quote(s: &str) -> String {
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+=:,@%".contains(c))
    {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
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

const FISH_FILE: &str = ".config/fish/conf.d/propel.fish";

/// Every file `install.sh` may have written a line to, whatever the shell was.
fn profiles(env: &Env, home: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = [
        ".profile",
        ".bash_profile",
        ".bash_login",
        ".bashrc",
        ".zshenv",
        ".zshrc",
        FISH_FILE,
    ]
    .iter()
    .map(|f| home.join(f))
    .collect();
    if let Some(z) = env.str("ZDOTDIR") {
        for f in [".zshenv", ".zshrc"] {
            let p = Path::new(z).join(f);
            if !v.contains(&p) {
                v.push(p);
            }
        }
    }
    v
}

/// Takes `<bin>`'s PATH entries out of the shell profiles and `~/.local/bin`. Run it while `<bin>`
/// is still there: a line spelling it through a symlink is recognised by resolving both.
pub fn remove(env: &Env, bin: &Path) -> Removed {
    let mut r = Removed::default();
    let Some(home) = home(env) else {
        return r;
    };
    let real = std::fs::canonicalize(bin).ok();
    let ours = |l: &str| line_dir(l).is_some_and(|d| names(Path::new(d), bin, real.as_deref()));
    for p in profiles(env, &home) {
        let Ok(text) = std::fs::read_to_string(&p) else {
            continue;
        };
        let Some(rest) = strip(&text, &ours) else {
            continue;
        };
        match rewrite(&p, &rest, p == home.join(FISH_FILE)) {
            Ok(()) => r.profiles.push(p),
            Err(e) => r.kept.push(e.message),
        }
    }
    let dir = home.join(".local/bin");
    if names(&dir, bin, real.as_deref()) {
        return r;
    }
    for n in ["propel", "ppl"] {
        let link = dir.join(n);
        let target = bin.join(n);
        let real = std::fs::canonicalize(&target).ok();
        if std::fs::read_link(&link).is_ok_and(|t| names(&t, &target, real.as_deref())) {
            match fsx::remove_all(&link) {
                Ok(()) => r.links.push(link),
                Err(e) => r.kept.push(e.message),
            }
        }
    }
    r
}

/// `text` without the lines `ours` picks (and the [`MARKER`] and blank line before one); `None`
/// when it has none.
fn strip(text: &str, ours: &dyn Fn(&str) -> bool) -> Option<String> {
    let mut out: Vec<&str> = Vec::new();
    let mut changed = false;
    for l in text.split_inclusive('\n') {
        if !ours(bare(l)) {
            out.push(l);
            continue;
        }
        changed = true;
        if out.last().is_some_and(|p| bare(p) == MARKER) {
            out.pop();
            if out.last().is_some_and(|p| bare(p).is_empty()) {
                out.pop();
            }
        }
    }
    changed.then(|| out.concat())
}

fn bare(l: &str) -> &str {
    l.trim_end_matches(['\n', '\r'])
}

/// Writes `text` to the profile `p` (where it points, keeping its permissions); `own` (fish's
/// file, Propel's) goes when that leaves it empty.
fn rewrite(p: &Path, text: &str, own: bool) -> Result<()> {
    let io = |e: std::io::Error| crate::error::Error::io(p.display(), &e);
    if own && text.trim().is_empty() {
        return fsx::remove_all(p);
    }
    let real = std::fs::canonicalize(p).map_err(io)?;
    let perms = std::fs::metadata(&real).map_err(io)?.permissions();
    fsx::write_atomic(&real, text.as_bytes())?;
    std::fs::set_permissions(&real, perms).map_err(io)
}

#[cfg(test)]
mod tests;
