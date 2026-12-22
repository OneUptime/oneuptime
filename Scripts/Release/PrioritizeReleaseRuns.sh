#!/usr/bin/env bash
#
# Gives a release the GitHub Actions runners: cancels every queued or running
# workflow run that is not the release's own, again and again, so the runs
# that pushes to main and other pull requests start keep landing on cancelled.
#
#   bash Scripts/Release/PrioritizeReleaseRuns.sh release-14.0.106
#   bash Scripts/Release/PrioritizeReleaseRuns.sh release-14.0.106 --once
#
# The release's own runs are the ones whose branch is `release` (the release
# workflow, after the release pull request merges), the release branch named
# here (its pull request's checks), or its pull request's own refs
# (refs/pull/<number>/head and /merge: CodeQL's runs on the pull request name
# their branch so). Everything else - pushes to main, other pull requests,
# scheduled runs - is cancelled, and can be re-run once the release is out,
# except the scheduled security scans (including CodeQL's nightly scan on main)
# and the stable channel's daily promotion (KEPT_SCHEDULED_SCANS below).
# RELEASING.md says when to start and stop this.
#
# It runs until it is stopped (Ctrl-C, or kill), checking once a minute; with
# --once it checks once and exits. Each cancel is printed with the run's id,
# branch, event and workflow; with DRY_RUN=1 it prints what it would cancel
# and cancels nothing. It needs the GitHub CLI, signed in to an account that
# may cancel runs on the repository (REPO, OneUptime/oneuptime by default).

set -u

if [ $# -lt 1 ] || [ -z "$1" ]; then
  echo "usage: $0 <release branch, e.g. release-14.0.106> [--once]" >&2
  exit 2
fi

RELEASE_BRANCH=$1
ONCE=${2:-}
REPO=${REPO:-OneUptime/oneuptime}
INTERVAL_SECONDS=${INTERVAL_SECONDS:-60}

# The numbers of the release branch's pull requests, as " 6573 " - read again
# on every pass, so a pull request opened after this started counts too.
RELEASE_PULL_REQUESTS=" "

read_release_pull_requests() {
  local numbers
  if numbers=$(gh pr list --repo "$REPO" --head "$RELEASE_BRANCH" --state all \
    --json number --jq '.[].number' 2>/dev/null); then
    RELEASE_PULL_REQUESTS=" $(echo "$numbers" | tr '\n' ' ')"
  fi
}

is_release_run() {
  local branch=$1 number
  if [ "$branch" = "release" ] || [ "$branch" = "$RELEASE_BRANCH" ]; then
    return 0
  fi
  case "$branch" in
    refs/pull/*/head | refs/pull/*/merge)
      number=${branch#refs/pull/}
      number=${number%%/*}
      case "$RELEASE_PULL_REQUESTS" in
        *" $number "*) return 0 ;;
      esac
      ;;
  esac
  return 1
}

# The workflows whose scheduled (or hand-started) runs are never cancelled:
# the scans for vulnerabilities in what OneUptime has already shipped. Each is
# one short job, and with a release most days, cancelling them is how a
# vulnerability published that week goes unseen: the daily Iron Bank
# Preflight was cancelled on 8 of the 9 days before 2026-11-19, the day a
# customer, not a check, found nginx's. Their pull request runs are cancelled
# like any other. Tests/Ops/ImageVulnerabilities.test.js holds the
# Vulnerability Re-scan's name here to its workflow's.
#
# The stable channel's daily promotion (stable-channel.yml, #12895) too: two
# short jobs that only move what earlier releases published, and cancelled on
# every day a release is in flight, the stable channel would stay where it is.
# Tests/Ops/StableChannel.test.js holds its name here to its workflow's.
#
# CodeQL's nightly scan of main (codeql.yml, #13000) too: with a release most
# days, cancelling it every night left main without any completed full code
# scanning run for weeks. Pull request runs of CodeQL Advanced for other PRs
# are still cancelled like any other. Tests/Ops/CodeQlWorkflow.test.js holds
# its name here to its workflow's.
KEPT_SCHEDULED_SCANS=(
  "Vulnerability Re-scan"
  "Dependency Audit"
  "Promote a Release to the Stable Channel"
  "CodeQL Advanced"
)

is_kept_scheduled_scan() {
  local event=$1 name=$2 kept
  case "$event" in
    schedule | workflow_dispatch) ;;
    *) return 1 ;;
  esac
  for kept in "${KEPT_SCHEDULED_SCANS[@]}"; do
    if [ "$name" = "$kept" ]; then
      return 0
    fi
  done
  return 1
}

list_unfinished_runs() {
  local status
  for status in requested waiting pending queued in_progress; do
    gh api --paginate "repos/$REPO/actions/runs?status=$status&per_page=100" \
      --jq '.workflow_runs[] | [.id, (.head_branch // ""), .event, .name] | @tsv' \
      2>/dev/null || true
  done | sort -u
}

while true; do
  read_release_pull_requests
  list_unfinished_runs | while IFS=$'\t' read -r id branch event name; do
    [ -n "$id" ] || continue
    if is_release_run "$branch"; then
      continue
    fi
    if is_kept_scheduled_scan "$event" "$name"; then
      continue
    fi
    if [ -n "${DRY_RUN:-}" ]; then
      echo "would cancel $id ($branch, $event): $name"
      continue
    fi
    if gh api -X POST "repos/$REPO/actions/runs/$id/cancel" >/dev/null 2>&1; then
      echo "$(date -u +%Y-%m-%dT%H:%M:%SZ) cancelled $id ($branch, $event): $name"
    fi
  done

  if [ "$ONCE" = "--once" ]; then
    break
  fi
  sleep "$INTERVAL_SECONDS"
done
