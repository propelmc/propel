# Propel

`propel` (or `ppl`) is the one command for the Propel Minecraft platform: it installs Propel's
modules, keeps them and the Propel runtime they share up to date, and runs them.

```sh
curl -fsSL https://propelmc.dev/install.sh | sh -s -- dev       # macOS, Linux (or: -- box)
```

```powershell
& ([scriptblock]::Create((irm https://propelmc.dev/install.ps1))) dev   # Windows
```

The modules are Propel Dev (`dev`: live plugin development) and Propel Box (`box`: disposable,
scriptable servers for CI, bug repros and coding agents). They share one Propel runtime.

```text
propel install dev        # a module (and the Propel runtime it needs)
propel dev --help         # a module's own commands
propel run …              # short for `propel box run …`: a disposable server
propel update [--check]   # modules, the runtime and propel itself
propel config --memory 8  # memory for Propel's servers (macOS)
propel doctor             # what's wrong, and how to fix it
propel version
propel uninstall dev      # --all: Propel and everything it downloaded
```

Every command takes `--json` (one JSON object on stdout; progress lines, then errors as
`{"error": {…}}`, on stderr), `-q` and `-v`. Propel lives in `~/.propel`
(`%LOCALAPPDATA%\propel` on Windows; `PROPEL_HOME` moves it).

## GitHub Actions

```yaml
- uses: propelmc/propel@v1          # installs Propel Box (`modules: box`, the default)
- run: ./gradlew build
- run: propel run paper@1.21.4 --eula --plugin build/libs/my-plugin.jar -- ./gradlew test
```

Any build tool or test framework works: `propel run` starts the server, runs the command
after `--` against it and stops the server. Use `strategy.matrix` for several Paper versions. See
[action.yml](action.yml). It needs a Linux runner with KVM (GitHub's x64 `ubuntu-latest`).

## Developing

See [AGENTS.md](AGENTS.md) and [docs/design.md](docs/design.md).

Licensed under the Apache License, Version 2.0 (see [LICENSE](LICENSE)).
