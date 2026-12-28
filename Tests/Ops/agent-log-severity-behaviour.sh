#!/usr/bin/env bash
#
# Run the agents' log severity chain in the real collector, with each config
# exactly as it ships, over the corpus of Tests/Ops/Utils/LogSeverityCorpus.js
# (real log lines, many of them captured from the programs that write them),
# and check the level and the time every record leaves with.
#
# Why this exists (issue #10972): container runtimes record no severity, so
# the agents read one off the line, and for the lines they could not read
# they guessed from the stream: stderr was ERROR. The read missed a time
# ending in "Z", hclog's "@level", klog's letter and PostgreSQL's "LOG", and
# programs write all their logs to stderr more often than not, so their INFO
# and WARN lines were stored as Errors - and `filters.logs.minSeverity: ERROR`
# kept them. ContainerAgentLogSeverity.test.js runs the chain's patterns in
# JavaScript; only the collector shows what RE2, expr-lang and the stanza
# operators make of them, on the version the agent runs - and, for the
# Kubernetes agent, on 0.96.0, which an upgrade with --reuse-values keeps.
#
# Each case is its own container's log file, in the layout its runtime
# writes: a Kubernetes node's /var/log/pods (CRI lines), Docker's json-file
# logs (the Docker and Docker Swarm agents) and Podman's k8s-file logs. Every
# case must leave with the corpus's severity, at the number OneUptime's ingest
# stores the word it names at (LOG_SEVERITY_NUMBER_BY_TEXT, issue #11228: the
# collector's severityText is the word the chain lifted), no case may leave
# twice or not at all, and the collector may log no error for a line. With
# filters.logs.minSeverity=ERROR, what is below ERROR must be dropped at the
# node and what has no severity kept.
#
# Every record must have the time its line was written at too (issue #20462):
# containerd and Docker end a line's time in "Z", and Podman in the host's
# offset from UTC in numbers. A time in another form than its layout is not
# read, and the line is filed under the moment the agent read it.
#
# What a container writes as one line is one record, with the text it wrote
# (issue #20568): a runtime writes a long line in parts, and the lines of
# stdout and stderr in turn. LogSeverityBehaviour.js's LONG_LINES are such
# containers, read beside the corpus. The chart reads them in the format of a
# node that runs Docker too.
#
# With the documented logs.extraOperators example set (issue #11225; on the
# Kubernetes agent through its chart, on the container agents through their
# ONEUPTIME_LOG_OPERATOR_<n> variables), the in-house lines it reads
# (Utils/ExtraLogOperatorExamples.js) must leave at the levels it names, and
# the whole corpus beside them as it does without it.
#
# CONFIG_ROOT runs it against another checkout's configs and chart (the
# corpus and this script stay this checkout's): that is how the misreading of
# a config from before the fix is shown.
#
# --throughput (issue #12463) measures the chain instead of checking it: the
# corpus, many times over, through the chart's node collector at the
# DaemonSet's CPU limit (200m), once as the chart renders it and once with
# every line sent past the readers to the stdout fallback, in turn for
# THROUGHPUT_ROUNDS rounds (3). It reports the lines a second each read and
# the CPU each spent a line, which its container's cgroup counts, so it holds
# on a busy machine. Helm flags after it go to the render, so
# `--throughput --set image.tag=0.96.0` measures the collector a --reuse-values
# upgrade keeps, and CONFIG_ROOT another checkout's chain.
#
# Needs docker and helm. Usage: bash Tests/Ops/agent-log-severity-behaviour.sh
# [--throughput [helm flags...]]

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
CONFIG_ROOT="${CONFIG_ROOT:-${REPO_ROOT}}"
CHART="${CONFIG_ROOT}/HelmChart/Public/kubernetes-agent"
RUN_ID="agent-log-severity-$$"

WORK_DIR="$(mktemp -d)"
cleanup() {
  docker ps -aq --filter "name=${RUN_ID}-" | xargs docker rm -f >/dev/null 2>&1 || true
  rm -rf "${WORK_DIR}"
}
trap cleanup EXIT
chmod 0755 "${WORK_DIR}"

# js-yaml is a devDependency of this package.
cd "${REPO_ROOT}/Tests/Ops"
HELPER="${REPO_ROOT}/Tests/Ops/Utils/LogSeverityBehaviour.js"

# The image the container agents are built FROM.
AGENT_IMAGE="$(sed -n 's/^FROM \(otel\/opentelemetry-collector-contrib:[^ ]*\).*/\1/p' "${CONFIG_ROOT}/agents/DockerAgent/Dockerfile.tpl")"

failures=0

# What one run adds to the corpus's fixtures (--extra-operators), and to the
# collector's variables (the container agents' operators). Set by a case for
# its run.
FIXTURE_FLAGS=()
COLLECTOR_ENV=()

# run_collector <label> <image> <fixture mount point> <layout> [--min-severity LEVEL]
run_collector() {
  local label="$1" image="$2" mount="$3" layout="$4"
  shift 4
  local dir="${WORK_DIR}/${label}"

  node "${HELPER}" fixtures "${layout}" "${dir}/logs" ${FIXTURE_FLAGS[@]+"${FIXTURE_FLAGS[@]}"}
  chmod -R a+rX "${dir}"
  mkdir -p "${dir}/out"
  chmod 0777 "${dir}/out"
  chmod 0644 "${dir}/config.yaml"

  echo "    collector image: ${image}"
  docker run -d --name "${RUN_ID}-${label}" \
    --hostname "severity-behaviour" \
    -v "${dir}/config.yaml":/etc/behaviour/config.yaml:ro \
    -v "${dir}/logs":"${mount}":ro \
    -v "${dir}/out":/out \
    ${COLLECTOR_ENV[@]+"${COLLECTOR_ENV[@]}"} \
    "${image}" --config /etc/behaviour/config.yaml >/dev/null

  # The file exporter writes as records arrive, and the recombine operator
  # holds each file's last record for its 5s flush period. Wait until the
  # count stops growing.
  local previous=-1 count=0 stable=0
  for _ in $(seq 1 90); do
    sleep 1
    count="$(node "${HELPER}" count "${dir}/out/logs.json")"
    if [ "${count}" = "${previous}" ] && [ "${count}" != "0" ]; then
      stable=$((stable + 1))
      if [ "${stable}" -ge 8 ]; then
        break
      fi
    else
      stable=0
    fi
    previous="${count}"
  done

  # Stopped before it is judged, so the exporter has written all it holds
  # and the file is whole.
  docker stop --time 20 "${RUN_ID}-${label}" >/dev/null 2>&1 || true
  docker logs "${RUN_ID}-${label}" >"${dir}/collector.log" 2>&1 || true

  if ! node "${HELPER}" check "${dir}/logs/../cases.json" "${dir}/out/logs.json" "${dir}/collector.log" "$@"; then
    echo "    FAILED: ${label}"
    tail -20 "${dir}/collector.log"
    failures=$((failures + 1))
  fi

  docker rm -f "${RUN_ID}-${label}" >/dev/null 2>&1 || true
}

# kubernetes_case <label> [--docker-runtime] [--min-severity LEVEL] [--extra-operators] [helm --set flags...]
kubernetes_case() {
  local label="$1" layout=pods
  shift
  if [ "${1:-}" = "--docker-runtime" ]; then
    layout=pods-docker
    shift
  fi
  local filter=()
  if [ "${1:-}" = "--min-severity" ]; then
    filter=(--min-severity "$2")
    shift 2
  fi
  local operators=()
  FIXTURE_FLAGS=()
  COLLECTOR_ENV=()
  if [ "${1:-}" = "--extra-operators" ]; then
    shift
    if ! grep -q '^  extraOperators:' "${CHART}/values.yaml"; then
      echo "==> ${label}: skipped, this chart has no logs.extraOperators"
      return 0
    fi
    operators=(--set-json "logs.extraOperators=$(node "${HELPER}" operators json)")
    FIXTURE_FLAGS=(--extra-operators)
  fi
  local dir="${WORK_DIR}/${label}"
  mkdir -p "${dir}"

  echo "==> ${label}: the kubernetes-agent chart's DaemonSet"
  helm template behaviour "${CHART}" \
    --set clusterName=behaviour-test \
    --set oneuptime.url=https://oneuptime.example.com \
    --set oneuptime.apiKey=behaviour-test \
    --set logs.enabled=true \
    --set logs.mode=daemonset \
    ${operators[@]+"${operators[@]}"} \
    "$@" \
    >"${dir}/rendered.yaml"

  if [ "${#filter[@]}" -gt 0 ]; then
    node "${HELPER}" config kubernetes "${dir}/rendered.yaml" "${dir}" --min-severity
  else
    node "${HELPER}" config kubernetes "${dir}/rendered.yaml" "${dir}"
  fi

  run_collector "${label}" "$(cat "${dir}/image")" /var/log/pods "${layout}" "${filter[@]}"
}

# agent_case <agent> <layout> <mount point> [--extra-operators]
agent_case() {
  local agent="$1" layout="$2" mount="$3"
  local label
  label="$(echo "${agent}" | tr '[:upper:]' '[:lower:]')"
  FIXTURE_FLAGS=()
  COLLECTOR_ENV=()
  if [ "${4:-}" = "--extra-operators" ]; then
    label="${label}-extra-operators"
    if ! grep -q 'ONEUPTIME_LOG_OPERATOR_1' "${CONFIG_ROOT}/agents/${agent}/otel-collector-config.yaml"; then
      echo "==> ${label}: skipped, this config has no log operator slots"
      return 0
    fi
    local variable
    while IFS= read -r variable; do
      COLLECTOR_ENV+=(-e "${variable}")
    done < <(node "${HELPER}" operators env)
    FIXTURE_FLAGS=(--extra-operators)
  fi
  local dir="${WORK_DIR}/${label}"
  mkdir -p "${dir}"

  echo "==> ${label}: agents/${agent}/otel-collector-config.yaml"
  node "${HELPER}" config agent "${CONFIG_ROOT}/agents/${agent}/otel-collector-config.yaml" "${dir}"
  run_collector "${label}" "${AGENT_IMAGE}" "${mount}" "${layout}"
}

# The CPU a container has used, in microseconds, as its cgroup counts it
# (cgroup v2 under systemd or cgroupfs, or v1's cpuacct); nothing where none
# of them is there to read.
container_cpu_usec() {
  local id="$1" file
  for file in \
    "/sys/fs/cgroup/system.slice/docker-${id}.scope/cpu.stat" \
    "/sys/fs/cgroup/docker/${id}/cpu.stat"; do
    if [ -r "${file}" ]; then
      awk '$1 == "usage_usec" { print $2 }' "${file}"
      return 0
    fi
  done
  for file in \
    "/sys/fs/cgroup/cpuacct/system.slice/docker-${id}.scope/cpuacct.usage" \
    "/sys/fs/cgroup/cpu,cpuacct/system.slice/docker-${id}.scope/cpuacct.usage" \
    "/sys/fs/cgroup/cpuacct/docker/${id}/cpuacct.usage" \
    "/sys/fs/cgroup/cpu,cpuacct/docker/${id}/cpuacct.usage"; do
    if [ -r "${file}" ]; then
      echo $(($(cat "${file}") / 1000))
      return 0
    fi
  done
}

# throughput_run <dir> <chain|no-chain> <records>: one collector over the
# --throughput fixtures, at the DaemonSet's CPU limit, until its exporter has
# counted every record; prints the run's rate as a JSON line.
throughput_run() {
  local dir="$1" config="$2" records="$3"
  local name="${RUN_ID}-throughput" log="${dir}/collector.log"
  local id count=0 previous=-1 stable=0 usage=""

  docker rm -f "${name}" >/dev/null 2>&1 || true
  docker run -d --name "${name}" --cpus "$(cat "${dir}/cpus")" \
    -v "${dir}/${config}.yaml":/etc/behaviour/config.yaml:ro \
    -v "${dir}/logs":/var/log/pods:ro \
    "$(cat "${dir}/image")" --config /etc/behaviour/config.yaml >/dev/null
  id="$(docker inspect -f '{{.Id}}' "${name}")"

  for _ in $(seq 1 1200); do
    sleep 1
    docker logs "${name}" >"${log}" 2>&1 || true
    count="$( (grep -o '"log records": [0-9]*' "${log}" || true) | awk '{ s += $3 } END { print s + 0 }')"
    if [ "${count}" -ge "${records}" ]; then
      usage="$(container_cpu_usec "${id}")"
      break
    fi
    # A collector that stops sending for 30s has stopped.
    if [ "${count}" = "${previous}" ]; then
      stable=$((stable + 1))
      if [ "${stable}" -ge 30 ]; then
        break
      fi
    else
      stable=0
    fi
    previous="${count}"
  done

  docker logs "${name}" >"${log}" 2>&1 || true
  docker rm -f "${name}" >/dev/null 2>&1 || true
  if [ "${count}" != "${records}" ]; then
    echo "    FAILED: ${config} sent ${count} of the ${records} records" >&2
    tail -20 "${log}" >&2
    return 1
  fi
  node "${HELPER}" throughput-rate "${config}" "${log}" "${usage}"
}

# throughput [helm flags...]
throughput() {
  local dir="${WORK_DIR}/throughput" rounds="${THROUGHPUT_ROUNDS:-3}"
  local records round config run
  mkdir -p "${dir}"
  chmod 0755 "${dir}"

  helm template behaviour "${CHART}" \
    --set clusterName=behaviour-test \
    --set oneuptime.url=https://oneuptime.example.com \
    --set oneuptime.apiKey=behaviour-test \
    --set logs.enabled=true \
    --set logs.mode=daemonset \
    "$@" \
    >"${dir}/rendered.yaml"
  node "${HELPER}" throughput-config "${dir}/rendered.yaml" "${dir}"
  records="$(node "${HELPER}" throughput-fixtures "${dir}/logs" "${THROUGHPUT_REPEATS:-200}")"
  chmod -R a+rX "${dir}"
  chmod 0644 "${dir}/chain.yaml" "${dir}/no-chain.yaml"

  echo "==> throughput: the kubernetes-agent chart's node collector, $(cat "${dir}/image"), --cpus $(cat "${dir}/cpus"), ${records} records a run"
  : >"${dir}/runs.jsonl"
  for round in $(seq 1 "${rounds}"); do
    for config in chain no-chain; do
      if ! run="$(throughput_run "${dir}" "${config}" "${records}")"; then
        exit 1
      fi
      echo "    round ${round}: ${run}"
      echo "${run}" >>"${dir}/runs.jsonl"
    done
  done
  echo "==> the median of ${rounds} rounds:"
  node "${HELPER}" throughput-summary "${dir}/runs.jsonl"
}

if [ "${1:-}" = "--throughput" ]; then
  shift
  throughput "$@"
  exit 0
fi

kubernetes_case kubernetes-pinned
# `helm upgrade --reuse-values` keeps the image.tag an older install was
# given, and the chart pinned 0.96.0 before.
kubernetes_case kubernetes-0.96.0 --set image.tag=0.96.0
kubernetes_case kubernetes-docker-runtime --docker-runtime
# What the issue asked of the filter: drop what is below ERROR at the node,
# and keep what has no severity.
kubernetes_case kubernetes-min-error --min-severity ERROR --set filters.logs.minSeverity=ERROR
kubernetes_case kubernetes-0.96.0-min-error --min-severity ERROR --set filters.logs.minSeverity=ERROR --set image.tag=0.96.0
agent_case DockerAgent docker /var/lib/docker/containers
agent_case DockerSwarmAgent docker /var/lib/docker/containers
agent_case PodmanAgent podman /var/lib/containers/storage/overlay-containers
# logs.extraOperators (issue #11225): the documented example's operators, on
# the in-house lines it reads, beside the whole corpus.
kubernetes_case kubernetes-extra-operators --extra-operators
kubernetes_case kubernetes-0.96.0-extra-operators --extra-operators --set image.tag=0.96.0
kubernetes_case kubernetes-extra-operators-min-error --min-severity ERROR --extra-operators --set filters.logs.minSeverity=ERROR
agent_case DockerAgent docker /var/lib/docker/containers --extra-operators
agent_case DockerSwarmAgent docker /var/lib/docker/containers --extra-operators
agent_case PodmanAgent podman /var/lib/containers/storage/overlay-containers --extra-operators

if [ "${failures}" -gt 0 ]; then
  echo "${failures} run(s) stored log lines at the wrong severity"
  exit 1
fi
echo "==> every line leaves every agent at the level it names, and with no level where it names none"
