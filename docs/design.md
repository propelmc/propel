# The front door, in brief

Module docs (`//!` at the top of each `src/` file) are the reference; this is the map.

## Layout

```text
<root>/                   $PROPEL_HOME, else ~/.propel (%LOCALAPPDATA%\propel on Windows)
├── bin/propel, ppl       the front door (ppl: a link; a copy on Windows)
├── engine/<version>/     propel-engine[.exe]: the active runtime and at most one previous
├── modules/<name>/<ver>/ a module's unpacked release; its manifest's `entry` is the program
├── staging/              downloads and extractions in progress (cleaned on every start)
├── installed.json        what is installed (state.rs), written atomically under .lock
└── .lock
```

## Dispatch

`propel <name> args…` (dispatch.rs): a built-in (`install`, `update`, `uninstall`, `config`,
`doctor`, `version`, `help`) runs in-process; `run` is `propel box run`, everything after it
passed to the `box` module untouched (`propel run --help` is Box's help; without Box, `propel
run` says to `propel install box`); `engine` is refused; anything else is a module,
found as `PROPEL_MODULE_<NAME>`, then the installed one, then `propel-<name>` on `PATH`, and run
with `exec` (Unix) or as a child that gets Ctrl-C itself (Windows). It receives `PROPEL_BIN`,
`PROPEL_ENGINE`, `PROPEL_HOME` and, from the flags given before its name, `PROPEL_HOST`,
`PROPEL_JSON`, `PROPEL_QUIET`, `PROPEL_VERBOSE`. The engine is `PROPEL_ENGINE`, else the managed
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
`update engine` moves to the newest release that does and always sets the host up again (the
engine's "not set up" remedies point there). A new engine is set up (`setup`: through `sudo` on
Linux, after asking) and checked (`version`, `connect --no-start`); if either fails it is rolled
back and, when the previous one had been set up, its setup runs again (commands/install.rs).

## Removal

`uninstall` removes the runtime before the modules (a refusal over running servers keeps
everything) and only the runtime `propel` installed. `--all` removes what `propel` put in
`<root>` (`installed.json`, `staging/`, `bin/propel`, `bin/ppl`, `.lock`), and its directories
only when that leaves them empty, so a shared `PROPEL_HOME` keeps other files
(commands/uninstall.rs), and on Unix the PATH entries `install.sh` made (profiles.rs).

## PATH

`install.sh` makes `<root>/bin` part of PATH for every new shell, not only interactive ones
(scripts and coding agents run `zsh -c`, `bash -lc`, or no shell at all): a guarded
`export PATH` line in `~/.profile`, in `~/.bash_profile` or `~/.bash_login` when one exists, and
by `$SHELL` in `~/.zshenv` and `~/.zshrc`, `~/.bashrc`, or fish's `conf.d`; and links `propel` and
`ppl` into `~/.local/bin` when it exists or is on PATH (never over another file). Each entry is
added once; `PROPEL_NO_MODIFY_PATH=1` skips them all. `propel doctor` runs `$SHELL` as a script
would (minimal environment, system PATH) and warns, with the line to add, when it doesn't find
this `propel`; `propel uninstall --all` removes exactly these entries (profiles.rs). On Windows
`install.ps1` adds `<root>\bin` to the user's `Path` in the registry, which every new process
gets.

## Look

`propel` prints as propel-dev does (ui.rs): `✈` header first, then the view; a declined question
is `⚠ Cancelled` with exit 130 (`cancelled` under `--json`), never an `✗` error.
