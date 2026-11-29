#!/usr/bin/env bash
#
# Merges a release branch into main, so main has every fix made for the
# release as soon as it is pushed:
#
#   bash Scripts/Release/MergeReleaseBranchIntoMain.sh release-14.0.106
#
# It touches no working tree: the merge is computed by `git merge-tree` (git
# 2.38 or newer), committed with `git commit-tree` as "Merge <branch> into
# main" (main first, the release branch second) and pushed to main. If main
# moved while it worked, it fetches and merges again. If the release branch
# is already in main, it says so and pushes nothing. If the two conflict, it
# pushes nothing, prints the conflicts and exits 1: merge them by hand in a
# checkout, keeping both sides' intent.
#
# The branch, or what is left of it. GitHub deletes a pull request's branch
# when the pull request merges (the repository's delete_branch_on_merge), so
# by the last run, right after the release pull request merged into
# `release`, the branch is gone, and fetching it failed (#10981). Its last
# head is then where `release` merged it: the second parent of the latest
# "Merge pull request #<n> from <owner>/<branch>" on release's first-parent
# line, the merge commit GitHub writes. The script merges that head, as it
# would have merged the branch, and says so. A branch that is neither on the
# remote nor merged into `release` is refused: nothing says what to merge.
#
# RELEASING.md says when to run it: after every push to the release branch,
# and once more when its pull request has merged into `release`.
# Tests/Ops/MergeReleaseBranchIntoMain.test.js runs it against local
# repositories.

set -euo pipefail

if [ $# -lt 1 ] || [ -z "$1" ]; then
  echo "usage: $0 <release branch, e.g. release-14.0.106>" >&2
  exit 2
fi

RELEASE_BRANCH=$1
REMOTE=${REMOTE:-origin}

# Whether the remote has the branch now. A remote that cannot be asked
# stops the run: that is no reason to look for what is left of the branch.
remote_has_branch() {
  local status=0
  git ls-remote --exit-code --heads "$REMOTE" "refs/heads/$RELEASE_BRANCH" >/dev/null || status=$?
  case "$status" in
    0) return 0 ;;
    # --exit-code: no ref matched.
    2) return 1 ;;
    *)
      echo "Could not ask $REMOTE whether it has $RELEASE_BRANCH (git ls-remote exited $status); nothing was pushed." >&2
      exit 1
      ;;
  esac
}

# The latest merge of a pull request from the branch on release's
# first-parent line, as "<merge commit> <pull request number>"; fails when
# there is none.
merged_pull_request() {
  local commit subject
  local pattern='^Merge pull request #([0-9]+) from [^/[:space:]]+/(.+)$'
  while IFS=$'\t' read -r commit subject; do
    if [[ "$subject" =~ $pattern ]] && [[ "${BASH_REMATCH[2]}" == "$RELEASE_BRANCH" ]]; then
      echo "$commit ${BASH_REMATCH[1]}"
      return 0
    fi
  done < <(git log --first-parent --merges --format='%H%x09%s' "refs/remotes/$REMOTE/release")
  return 1
}

for attempt in 1 2 3 4 5; do
  if remote_has_branch; then
    git fetch --quiet "$REMOTE" main "$RELEASE_BRANCH"
    branch=$(git rev-parse "refs/remotes/$REMOTE/$RELEASE_BRANCH")
    # What to merge by hand on a conflict.
    branch_ref="$REMOTE/$RELEASE_BRANCH"
  else
    git fetch --quiet "$REMOTE" main release
    if ! found=$(merged_pull_request); then
      echo "$RELEASE_BRANCH is not on $REMOTE, and $REMOTE/release has no merge of a pull request from it (\"Merge pull request #<n> from <owner>/$RELEASE_BRANCH\", which GitHub writes when one merges): nothing says what to merge, and nothing was pushed. Check the branch's name: git ls-remote --heads $REMOTE 'release-*'" >&2
      exit 1
    fi
    merge=${found%% *}
    pull_request=${found##* }
    branch=$(git rev-parse --verify --quiet "${merge}^2")
    branch_ref=$branch
    if [ "$attempt" -eq 1 ]; then
      echo "$RELEASE_BRANCH is no longer on $REMOTE: GitHub deleted it when pull request #$pull_request merged into release ($(git rev-parse --short "$merge")). Merging its last head, $(git rev-parse --short "$branch"), which that merge holds."
    fi
  fi
  main=$(git rev-parse "refs/remotes/$REMOTE/main")

  if git merge-base --is-ancestor "$branch" "$main"; then
    echo "main already has $RELEASE_BRANCH ($(git rev-parse --short "$branch"))."
    exit 0
  fi

  if ! merged=$(git merge-tree --write-tree --name-only "$main" "$branch"); then
    echo "$RELEASE_BRANCH conflicts with main; nothing was pushed. The conflicts:" >&2
    echo "$merged" | tail -n +2 >&2
    echo "Merge it by hand: git checkout -B merge-$RELEASE_BRANCH $REMOTE/main && git merge --no-ff -m \"Merge $RELEASE_BRANCH into main\" $branch_ref" >&2
    exit 1
  fi

  tree=$(echo "$merged" | head -n 1)
  commit=$(git commit-tree "$tree" -p "$main" -p "$branch" \
    -m "Merge $RELEASE_BRANCH into main")

  if git push --quiet "$REMOTE" "$commit:refs/heads/main"; then
    echo "Merged $RELEASE_BRANCH ($(git rev-parse --short "$branch")) into main as $(git rev-parse --short "$commit")."
    exit 0
  fi

  echo "main moved while merging (attempt $attempt); fetching and merging again." >&2
done

echo "Could not push the merge after 5 attempts; nothing is left half-done." >&2
exit 1
