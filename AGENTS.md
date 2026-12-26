# AGENTS.md

## What This Is

`propel` (alias `ppl`) is Propel's front door: one small static Rust binary that installs,
updates and dispatches to Propel's modules (`propel dev …`, `propel box …` with its alias
`propel run …`, later `propel host …`) and manages the one Propel runtime (`propel-engine`, from
`propelmc/engine`) they share. It has no hypervisor, daemon or JVM code: the engine does the
machine work, a module its product's.

- `docs/design.md`: layout, dispatch, the release manifests and the trust model, in brief.
- `docs/module-contract.md`: the rules every module and `propel` itself follow (exit codes,
  options, output, words). `scripts/check-module.sh PROGRAM` checks a program against them; the
  modules' CI runs it from here, so it needs only a POSIX shell and jq.
- `install.sh` / `install.ps1`: the installers; `action.yml`: the GitHub Action for plugin CI.
- **Each module's `//!` doc is its reference.** Read it before changing the module, and keep it
  current in the same change.

## Build & Test

```bash
scripts/install-hooks.sh                  # once per clone: pre-commit, commit-msg and pre-push hooks
scripts/pre-push.sh [--fast|--strict]     # every push gate this host can run: privacy, fmt, clippy, tests, the contract, cross clippy, coverage, shellcheck
cargo test                                # unit tests, the built binary end to end, the installers
cargo test commands::install              # one module
scripts/coverage-gate.sh                  # cargo llvm-cov, then every src/ file ≥ 90% of its lines
```

- The pre-push hook runs `pre-push.sh`; don't iterate through GitHub Actions instead.
- Tests never touch the network or the real machine: `src/testkit.rs` has a local release server,
  a real minisign key pair, archive builders, a scripted process runner and prompt, and
  `TestEnv`, which runs `propel` in-process. `tests/` runs the built binary with the debug-only
  `PROPEL_FAKE_*` hooks (`src/ctx.rs`), which release builds ignore.

## Architecture

`src/lib.rs::run` is the whole program with injected stdout/stderr; `src/ctx.rs::Ctx` injects the
machine (platform, environment, root, release server, key, process runner, prompt).

- `cli.rs` (clap tree, help and the bare overview), `dispatch.rs` (modules: resolution, handoff,
  `exec`), `engine.rs` (the engine's machine CLI as a subprocess, its errors in `propel` terms),
  `servers.rs` (what runs in the engine, and whose it is), `commands/` (the built-ins), `manifest.rs` (release manifests, signatures, downloads),
  `solver.rs` (the one shared engine), `state.rs` (`installed.json`), `archive.rs` (safe
  extraction), `profiles.rs` (the PATH entries `install.sh` makes for new shells), `ui.rs` (the
  look shared with `propel-dev`), `paths.rs`, `fsx.rs`, `http.rs`, `process.rs`, `error.rs`.

## Invariants

Each is a rule whose violation is a bug; the named module's docs and tests hold the detail.

- **`engine` is never a module** (`dispatch.rs`): `propel engine …` is a usage error whatever is on
  PATH, in `<root>/engine/` or in `PROPEL_MODULE_ENGINE`.
- **`propel run …` is `propel box run …`** (`dispatch.rs`): every argument after `run` goes to
  the `box` module untouched (`--help` too); `run` is reserved, never a module of its own.
- **The engine stays behind the front door** (`engine.rs::translate`): no user-facing text names
  `propel-engine`, `propel vm` or `propel setup`; the engine's remedies come out as `propel`
  commands.
- **No server ends under a `propel dev` session** (`sessions.rs`, `commands/stop.rs`): only the session can save
  its world, so `propel stop` names it instead. Nor does one end while it can't be told whether its session is
  over. What isn't certain about a session is said to be unknown.
- **A manifest is verified before it is parsed** (`manifest.rs`): minisign, prehashed only, with
  the compiled-in key; every download is checked against the manifest's SHA-256 in `staging/` and
  removed on a mismatch (`download_failed`).
- **The `PROPEL_FAKE_*` hooks exist only in debug builds** (`ctx.rs`): no environment variable can
  change a release build's key or release server.
- **Archives never write outside their directory** (`archive.rs`): no absolute, `..`, `\` or `:`
  path, no link leaving it, no hardlink or device; a manifest's `entry` is held to the same rules.
- **`installed.json` is written atomically** (temp, fsync, rename, dir fsync) under `<root>/.lock`;
  unknown fields are kept (`extra`), a newer `schema_version` is refused, never rewritten.
- **One engine serves every module** (`solver.rs`): install keeps a satisfying engine (no snapshot
  churn); a new one that fails setup or its checks is rolled back, the previous one active and set
  up again.
- **Root only runs what root owns**: Linux setup and uninstall go through `sudo` after an explicit
  question (or `--yes`), and uninstall prefers the root-owned system copy of the engine.
- **A home given to the installer outlasts its `PROPEL_HOME`** (`paths.rs`): `<root>` is
  `PROPEL_HOME`, else the Propel home this `propel` is installed in, else `~/.propel`; on macOS and
  Windows the engine is told it (`PROPEL_HOME`), as modules are.
- **Modules get exactly the handoff environment** (`dispatch.rs::HANDOFF_VARS`): set from this run
  or removed, never inherited.
- **Looking never wakes the runtime** (`servers.rs::find`), and `stop --all` and `prune` touch only what
  Propel's modules made: another program's servers and snapshots stay. `prune` also needs to know that a
  snapshot can be made again; a kind it doesn't know stays.
- **Every error is an `Error` with a stable code** (`error.rs`); the exit code comes from the code,
  by the table in `docs/module-contract.md`, which a new code enters first.
- **Stdout is the answer** (`ui.rs`): progress, hints, warnings and errors go to stderr; with
  `--json` exactly one object, on one line.

## Keeping This File Short

It is loaded into every agent session. Describe a module in its `//!` doc (every non-test source
starts with one), not here; add an invariant only for a rule whose violation is a bug. A rule a
machine can check belongs in `clippy.toml`, a test or a hook. `clippy.toml` bans std's print
macros and stdout/stderr locks (write through `ui::write` and `run`'s sinks), `process::exit`
and `File::sync_all` (`fsx::fsync`); an exception is an `#[allow]` with a `reason`.

## Public-Repo Privacy Hygiene

This repository and its full history are public. Tracked files and commits must never contain:

- local home directories (a macOS `Users`, real Linux or Windows `C:\Users` home; fixtures like `/home/u` are fine);
- real names or private personal email addresses (configure your public or GitHub noreply identity via repo-local `git config`);
- references to private notes or unpublished research by path or filename.

`scripts/privacy-check.sh` runs in the pre-commit hook and CI's `privacy` job.

## Commit Convention

[Conventional Commits](https://www.conventionalcommits.org/): `<type>[(scope)][!]: <description>`,
types as in `scripts/check-commit-msg.sh`, which the commit-msg hook and CI's `pr-title` job (a PR
title is its squash commit) run.

**The subject says literally what the commit changes**, and so does a PR's title: a verb first (add,
remove, fix, rename, reduce), then the command, setting or part that changed, in at most 72
characters. Someone who doesn't know the reason must still see what was done. The problem behind it,
what users notice and what was measured go into the body.

| Not | But |
|---|---|
| `fix(uninstall): --all leaves no module cache and no runtime lock behind` | `fix(uninstall): delete the module cache and runtime lock with --all` |
| `feat!: one contract for every module, and propel keeps it` | `feat!: add the module contract and start exit codes at 10` |

## Testing Standards

**Aim for 100% coverage on every new module.** Before claiming completion, walk every public
function, error branch and edge case and verify a test exercises it; anything untested needs a
written reason. CI fails when a `src/` file covers under 90% of its lines
(`scripts/coverage-gate.sh`) unless `scripts/coverage-exempt.txt` lists it with the reason.
