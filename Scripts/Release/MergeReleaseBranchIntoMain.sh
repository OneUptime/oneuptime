#!/usr/bin/env bash
#
# Merges a release branch into main, so main has every fix made for the
# release as soon as it is pushed:
#
#   bash Scripts/Release/MergeReleaseBranchIntoMain.sh release-14.0.106
#
# It touches no working tree: the merge is computed by `git merge-tree` (git
# 2.40 or newer), committed with `git commit-tree` as "Merge <branch> into
# main" (main first, the release branch second) and pushed to main. If main
# moved while it worked, it fetches and merges again. If the release branch
# is already in main, it says so and pushes nothing. If the two conflict, it
# pushes nothing, prints the conflicts and exits 1: merge them by hand in a
# checkout, keeping both sides' intent.
#
# The branch, or what is left of it. GitHub deletes a pull request's branch
# when the pull request merges (the repository's delete_branch_on_merge), so
# by the last run, right after the release pull request merged into
# `release`, the branch is gone, and fetching it failed (#10981). `release`
# then says which pull request it was, in the latest commit on its
# first-parent line that GitHub wrote for the branch:
#
#   - "Release <version> (#<n>)": pull request n of release-<version>, squashed
#     (RELEASING.md, step 6). Its last head is the pull request's, which
#     GitHub keeps as refs/pull/<n>/head.
#   - "Merge pull request #<n> from <owner>/<branch>": merged with a merge
#     commit, whose second parent is its last head.
#
# The script merges that head, as it would have merged the branch, and says
# so. A branch that is neither on the remote nor merged into `release` is
# refused: nothing says what to merge.
#
# A squash is recorded in main besides, as the second parent of a commit of
# its own ("Record <branch>, squashed into release, in main"): nothing else
# tells git that main has what the squash did, and the next release's pull
# request would conflict with it wherever main has changed since. What it
# takes from the squash is what `release` had and the branch did not.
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

# The latest commit on release's first-parent line that a pull request from
# the branch made, as "<commit> <pull request number>"; fails when there is
# none.
merged_pull_request() {
  local commit parents subject
  local merge='^Merge pull request #([0-9]+) from [^/[:space:]]+/(.+)$'
  local squash='^Release (.+) \(#([0-9]+)\)$'
  while IFS=$'\t' read -r commit parents subject; do
    if [[ "$parents" == *" "* ]]; then
      if [[ "$subject" =~ $merge ]] && [[ "${BASH_REMATCH[2]}" == "$RELEASE_BRANCH" ]]; then
        echo "$commit ${BASH_REMATCH[1]}"
        return 0
      fi
    elif [[ "$subject" =~ $squash ]] && [[ "release-${BASH_REMATCH[1]}" == "$RELEASE_BRANCH" ]]; then
      echo "$commit ${BASH_REMATCH[2]}"
      return 0
    fi
  done < <(git log --first-parent --format='%H%x09%P%x09%s' "refs/remotes/$REMOTE/release")
  return 1
}

# Merges $2 into $1 without a working tree and prints the merge's tree, or
# the files that conflict and fails. $3 is what git takes for the commit the
# two have in common, where it cannot tell itself.
merged_tree() {
  local merged
  if ! merged=$(git merge-tree --write-tree --name-only ${3:+--merge-base="$3"} "$1" "$2"); then
    echo "$merged" | tail -n +2
    return 1
  fi
  echo "$merged" | head -n 1
}

for attempt in 1 2 3 4 5; do
  on_remote="false"
  if remote_has_branch; then
    on_remote="true"
  fi

  git fetch --quiet "$REMOTE" main release
  main=$(git rev-parse "refs/remotes/$REMOTE/main")

  # The pull request `release` has from it: its last head, what holds that, and the squash.
  head=""
  squash=""
  if found=$(merged_pull_request); then
    merge=${found%% *}
    pull_request=${found##* }
    holder="that merge"
    if ! head=$(git rev-parse --verify --quiet "${merge}^2"); then
      squash=$merge
      holder="the pull request"
      git fetch --quiet "$REMOTE" "refs/pull/$pull_request/head"
      head=$(git rev-parse FETCH_HEAD)
    fi
  fi

  if [ "$on_remote" = "true" ]; then
    git fetch --quiet "$REMOTE" "$RELEASE_BRANCH"
    branch=$(git rev-parse "refs/remotes/$REMOTE/$RELEASE_BRANCH")
    # What to merge by hand on a conflict.
    branch_ref="$REMOTE/$RELEASE_BRANCH"
  elif [ -n "$head" ]; then
    branch=$head
    branch_ref=$branch
    if [ "$attempt" -eq 1 ]; then
      echo "$RELEASE_BRANCH is no longer on $REMOTE: GitHub deleted it when pull request #$pull_request merged into release ($(git rev-parse --short "$merge")). Merging its last head, $(git rev-parse --short "$branch"), which $holder holds."
    fi
  else
    echo "$RELEASE_BRANCH is not on $REMOTE, and $REMOTE/release has no merge of a pull request from it (\"Release ${RELEASE_BRANCH#release-} (#<n>)\" or \"Merge pull request #<n> from <owner>/$RELEASE_BRANCH\", which GitHub writes when one merges): nothing says what to merge, and nothing was pushed. Check the branch's name: git ls-remote --heads $REMOTE 'release-*'" >&2
    exit 1
  fi

  merged=$main

  if ! git merge-base --is-ancestor "$branch" "$merged"; then
    if ! tree=$(merged_tree "$merged" "$branch"); then
      echo "$RELEASE_BRANCH conflicts with main; nothing was pushed. The conflicts:" >&2
      echo "$tree" >&2
      echo "Merge it by hand, then run this again: git checkout -B merge-$RELEASE_BRANCH $REMOTE/main && git merge --no-ff -m \"Merge $RELEASE_BRANCH into main\" $branch_ref" >&2
      exit 1
    fi
    merged=$(git commit-tree "$tree" -p "$merged" -p "$branch" \
      -m "Merge $RELEASE_BRANCH into main")
  fi

  if [ -n "$squash" ] && ! git merge-base --is-ancestor "$squash" "$merged"; then
    record="Record $RELEASE_BRANCH, squashed into release, in main"
    if ! tree=$(merged_tree "$merged" "$squash" "$head"); then
      echo "What release has beyond $RELEASE_BRANCH conflicts with main; nothing was pushed. The conflicts:" >&2
      echo "$tree" >&2
      echo "Record it by hand: git checkout -B merge-$RELEASE_BRANCH $REMOTE/main && git merge --no-ff -m \"Merge $RELEASE_BRANCH into main\" $branch_ref && git merge --no-ff -s ours -m \"$record\" $squash" >&2
      echo "Then bring over what main lacks of what release has beyond the branch: git diff $head $squash" >&2
      exit 1
    fi
    merged=$(git commit-tree "$tree" -p "$merged" -p "$squash" -m "$record")
  fi

  if [ "$merged" = "$main" ]; then
    echo "main already has $RELEASE_BRANCH ($(git rev-parse --short "$branch"))."
    exit 0
  fi

  if git push --quiet "$REMOTE" "$merged:refs/heads/main"; then
    echo "Merged $RELEASE_BRANCH ($(git rev-parse --short "$branch")) into main as $(git rev-parse --short "$merged")."
    exit 0
  fi

  echo "main moved while merging (attempt $attempt); fetching and merging again." >&2
done

echo "Could not push the merge after 5 attempts; nothing is left half-done." >&2
exit 1
