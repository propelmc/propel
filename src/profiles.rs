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
//!   `conf.d/propel.fish` in its configuration directory (`$XDG_CONFIG_HOME/fish`, else
//!   `~/.config/fish`) with [`fish_line`] (`-g`: fish's default universal variable would outlive
//!   the file). Earlier installers, and `propel doctor`'s fixes, write [`plain_line`] (fish: the
//!   unscoped `fish_add_path`, always under `~/.config/fish`): the same entry.
//! - **fish's universal `fish_user_paths`.** Where that unscoped `fish_add_path` put `<bin>`; it
//!   stays in fish's `fish_variables` file after the line is gone.
//! - **Links.** `~/.local/bin/propel` and `ppl`, symlinks to `<bin>/propel` and `<bin>/ppl`, when
//!   that directory existed or was on PATH: wherever it is on the session's PATH, a program that
//!   reads no profile at all finds them too. A file of another's there is never replaced.
//!
//! [`remove`] takes out exactly those: a line of one of those shapes whose directory is `<bin>`
//! (the same path however spelled: `install.sh` joins strings, `propel` resolves paths; or the
//! same directory once symlinks are resolved), with the [`MARKER`] and blank line the installer
//! put before it; `<bin>` from `fish_user_paths` (read from `fish_variables`, erased by fish
//! itself, `fish -c 'set -U -e …'`, so running fish sessions see it go; then read again, and
//! what is left said with the command that erases it); and a link to `<bin>`'s namesake.
//! Anything else stays: other lines and entries, other files in `~/.local/bin`, and a profile
//! left empty (an empty `~/.bash_profile` still decides what `bash -l` reads), but for fish's
//! file, which is Propel's own. A profile that is a symlink (dotfiles) is rewritten where it
//! points, keeping its permissions. It knows the `ZDOTDIR` and `XDG_CONFIG_HOME` of the shell it
//! runs in, not the installer's, and looks for fish's file in `~/.config/fish` too.

use crate::ctx::Env;
use crate::error::Result;
use crate::fsx;
use crate::process::{Cmd, Runner};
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

/// How long a new shell (doctor's, or fish erasing an entry) may take.
pub const FRESH_SHELL_TIMEOUT: Duration = Duration::from_secs(5);

/// `$SHELL` started as a script or a coding agent starts it, asked for `propel`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreshShell {
    /// `zsh -c`, for messages.
    pub how: String,
    /// `<shell> [-l] -c 'command -v propel'` with only HOME, USER, LOGNAME, SHELL, TMPDIR,
    /// ZDOTDIR (zsh), XDG_CONFIG_HOME (fish, when absolute) and [`SYSTEM_PATH`].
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
        "fish" => (&["-c"], fish_dir(env, &home).join(FISH_CONF), fish_line(bin)),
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
    if let Some(x) = xdg_config(env).filter(|_| name == "fish") {
        cmd = cmd.env("XDG_CONFIG_HOME", Some(x.into_os_string()));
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

/// fish's file, Propel's own, in fish's configuration directory.
const FISH_CONF: &str = "conf.d/propel.fish";

/// `$XDG_CONFIG_HOME`, when it is an absolute path (the XDG spec ignores a relative one).
fn xdg_config(env: &Env) -> Option<PathBuf> {
    env.str("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

/// fish's configuration directory: `$XDG_CONFIG_HOME/fish`, else `~/.config/fish`.
fn fish_dir(env: &Env, home: &Path) -> PathBuf {
    xdg_config(env)
        .unwrap_or_else(|| home.join(".config"))
        .join("fish")
}

/// fish's configuration directories, `~/.config/fish` (where installers before
/// `$XDG_CONFIG_HOME` was heeded wrote) first.
fn fish_dirs(env: &Env, home: &Path) -> Vec<PathBuf> {
    let mut v = vec![home.join(".config/fish")];
    let xdg = fish_dir(env, home);
    if !v.contains(&xdg) {
        v.push(xdg);
    }
    v
}

/// Every file `install.sh` may have written a line to, whatever the shell was.
fn profiles(env: &Env, home: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = [
        ".profile",
        ".bash_profile",
        ".bash_login",
        ".bashrc",
        ".zshenv",
        ".zshrc",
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
    v.extend(fish_dirs(env, home).iter().map(|d| d.join(FISH_CONF)));
    v
}

/// Takes `<bin>`'s PATH entries out of the shell profiles, fish's universal variables and
/// `~/.local/bin`. Run it while `<bin>` is still there: an entry spelling it through a symlink is
/// recognised by resolving both. `runner` runs fish.
pub fn remove(env: &Env, runner: &dyn Runner, bin: &Path) -> Removed {
    let mut r = Removed::default();
    let Some(home) = home(env) else {
        return r;
    };
    let real = std::fs::canonicalize(bin).ok();
    let is_bin = |d: &str| names(Path::new(d), bin, real.as_deref());
    let ours = |l: &str| line_dir(l).is_some_and(is_bin);
    for p in profiles(env, &home) {
        let Ok(text) = std::fs::read_to_string(&p) else {
            continue;
        };
        let Some(rest) = strip(&text, &ours) else {
            continue;
        };
        match rewrite(&p, &rest, p.ends_with(FISH_CONF)) {
            Ok(()) => r.profiles.push(p),
            Err(e) => r.kept.push(e.message),
        }
    }
    // After fish's file: with an earlier installer's line still there, fish would add it back.
    match remove_fish_path(env, runner, &fish_dir(env, &home), &is_bin) {
        Some(Ok(vars)) => r.profiles.push(vars),
        Some(Err(left)) => r.kept.push(left),
        None => {}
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

/// fish's universal variables file, in its configuration directory. fish 3.2's `fish_add_path`,
/// which earlier installers ran unscoped, put `<bin>` in its universal `fish_user_paths`,
/// which outlives the line that added it.
const FISH_VARIABLES: &str = "fish_variables";

/// Erases each argument from the universal `fish_user_paths`, once per time it is given.
const FISH_ERASE: &str = "for p in $argv; if contains -- $p $fish_user_paths; set -U -e fish_user_paths[(contains -i -- $p $fish_user_paths)]; end; end";

/// Has fish erase the entries `ours` picks from its universal `fish_user_paths`, kept in `dir`
/// (its configuration directory): `None` when there are none, else the file they came out of or
/// why one is left.
fn remove_fish_path(
    env: &Env,
    runner: &dyn Runner,
    dir: &Path,
    ours: &dyn Fn(&str) -> bool,
) -> Option<std::result::Result<PathBuf, String>> {
    let vars = dir.join(FISH_VARIABLES);
    let found = || {
        let text = std::fs::read_to_string(&vars).unwrap_or_default();
        let mut v = fish_user_paths(&text);
        v.retain(|p| ours(p));
        v
    };
    let entries = found();
    if entries.is_empty() {
        return None;
    }
    if let Some(fish) = find_fish(env) {
        // The fish whose file this is: HOME and XDG_CONFIG_HOME as read here.
        let cmd = Cmd::new(fish)
            .timeout(FRESH_SHELL_TIMEOUT)
            .args(["-c", FISH_ERASE])
            .args(&entries)
            .env("HOME", env.get("HOME").map(Into::into))
            .env("XDG_CONFIG_HOME", xdg_config(env).map(Into::into));
        // Whatever fish answers, the file says what it did.
        let _ = runner.run(&cmd, &mut |_| {});
    }
    Some(match found().first() {
        None => Ok(vars),
        Some(left) => Err(format!(
            "fish's universal fish_user_paths still has {left}; in fish, run: set -U -e fish_user_paths[(contains -i -- {} $fish_user_paths)]",
            quote(left)
        )),
    })
}

/// fish: `$SHELL` when it is fish, else the first `fish` on `PATH`.
fn find_fish(env: &Env) -> Option<PathBuf> {
    if let Some(s) = env.str("SHELL").map(Path::new)
        && s.is_absolute()
        && s.file_name().is_some_and(|n| n == "fish")
    {
        return Some(s.to_path_buf());
    }
    crate::dispatch::search_dirs(env.get("PATH")?)
        .map(|d| d.join("fish"))
        .find(|p| fsx::is_executable(p))
}

/// The entries of `fish_user_paths` in `text`, a `fish_variables` file: its `SETUVAR [--flags]
/// fish_user_paths:VALUE` line, whose VALUE fish writes with every character but ASCII letters,
/// digits, `/` and `_` escaped (`\xHH`, `\uHHHH`, `\UHHHHHHHH`) and the entries joined by
/// `\x1e`. Nothing when it has none, or one fish didn't write.
fn fish_user_paths(text: &str) -> Vec<String> {
    let value = text.lines().find_map(|l| {
        let mut words = l.split(' ');
        (words.next() == Some("SETUVAR"))
            .then(|| words.next_back()?.strip_prefix("fish_user_paths:"))
            .flatten()
    });
    value
        .and_then(fish_unescape)
        .map(|v| v.split('\u{1e}').map(str::to_owned).collect())
        .unwrap_or_default()
}

/// A `fish_variables` value decoded; `None` for an escape fish doesn't write.
fn fish_unescape(v: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let digits = match chars.next()? {
            'x' => 2,
            'u' => 4,
            'U' => 8,
            '\\' => {
                out.push('\\');
                continue;
            }
            _ => return None,
        };
        let hex: String = chars.by_ref().take(digits).collect();
        if hex.len() != digits {
            return None;
        }
        out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
    }
    Some(out)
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
