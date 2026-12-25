# `.github/`

- `workflows/ci.yml`: every push and pull request (see its header).
- `workflows/release.yml`: a `v1.2.3` tag's draft release (see its header).
- `workflows/major-tag.yml`: moves `v0`, which `uses: propelmc/propel@v0` names, to a release that is
  published. If a run fails: `git push -f origin 'v1.2.3^{}:refs/tags/v1'`. In a clone, `git fetch --tags`
  refuses a tag that has moved; `git fetch --tags --force` takes it.
- `minisign.pub`: the public half of Propel's release signing key. `propel` compiles it in
  (`src/ctx.rs` `RELEASE_PUBKEY`) to verify every `engine.json`, `module.json` and `cli.json`
  before it reads them, the installers carry its key line (`tests/installers.rs` keeps them
  equal), and `release.yml` checks its signatures against it.

## The placeholder key

Until the first coordinated release (milestone M5), `minisign.pub` is a **placeholder**: a key
whose secret half was never kept, so nothing verifies against it and `release.yml`'s preflight
refuses to run while its comment says `PLACEHOLDER`. At M5:

1. Generate the release key pair offline (`minisign -G`), and store the secret key file's
   contents as the `MINISIGN_SECRET_KEY` Actions secret (and its password, if any, as
   `MINISIGN_PASSWORD`) in every repository that publishes releases (`propelmc/propel`,
   `propelmc/engine`, `propelmc/propel-dev`, `propelmc/propel-box`).
2. Replace `minisign.pub` with the public key file (`untrusted comment: Propel release key`),
   and the key line in `install.sh` and `install.ps1`; `cargo test` fails until all three agree.
3. Commit the same `minisign.pub` to the engine and module repositories, whose release workflows
   check their signatures against it.
