# Propel

`propel` (or `ppl`) is the one command for the Propel Minecraft platform: it installs Propel's
modules, keeps them and the Propel runtime they share up to date, and runs them.

```sh
curl -fsSL https://propelmc.dev/install.sh | sh -s -- dev       # macOS, Linux
```

```powershell
& ([scriptblock]::Create((irm https://propelmc.dev/install.ps1))) dev   # Windows
```

```text
propel install dev        # a module (and the Propel runtime it needs)
propel dev --help         # a module's own commands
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
- uses: propelmc/propel@v1
  with:
    modules: dev
- run: propel dev run -- ./gradlew test
```

See [action.yml](action.yml). It needs a Linux runner with KVM (GitHub's x64 `ubuntu-latest`).

## Developing

See [AGENTS.md](AGENTS.md) and [docs/design.md](docs/design.md).

Licensed under the Apache License, Version 2.0 (see [LICENSE](LICENSE)).
