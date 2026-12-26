# The front door, in brief

Module docs (`//!` at the top of each `src/` file) are the reference; this is the map. The rules that
`propel` shares with its modules are in [module-contract.md](module-contract.md).

## Layout

```text
<root>/                   $PROPEL_HOME, else the home this propel is in, else ~/.propel (%LOCALAPPDATA%\propel on Windows)
├── bin/propel, ppl       the front door (ppl: a link; a copy on Windows)
├── engine/<version>/     propel-engine[.exe]: the active runtime and at most one previous
├── modules/<name>/<ver>/ a module's unpacked release; its manifest's `entry` is the program
├── staging/              downloads and extractions in progress (cleaned on every start)
├── installed.json        what is installed (state.rs), written atomically under .lock
└── .lock
```

A `PROPEL_HOME` given to the installer lasts without being set again: `propel` recognises the
home it is installed in through its links (paths.rs: this user's, with an `installed.json` or a
`bin/` of only `propel` and `ppl`), and on macOS and Windows hands it to the engine, whose home it
is too.

## Dispatch

`propel <name> args…` (dispatch.rs): a built-in (`install`, `update`, `uninstall`, `config`,
`doctor`, `version`, `status`, `stop`, `prune`, `runtime`, `help`) runs in-process (`propel help box start` is `propel box start --help`);
`run` is `propel box run`, everything after it passed to the `box` module untouched (`propel run
--help` is Box's help; without Box, `propel run` says to `propel install box`); `engine` is
refused; anything else is a module, found as `PROPEL_MODULE_<NAME>`, then the installed one, then `propel-<name>` on `PATH`, and run
with `exec` (Unix) or as a child that gets Ctrl-C itself (Windows). It receives `PROPEL_BIN`,
`PROPEL_ENGINE`, `PROPEL_HOME`, `PROPEL_HOST` (`--host`, else the environment's own) and, only from
the flags given before its name, `PROPEL_JSON`, `PROPEL_QUIET`, `PROPEL_VERBOSE`. The engine is `PROPEL_ENGINE`, else the managed
one, else `propel-engine` on `PATH`. The first-party modules are `dev` (`propelmc/propel-dev`)
and `box` (`propelmc/propel-box`); `host` is reserved (manifest.rs).

## Releases and trust

Each repository's GitHub release carries a manifest (`engine.json`, `module.json`, `cli.json`),
its minisign signature and the per-target files, fetched through GitHub's unauthenticated
`releases/latest/download/` and `releases/download/v<version>/` redirects. `propel` verifies the
manifest's signature with its compiled-in key before reading it, then each file's SHA-256 in
`staging/` before moving it into place (manifest.rs). A manifest is signed with the trusted
comment `<product> v<version> <asset>` (`minisign -t "propel-box $TAG module.json"`): `propel`
refuses one whose comment names another asset or another release than the manifest's own
version, so no signed manifest can stand in for another. The installers check `propel` against the
release's `SHA256SUMS` (and its signature, when `minisign` is installed).

## The one engine

All modules share one engine (solver.rs): every module must need the same engine API; the engine
must be at least the highest `engine.min`. `install` keeps an engine that satisfies that,
`update runtime` moves to the newest release that does and always sets the host up again (the
engine's "not set up" remedies point there). A new engine is set up (`setup`: through `sudo` on
Linux, after asking) and checked (`version`, `connect --no-start`); if either fails it is rolled
back and, when the previous one had been set up, its setup runs again (commands/install.rs).

## What runs

`status`, `stop`, `prune` and `runtime` are for everybody who has the runtime because of a module. They ask
it through its machine CLI (`connect --no-start`, `ls`, `kill`, `snapshots`; servers.rs), so `propel` needs
no HTTP client. Looking and stopping never wake a runtime, and one that doesn't answer is an error after ten
seconds; `prune` does wake it. The runtime's client also says "not running" of one that nothing will start:
at an address that `--host` or `PROPEL_HOST` names, or a service that systemd has given up on. For `status`
and `doctor` that is an error, with where the address comes from or the service's own last error. Whose a
server is it says itself (`owner`), else its name or its snapshot's does. `propel` ends only what belongs to
its modules; another program's server ends only by its name and after a question.

The sessions of `propel dev` are found by the files that they leave in `<root>/dev-cache/sessions`, and only
read: the project's `.propel/session.lock` says whether one runs, `.propel/session.json` what it is at
(sessions.rs). There are three answers: it runs, it is over, or that can't be told (its folder was moved, or
doesn't answer). `stop` never ends a server under the first or the last, as only the session can save its
world: it names the folder for `propel dev stop`, and the file to delete if no session is there any more.

`prune` removes only snapshots that a module can make again (`Snapshot::owner`): of one that was taken of a
running server, holds a volume's memory or is of a kind it doesn't know, it says that it stays. `runtime
logs` and `runtime stop` go by where the runtime runs (systemd, WSL, a socket) and work when it hangs.

## Removal

`uninstall` refuses while a `propel dev` session runs or may (`--force` goes on). It removes the runtime before the
modules (a refusal over running servers keeps everything) and only the runtime `propel` installed. A
module's cache goes with it; what it keeps for the user that can't be made again (`box-saved/`) stays, as do
the dev worlds in the projects, and the output says so. `--all` removes what `propel` put in `<root>`
(`installed.json`, `staging/`, the modules' caches, `bin/propel`, `bin/ppl`, `.lock` and, with no runtime
left, the runtime's lock, `box-recipes/` and a `box-saved/` with nothing saved in it), and its directories
only when that leaves them empty, so a shared `PROPEL_HOME` keeps other files (commands/uninstall.rs), and
on Unix the PATH entries `install.sh` made (profiles.rs).

## PATH

Scripts and coding agents run `zsh -c`, `bash -lc` or no shell at all, so `install.sh` puts
`<root>/bin` on PATH for new shells whether interactive or not: a line in the profiles each shell
reads (`~/.zshenv` among them) and links in `~/.local/bin`, each added once
(`PROPEL_NO_MODIFY_PATH=1` skips them). `propel doctor` asks a new non-interactive `$SHELL` with a
minimal environment whether it finds this `propel` and gives the line to add when it doesn't;
`propel uninstall --all` removes exactly those entries. profiles.rs's doc is the reference: which
files, which lines, and why. On Windows `install.ps1` adds `<root>\bin` to the user's `Path` in
the registry, which every new process gets.

## Look

`propel` prints as propel-dev does (ui.rs): `✈` header first, then the view. The answer is on
stdout; progress, hints and warnings are on stderr. A declined question is `⚠ Cancelled` with exit
130 (`cancelled` under `--json`), never an `✗` error.
