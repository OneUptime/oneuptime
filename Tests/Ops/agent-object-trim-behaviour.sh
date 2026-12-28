#!/usr/bin/env bash
#
# Run the Kubernetes agent's `transform/k8s-object-trim` processor -- exactly
# as the chart renders it -- inside the collector image the chart ships, feed
# it the records the k8sobjects receiver sends for the objects it pulls and
# watches, and check what comes out.
#
# Why this exists (issue #12451): every object the cluster collector pulls
# goes to OneUptime whole, every 5 minutes, and is stored as a log and in the
# inventory. Two parts of it nothing in OneUptime reads were a third or more
# of it: metadata.managedFields (which client set which field) and the
# kubectl.kubernetes.io/last-applied-configuration annotation (a second copy
# of the manifest a client-side `kubectl apply` was given). The processor
# drops both. tests/k8s-object-trim_test.yaml pins its statements as TEXT and
# `otelcol validate` proves they PARSE; only running them shows what they
# take out -- and that they log no error over an object without annotations,
# which an unguarded statement does on every pull.
#
# Twice: on the collector the chart pins, and on 0.96.0 (rendered for that
# tag), which `helm upgrade --reuse-values` keeps. Both must:
#   - take managedFields and kubectl's annotation off a pulled object and off
#     a watched one (the watch event's `object`), and nothing else: the
#     object's other annotations, a pod template's own annotations and the
#     watch event's type stay;
#   - leave an object with neither as it came, and a body that is text, or
#     whose metadata, annotations or watched object is text;
#   - send every record once, its attributes as they came, and log nothing
#     about the processor.
# Utils/KubernetesAgentObjectTrimBehaviour.js builds the config and the
# records and checks the export; KubernetesAgentObjectTrim.test.js holds them
# to the chart.
#
# Needs docker, helm and node (js-yaml from this package). Usage:
#   bash Tests/Ops/agent-object-trim-behaviour.sh

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
CHART="${REPO_ROOT}/HelmChart/Public/kubernetes-agent"
HELPER="${REPO_ROOT}/Tests/Ops/Utils/KubernetesAgentObjectTrimBehaviour.js"
RUN_ID="agent-object-trim-$$"

WORK_DIR="$(mktemp -d)"
cleanup() {
  docker ps -aq --filter "name=${RUN_ID}-" | xargs docker rm -f >/dev/null 2>&1 || true
  rm -rf "${WORK_DIR}"
}
trap cleanup EXIT
chmod 0755 "${WORK_DIR}"

# js-yaml is a devDependency of this package.
cd "${REPO_ROOT}/Tests/Ops"

EXPECTED_COUNT="$(node "${HELPER}" expected-count)"

# run_case <label> [helm --set ...]
run_case() {
  local label="$1"
  shift
  local dir="${WORK_DIR}/${label}"
  mkdir -p "${dir}/out"
  chmod 0755 "${dir}"
  # The collector image runs as a non-root user and writes its output here.
  chmod 0777 "${dir}/out"

  echo "==> ${label}: rendering kubernetes-agent chart $*"
  helm template behaviour "${CHART}" \
    --set clusterName=behaviour-test \
    --set oneuptime.url=https://oneuptime.example.com \
    --set oneuptime.apiKey=behaviour-test \
    "$@" \
    >"${dir}/rendered.yaml"

  # The processor and the image, lifted out of the render, so this tests what
  # ships rather than a copy of it.
  node "${HELPER}" config "${dir}/rendered.yaml" "${dir}"
  chmod 0755 "${dir}/in"
  chmod 0644 "${dir}/config.yaml" "${dir}/in/records.json"
  local image
  image="$(cat "${dir}/image")"
  echo "    collector image: ${image}"

  local host="${RUN_ID}-${label}"
  docker run -d --name "${host}" \
    -v "${dir}/config.yaml":/etc/behaviour/config.yaml:ro \
    -v "${dir}/in":/in:ro \
    -v "${dir}/out":/out \
    "${image}" --config /etc/behaviour/config.yaml >/dev/null

  # The file exporter writes as records arrive; wait for all of them.
  for _ in $(seq 1 60); do
    if [ "$(node "${HELPER}" count "${dir}/out/logs.json")" -ge "${EXPECTED_COUNT}" ]; then
      break
    fi
    sleep 1
  done

  node "${HELPER}" check "${dir}/out/logs.json" "${label} on ${image}"

  # A statement that fails is logged, and leaves the record as it was
  # (error_mode: ignore): one that fails over any record fails here.
  local logged
  logged="$(docker logs "${host}" 2>&1 | grep -E $'\t(warn|error)\t' | grep -F 'k8s-object-trim' || true)"
  if [ -n "${logged}" ]; then
    echo "    FAILED: ${label}: the processor logged on ${image}:"
    printf '%s\n' "${logged}" | tail -10
    exit 1
  fi
  docker rm -f "${host}" >/dev/null
  echo "==> ${label}: managedFields and kubectl's annotation taken out, nothing else, on ${image}"
}

run_case pinned
# `helm upgrade --reuse-values` keeps the image.tag an older install was
# given, and the chart pinned 0.96.0 before.
run_case reuse-values --set image.tag=0.96.0
