#!/usr/bin/env bash
# Plays the Runner inside the built Runner image container (bash replacement
# for Node's RunnerSide.js, #15620): creates a private Runner file and
# workspace directory, holds ONEUPTIME_RUNNER_KEY in its environment, and runs
# RunnerEscapedStep.sh through the image's setuid launcher and no-network
# filter.
#
#   bash /helpers/RunnerSandboxEscapeCheck.sh <escape|reap|pdeathsig>

set -euo pipefail

LAUNCHER="/usr/lib/oneuptime-runner/javascript-sandbox"
NO_NETWORK="/usr/lib/oneuptime-runner/javascript-sandbox-no-network"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
STEP="${SCRIPT_DIR}/RunnerEscapedStep.sh"
SANDBOX_UID="61007"

live_processes_of() {
  local target_uid="$1"
  local pids=()
  local status_file pid uid_line state_line uid_val
  for status_file in /proc/[0-9]*/status; do
    [ -r "${status_file}" ] || continue
    uid_line="$(grep '^Uid:' "${status_file}" 2>/dev/null || true)"
    state_line="$(grep '^State:' "${status_file}" 2>/dev/null || true)"
    [ -n "${uid_line}" ] || continue
    case "${state_line}" in
      State:*Z*|State:*X*) continue ;;
    esac
    for uid_val in ${uid_line#Uid:}; do
      if [ "${uid_val}" = "${target_uid}" ]; then
        pid="${status_file#/proc/}"
        pid="${pid%/status}"
        pids+=("${pid}")
        break
      fi
    done
  done
  if [ "${#pids[@]}" -gt 0 ]; then
    printf '%s\n' "${pids[@]}" | tr '\n' ',' | sed 's/,$//'
  fi
}

runner_dir="$(mktemp -d /tmp/runner-workspace-XXXXXX)"
runner_file="$(mktemp /tmp/runner-secret-XXXXXX)"
writable_dir="$(mktemp -d /tmp/runner-writable-XXXXXX)"

cleanup() {
  rm -rf "${runner_dir}" "${runner_file}" "${writable_dir}"
}
trap cleanup EXIT

chmod 0700 "${runner_dir}"
printf 'private code' > "${runner_dir}/repository-file"
chmod 0600 "${runner_file}"
printf 'runner secret' > "${runner_file}"
chmod 0777 "${writable_dir}"

scenario="${1:-}"

case "${scenario}" in
  escape)
    env -i \
      PATH="${PATH}" \
      ONEUPTIME_RUNNER_KEY="${ONEUPTIME_RUNNER_KEY:-the-runner-key}" \
      NODE_OPTIONS="--require=/nonexistent/injected.js" \
      LD_PRELOAD="/tmp/not-loaded.so" \
      LANG="C.UTF-8" \
      "${LAUNCHER}" run "${SANDBOX_UID}" "${NO_NETWORK}" \
      /bin/bash "${STEP}" "$$" "${runner_file}" "${runner_dir}" "${LAUNCHER}" "${writable_dir}"
    ;;

  reap)
    "${LAUNCHER}" run "${SANDBOX_UID}" "${NO_NETWORK}" \
      /bin/bash -c 'setsid /bin/sleep 300 >/dev/null 2>&1 </dev/null & sleep 0.2'
    before="$(live_processes_of "${SANDBOX_UID}")"
    set +e
    "${LAUNCHER}" reap "${SANDBOX_UID}"
    reap_status="$?"
    set -e
    after=""
    for _ in 1 2 3 4 5 6 7 8 9 10; do
      after="$(live_processes_of "${SANDBOX_UID}")"
      [ -z "${after}" ] && break
      sleep 0.1
    done
    echo "before=${before}"
    echo "reapStatus=${reap_status}"
    echo "after=${after}"
    ;;

  pdeathsig)
    "${LAUNCHER}" run "${SANDBOX_UID}" /bin/bash -c 'exec /bin/sleep 300' >/dev/null 2>&1 &
    launcher_pid="$!"
    before=""
    for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
      before="$(live_processes_of "${SANDBOX_UID}")"
      [ -n "${before}" ] && break
      sleep 0.1
    done
    kill -9 "${launcher_pid}" 2>/dev/null || true
    wait "${launcher_pid}" 2>/dev/null || true
    after=""
    for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
      after="$(live_processes_of "${SANDBOX_UID}")"
      [ -z "${after}" ] && break
      sleep 0.1
    done
    echo "before=${before}"
    echo "after=${after}"
    ;;

  *)
    echo "Unknown scenario: ${scenario}" >&2
    exit 64
    ;;
esac
