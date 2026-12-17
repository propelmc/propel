#!/usr/bin/env bash
# Writes a front door release's manifest and checksums next to its binaries (release.yml):
#
#   scripts/cli-manifest.sh DIR VERSION
#
# DIR holds propel-<target>[.exe] for the four release targets; this adds
#   DIR/cli.json     {"schema_version": 1, "version", "targets": {target: {file, sha256}}}, what
#                    `propel update cli` reads (src/manifest.rs `parse_cli`; tests/release.rs)
#   DIR/SHA256SUMS   `sha256sum` lines for the binaries, what install.sh and install.ps1 check
# A missing binary, or a version that isn't plain semver (no leading `v`), fails.
set -euo pipefail

dir=${1:?usage: $0 DIR VERSION}
version=${2:?usage: $0 DIR VERSION}
if ! [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "cli-manifest: $version is not a release version (MAJOR.MINOR.PATCH[-PRE], no v)" >&2
  exit 2
fi
targets=(x86_64-unknown-linux-musl aarch64-unknown-linux-musl aarch64-apple-darwin x86_64-pc-windows-msvc)

hash() {
  if command -v sha256sum > /dev/null; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

sums=
entries=
for t in "${targets[@]}"; do
  file=propel-$t
  [[ $t == *windows* ]] && file=$file.exe
  if [ ! -f "$dir/$file" ]; then
    echo "cli-manifest: $dir/$file is missing" >&2
    exit 1
  fi
  h=$(hash "$dir/$file")
  sums+="$h  $file"$'\n'
  entries+="${entries:+,}"$'\n'"    \"$t\": { \"file\": \"$file\", \"sha256\": \"$h\" }"
done
printf '%s' "$sums" > "$dir/SHA256SUMS"
printf '{\n  "schema_version": 1,\n  "version": "%s",\n  "targets": {%s\n  }\n}\n' "$version" "$entries" > "$dir/cli.json"
