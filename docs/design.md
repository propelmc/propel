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
`doctor`, `version`, `help`) runs in-process; `engine` is refused; anything else is a module,
found as `PROPEL_MODULE_<NAME>`, then the installed one, then `propel-<name>` on `PATH`, and run
with `exec` (Unix) or as a child that gets Ctrl-C itself (Windows). It receives `PROPEL_BIN`,
`PROPEL_ENGINE`, `PROPEL_HOME` and, from the flags given before its name, `PROPEL_HOST`,
`PROPEL_JSON`, `PROPEL_QUIET`, `PROPEL_VERBOSE`. The engine is `PROPEL_ENGINE`, else the managed
one, else `propel-engine` on `PATH`.

## Releases and trust

Each repository's GitHub release carries a manifest (`engine.json`, `module.json`, `cli.json`),
its minisign signature and the per-target files, fetched through GitHub's unauthenticated
`releases/latest/download/` and `releases/download/v<version>/` redirects. `propel` verifies the
manifest's signature with its compiled-in key before reading it, then each file's SHA-256 in
`staging/` before moving it into place (manifest.rs). The installers check `propel` against the
release's `SHA256SUMS` (and its signature, when `minisign` is installed).

## The one engine

All modules share one engine (solver.rs): every module must need the same engine API; the engine
must be at least the highest `engine.min`. `install` keeps an engine that satisfies that,
`update engine` moves to the newest release that does. A new engine is set up (`setup`: through
`sudo` on Linux, after asking) and checked (`version`, `connect --no-start`); if either fails it
is rolled back and the previous one set up again (commands/install.rs).
