#!/usr/bin/env bash
# Tests scripts/move-major-tag.sh against a repository of its own: which release the major tag goes to.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
move=$PWD/scripts/move-major-tag.sh
release_yml=$PWD/.github/workflows/release.yml
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
fail=0

# shellcheck disable=SC2046 # one variable name per word
unset $(git rev-parse --local-env-vars)
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.com GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.com
git init -q --bare "$tmp/origin"
git init -q "$tmp/work"
cd "$tmp/work"
git remote add origin "$tmp/origin"
for v in v0.1.4 v0.2.0 v0.9.0 v0.10.0 v0.11.0-rc.1 v0.12.0 v1.0.0 v10.0.0; do
  git commit -q --allow-empty -m "$v"
  # Annotated and plain ones.
  if [ "$v" = v0.9.0 ]; then git tag -m "$v" "$v"; else git tag "$v"; fi
done
git push -q origin --tags
# A fresh checkout has only the tag that it is of.
git tag -l | xargs git tag -d > /dev/null

# `releases TAG[:draft|:pre]…`: as `gh release list --json` prints them.
releases() {
  local r
  for r in "$@"; do
    jq -n --arg r "$r" '($r | split(":")) as $p
      | {tagName: $p[0], isDraft: ($p[1] == "draft"), isPrerelease: ($p[1] == "pre")}'
  done | jq -s .
}
at() { git ls-remote origin "refs/tags/$1" "refs/tags/$1^{}" | tail -n1 | cut -f1; }

# `expect TAG RELEASE PUBLISHED RELEASES…`: with these on GitHub and PUBLISHED just published, TAG is at
# RELEASE (`-`: there is none). A dry run before changes nothing, and says the same.
expect() {
  local major=$1 want=$2 tag=$3 before said
  shift 3
  before=$(at "$major")
  said=$(releases "$@" | "$move" --dry-run "$tag")
  if [ "$(at "$major")" != "$before" ]; then
    echo "move-major-tag: a dry run for $tag moved $major" >&2
    fail=1
  fi
  if [ "$want" != - ] && [ "$(at "$want")" != "$before" ] && [[ $said != "$major would move to $want "* ]]; then
    echo "move-major-tag: the dry run for $tag among $* says: $said" >&2
    fail=1
  fi
  releases "$@" | "$move" "$tag" > /dev/null
  if [ "$want" = - ]; then want=; else want=$(at "$want"); fi
  if [ "$(at "$major")" != "$want" ]; then
    echo "move-major-tag: after $tag among $*, $major is at '$(at "$major")', not '$want'" >&2
    fail=1
  fi
}

# Nothing published that counts.
expect v0 - v0.1.4 v0.1.4:draft
expect v0 - v0.11.0-rc.1 v0.11.0-rc.1
expect v0 - v0.12.0 v0.12.0:pre
expect v0 - tools-1 tools-1 v0.1.4
# It is made, and moves on.
expect v0 v0.1.4 v0.1.4 v0.1.4
expect v0 v0.1.4 v0.1.4 v0.1.4
expect v0 v0.9.0 v0.9.0 v0.1.4 v0.9.0
[ "$(releases v0.9.0 | "$move" v0.9.0)" = "v0 is at v0.9.0 already" ] || { echo "move-major-tag: v0 isn't at the commit of an annotated release" >&2; fail=1; }
expect v0 v0.10.0 v0.10.0 v0.1.4 v0.9.0 v0.10.0
# Drafts, pre-releases and an older version that comes later don't move it.
expect v0 v0.10.0 v0.2.0 v0.12.0:draft v0.11.0-rc.1:pre v0.10.0 v0.9.0 v0.2.0 v0.1.4
expect v0 v0.10.0 v0.12.0 v0.12.0:pre v0.10.0 v0.9.0
# Another major version has a tag of its own, and v1 isn't v10.
expect v1 v1.0.0 v1.0.0 v10.0.0 v1.0.0 v0.10.0
expect v0 v0.10.0 v1.0.0 v10.0.0 v1.0.0 v0.10.0
expect v10 v10.0.0 v10.0.0 v10.0.0 v1.0.0 v0.10.0
# One whose run was missed counts.
expect v0 v0.12.0 v0.2.0 v0.12.0 v0.10.0 v0.2.0
# An annotated one that somebody made by hand.
git fetch -q origin tag v0.12.0
git tag -f -m hand v0 v0.12.0 > /dev/null
git push -q -f origin v0
case $(releases v0.12.0 | "$move" v0.12.0) in
  "v0 is at v0.12.0 already") ;;
  *) echo "move-major-tag: an annotated v0 isn't read" >&2; fail=1 ;;
esac

# What it can't do, it fails.
releases v0.7.0 | "$move" v0.7.0 > /dev/null 2>&1 && { echo "move-major-tag: a release without a tag must fail" >&2; fail=1; }
echo "no JSON" | "$move" v0.12.0 > /dev/null 2>&1 && { echo "move-major-tag: a list that isn't one must fail" >&2; fail=1; }
releases v0.12.0 | "$move" > /dev/null 2>&1 && { echo "move-major-tag: no tag must be a usage error" >&2; fail=1; }

# The major tag starts no release.
grep -qF 'tags: ["v*.*.*"]' "$release_yml" || { echo "release.yml: v0 must not match its tags" >&2; fail=1; }

[ "$fail" = 0 ] && echo "move-major-tag: all cases pass"
exit "$fail"
