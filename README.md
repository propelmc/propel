# Propel

**Instant, snapshot-native Minecraft servers** for live plugin development, CI testing, bug repros, and coding agents.

Propel boots a Paper/Purpur Minecraft server once, snapshots its full memory and disk state, and restores isolated instances in **~60–90 ms**. One lightweight `propel` (`ppl`) CLI manages Propel's modules and the shared runtime underneath.

> **Early preview (`0.x`):** Propel is under active development and breaking changes are expected prior to `1.0`.

## Quick Start

Install `propel` together with the module you need (or install both — they share one runtime):

**macOS & Linux** (a Mac needs Apple silicon and macOS 15 or later)
```sh
# Interactive live plugin development (`propel dev`)
curl -fsSL https://raw.githubusercontent.com/propelmc/propel/main/install.sh | sh -s -- dev

# Disposable, scriptable servers for CI, bug repros & agents (`propel run` / `propel box`)
curl -fsSL https://raw.githubusercontent.com/propelmc/propel/main/install.sh | sh -s -- box
```

**Windows (PowerShell)**
```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/propelmc/propel/main/install.ps1))) dev
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/propelmc/propel/main/install.ps1))) box
```

The installer puts `propel` on your PATH for new shells, scripts and coding agents included: on
macOS and Linux it adds a line to your shell's profiles (`~/.zshenv` for zsh, so `zsh -c` finds it
too) and links `propel` and `ppl` into `~/.local/bin` when it exists or is on your PATH; on
Windows it adds it to your user PATH. `PROPEL_NO_MODIFY_PATH=1` skips that, and `propel doctor`
checks what a new shell finds. On macOS and Linux, `propel uninstall --all` takes those lines and
links out again (and the fish `fish_user_paths` entry earlier installers made).

## Capabilities

| Module / Repo | Command | What it does |
|---|---|---|
| **[Propel Dev](https://github.com/propelmc/propel-dev)** | `propel dev` | Interactive live development loop for Minecraft plugins — watches your project, hot-patches method bodies or swaps into a fresh server in milliseconds without kicking players, and scaffolds new projects with `propel dev new`. |
| **[Propel Box](https://github.com/propelmc/propel-box)** | `propel run` / `propel box` | Disposable, scriptable Minecraft servers ("Docker-for-Minecraft") — run console assertions (`--exec`/`--expect`) or wrap any test framework (`-- ./gradlew test`, Mineflayer, pytest) with automatic cleanup and snapshot caching. |
| **[Propel Engine](https://github.com/propelmc/engine)** | *(managed automatically)* | Snapshot-native execution runtime (Firecracker microVMs or gVisor on Linux, microVMs of its own on macOS) and `/v1` API consumed by Propel modules and third-party integrations. |

## CLI Commands

```text
propel install dev|box    # install a module (and the shared runtime it needs)
propel dev                # live plugin development loop (see `propel dev --help`)
propel run …              # short for `propel box run …`: run a disposable server
propel status             # every server that runs, whoever started it, your `propel dev` sessions, and the snapshots on the disk
propel stop my-server     # stop one of them (`--all`: every one of `propel box`)
propel prune              # remove snapshots that can't be used any more (`--all`: every one that no server uses)
propel update [--check]   # update modules, the runtime, and `propel` itself
propel config             # show Propel's home and runtime (on Windows also: set when an unused Propel sleeps)
propel doctor             # diagnose setup issues across platform, runtime, and modules
propel version            # show installed versions
propel help box start     # the help of any command
propel uninstall dev      # remove a module and its cache (`--all`: remove Propel, with all snapshots and the worlds in volumes)
```

`propel`'s own commands take `--json` (one JSON object on stdout, or an error as JSON on stderr), `-q` (only results, warnings and errors) and `-v`, before or after the command. What you asked for goes to stdout; progress, hints, warnings and errors go to stderr. The exit code says what kind of thing went wrong: see [the table](docs/module-contract.md#exit-codes).

`propel status` shows each `propel dev` session with its project's folder, what it is at and where to join. `propel dev stop` in that folder saves its world and ends it. `propel stop` never ends a server that a session runs on, as its world would be lost. If `propel` can't tell whether one still runs, for example because its folder was moved, it says so, and which file to delete if none does.

`propel uninstall` ends with an error while a session runs or may still run; `--force` goes on. It leaves the worlds of `propel dev` in your projects. It also leaves the servers that you saved with `propel box snapshot`, and says where they are: in `box-saved` in Propel's home. To remove them, use `propel box prune NAME` before, or delete that folder.

`propel prune` never removes what can't be made again, such as a snapshot that you took of a server you played on. It counts what stays.

If the runtime itself makes trouble, `propel runtime logs` shows its log and `propel runtime stop` ends it, after a question if servers run in it. It starts again when it is needed.

Propel stores its state in `~/.propel` (`%LOCALAPPDATA%\propel` on Windows). To put it elsewhere, set `PROPEL_HOME` when you run the installer; `propel` then finds that home from where it is installed, so new shells don't need `PROPEL_HOME` set, and a `PROPEL_HOME` that is set still wins.

## GitHub Actions

Run disposable Minecraft servers directly in plugin CI on GitHub's x64 `ubuntu-latest` KVM runners:

```yaml
- uses: propelmc/propel@v0          # installs `propel` + `box` (default)
- run: ./gradlew build
- run: propel run paper@1.21.4 --eula --plugin build/libs/my-plugin.jar -- ./gradlew test
```

Any build tool or test framework works: `propel run` restores a fresh server, exports `PROPEL_SERVER_ADDR` / `PROPEL_SERVER_HOST` / `PROPEL_SERVER_PORT` to the command after `--`, and tears the server down on exit. Use `strategy.matrix` to test multiple server versions in parallel. See [action.yml](action.yml).

`v0` follows the releases; to pin exact versions instead, name them: `uses: propelmc/propel@v0.1.2` with `version: 0.1.2` and `modules: box@0.2.0`.

## Developing

See [AGENTS.md](AGENTS.md) and [docs/design.md](docs/design.md). What every module keeps to, so that they are one tool: [docs/module-contract.md](docs/module-contract.md).

Licensed under the Apache License, Version 2.0 (see [LICENSE](LICENSE)).
