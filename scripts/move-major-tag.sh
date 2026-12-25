#!/usr/bin/env bash
# Points the major version's tag (`v0`, one day `v1`) at its newest published release, so that
# `uses: propelmc/propel@v0` follows the releases. .github/workflows/major-tag.yml runs it when
# somebody publishes one:
#
#   gh release list --limit 1000 --json tagName,isDraft,isPrerelease | scripts/move-major-tag.sh [--dry-run] TAG
#
# TAG is the release that was published, and only says which major version it is about. Which release is
# the newest is read from the list, where drafts and pre-releases don't count. So the tag never goes
# back when an older version is published later, and a run that was missed is made up for by the next.
#
# `--dry-run` says what it would do and pushes nothing. The tag is pushed to the remote `origin`.
set -euo pipefail

dry_run=
if [ "${1:-}" = --dry-run ]; then
  dry_run=1
  shift
fi
if [ $# != 1 ]; then
  echo "usage: $0 [--dry-run] TAG < RELEASES_JSON" >&2
  exit 2
fi
tag=$1
published=$(jq -r '.[] | select((.isDraft or .isPrerelease) | not) | .tagName')

n='(0|[1-9][0-9]*)'
if ! [[ $tag =~ ^v$n\. ]]; then
  echo "$tag is no version (v1.2.3): no tag moves"
  exit 0
fi
major=v${BASH_REMATCH[1]}

newest=$(grep -E "^$major\.$n\.$n$" <<< "$published" | sort -t. -k2,2n -k3,3n | tail -n1 || true)
if [ -z "$newest" ]; then
  echo "No release $major.x.y is published: no tag moves"
  exit 0
fi

git fetch -q --no-tags origin "+refs/tags/$newest:refs/tags/$newest"
commit=$(git rev-parse "refs/tags/$newest^{commit}")
# Of an annotated tag the last line is its commit.
now=$(git ls-remote origin "refs/tags/$major" "refs/tags/$major^{}" | tail -n1 | cut -f1)
if [ "$now" = "$commit" ]; then
  echo "$major is at $newest already"
elif [ -n "$dry_run" ]; then
  echo "$major would move to $newest ($commit)"
else
  git push -q origin "+$commit:refs/tags/$major"
  echo "$major moved to $newest ($commit)"
fi
