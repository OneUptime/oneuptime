#!/usr/bin/env bash
#
# Refuses a commit on `release` with which every server would fetch
# OneUptime's whole history (#20761):
#
#   bash Scripts/Release/CheckReleaseHistory.sh <version> <tag of the release before it> <commit> [<repository>]
#
# A server installed as the Docker Compose guide says has one commit, the
# release it was installed at (git clone --depth 1). With its next update git
# gives it everything behind the new release up to that commit. A squashed
# pull request and a branch cut from `release` start at that commit, so what
# is behind them is what is new. A merge commit of a branch cut from main has
# main's line behind it, 25 GB, on servers with a disk of 20 GB.
#
# So this fetches the commit as such a server would, without its files, and
# looks where what came begins: at the release before it alone, or the commit
# is refused. The first job of release.yml runs it, before anything is
# published. RELEASING.md, step 6, says how to merge, and what to do then.
#
# A release cut from main leaves the hotfixes on `release` behind: main has to
# have what they fixed (step 1). Nothing here can tell whether it does, so
# their titles are listed, as a last reminder.

set -euo pipefail

if [ $# -lt 3 ]; then
  echo "usage: $0 <version, e.g. 14.1.0> <tag of the release before it, e.g. 14.0.105> <commit> [<repository>]" >&2
  exit 2
fi

VERSION=$1
PREVIOUS=$2
COMMIT=$3
REPOSITORY=${4:-$(git remote get-url origin)}

server=$(mktemp -d)
trap 'rm -rf "$server"' EXIT

git clone --quiet --bare --depth 1 --filter=tree:0 --branch "$PREVIOUS" "$REPOSITORY" "$server"
git -C "$server" fetch --quiet origin "$COMMIT"

# The commits of the hotfixes since the minor release before a new one. Of
# main's line, which is behind that one, a part comes with them, without files.
list_hotfixes() {
  local minor="${PREVIOUS%.*}.0"

  if [ "${VERSION%.*}" = "${PREVIOUS%.*}" ] || [ "$PREVIOUS" = "$minor" ] ||
    ! git -C "$server" fetch --quiet --depth=1000 origin "refs/tags/$PREVIOUS" "+refs/tags/$minor:refs/tags/$minor" 2>/dev/null; then
    return 0
  fi

  echo "main has to have what the hotfixes from $minor to $PREVIOUS fixed, or $VERSION takes it from the servers again (RELEASING.md, step 1). Their commits:"
  git -C "$server" log --no-merges --invert-grep --grep='^chore: bump version to ' --format='  %h %s' "$PREVIOUS" "^$minor"
}

installed=$(git -C "$server" rev-parse "$PREVIOUS^{commit}")
came=$(git -C "$server" rev-list --count "$COMMIT" "^$installed")

if [ "$(git -C "$server" rev-list --max-parents=0 "$COMMIT")" = "$installed" ]; then
  echo "A server on $PREVIOUS fetches $came commit$([ "$came" -eq 1 ] || echo s) with this release: what is new since then."
  list_hotfixes
  exit 0
fi

echo "::error::$COMMIT has main's history behind it: with it, every server on $PREVIOUS that was installed with git clone --depth 1 would fetch $came commits, the whole of OneUptime's history, instead of the release. Nothing was published. Put release back to the commit it was at, and squash the pull request instead: RELEASING.md, step 6." >&2
exit 1
