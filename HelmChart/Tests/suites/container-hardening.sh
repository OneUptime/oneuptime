#!/usr/bin/env bash
#
# Cluster-backed tests for what the chart lets each container do (#17125, #12859,
# #16332).
#
# tests/container-hardening_test.yaml in the chart and
# Tests/Ops/HelmPodSecurityPresets.test.js hold the manifests to rules written
# down there. Whether Kubernetes reads them the same way, and whether the
# databases run with the rights the chart leaves them, takes a cluster:
#
#   1. Kubernetes is asked, workload by workload, what Pod Security refuses.
#      "baseline": nothing. "restricted": nothing under platform.preset, and
#      without a preset the databases and the global Runner, and nothing else, as
#      docs/configuration.md and the install's notes say.
#   2. An install from an earlier release, whose databases ran with every right a
#      container runtime gives, is upgraded without a value changed: PostgreSQL
#      and ClickHouse start on the volumes and the data they had, Valkey starts
#      as its own user, and none of them can gain a right any more.
#      platform.preset: none renders the pods of that release.
#   3. The same install moves to platform.preset: restricted, in a namespace
#      that enforces it: the databases run as their own users from the start, on
#      the same data.
#
# The images it pulls are the datastores' own (ci-values.yaml). OneUptime's are
# left out (deployment.disableDeployments), since the job that runs this has
# none: HelmChart/Tests/index.sh installs the chart with them, on the same
# defaults.

# shellcheck source=../lib/harness.sh
source "$(cd "$(dirname "${BASH_SOURCE[0]}")/../lib" && pwd)/harness.sh"

NAMESPACE="${NAMESPACE:-oneuptime-hardening-test}"
RELEASE="${RELEASE:-ou}"
READY_TIMEOUT="${READY_TIMEOUT:-600s}"

POSTGRES="statefulset/${RELEASE}-postgresql"
CLICKHOUSE="statefulset/${RELEASE}-clickhouse-shard0"
VALKEY="statefulset/${RELEASE}-valkey"

WORK_DIR="$(mktemp -d)"
cleanup_work_dir() {
    rm -rf "$WORK_DIR"
    if [ "$HELM_TEST_MANAGED_CLUSTER" != "true" ]; then
        harness_delete_cluster
    fi
}

in_namespace() {
    kubectl --namespace "$NAMESPACE" "$@"
}

harness_start_cluster
trap cleanup_work_dir EXIT

# ---------------------------------------------------------------------------
echo
echo "=== 1. what Pod Security refuses, by Kubernetes itself ==="
# ---------------------------------------------------------------------------

# A namespace that says what it would refuse. Pod Security refuses pods, and for
# a workload it only warns, about the pods it would make.
ASKED_NAMESPACE="${NAMESPACE}-asked"
harness_namespace "$ASKED_NAMESPACE"

ask_about() {
    # ask_about <Pod Security level>
    kubectl label namespace "$ASKED_NAMESPACE" --overwrite "pod-security.kubernetes.io/warn=$1" >/dev/null
}

# A pod is refused without its service account, which Kubernetes makes a moment
# after the namespace.
for _ in $(seq 30); do
    kubectl --namespace "$ASKED_NAMESPACE" get serviceaccount default >/dev/null 2>&1 && break
    sleep 1
done

# Every workload the chart can run without a kind of its own in the cluster
# (KEDA's and the databases' operators').
EVERY_WORKLOAD=(
    --namespace "$ASKED_NAMESPACE"
    --set worker.enabled=true
    --set criticalWorker.enabled=true
    --set telemetryWriter.enabled=true
    --set ingest.enabled=true
    --set home.enabled=true
    --set sipVoiceGateway.enabled=true
    --set pgbouncer.enabled=true
    --set clamav.enabled=true
    --set testServer.enabled=true
    --set cronJobs.cleanup.enabled=true
)

# The rendered workloads whose pods the namespace would refuse, one per line. The
# API server checks everything else about them too, and one it does not accept is
# named with what it said.
refused_workloads() {
    # refused_workloads <dir>
    local file answer
    for file in "$1"/*; do
        if ! answer="$(kubectl --namespace "$ASKED_NAMESPACE" apply --dry-run=server --filename "$file" 2>&1)"; then
            echo "$(basename "$file") is not accepted: ${answer}"
        elif grep -q "would violate PodSecurity" <<<"$answer"; then
            basename "$file"
        fi
    done
}

render "${WORK_DIR}/default.yaml" "${EVERY_WORKLOAD[@]}"
split_workloads "${WORK_DIR}/default.yaml" "${WORK_DIR}/default"
workloads="$(find "${WORK_DIR}/default" -type f | wc -l | tr -d ' ')"
if [ "$workloads" -ge 20 ]; then
    pass "the chart renders ${workloads} workloads to ask about"
else
    fail "the chart renders ${workloads} workloads to ask about, fewer than 20"
fi

ask_about baseline
assert_eq "without a preset, baseline refuses nothing" "" "$(refused_workloads "${WORK_DIR}/default")"

render "${WORK_DIR}/raw-sockets.yaml" "${EVERY_WORKLOAD[@]}" --set 'probes.one.containerSecurityContext.capabilities.add={NET_RAW}'
split_workloads "${WORK_DIR}/raw-sockets.yaml" "${WORK_DIR}/raw-sockets"
assert_eq "it refuses a probe that the values give raw sockets" "Deployment@oneuptime-probe-one" \
    "$(refused_workloads "${WORK_DIR}/raw-sockets")"

ask_about restricted
assert_eq "without a preset, restricted refuses the datastores that start as root and the global Runner, and nothing else" \
    "$(printf '%s\n' \
        Deployment@oneuptime-clamav \
        Deployment@oneuptime-global-runner \
        StatefulSet@oneuptime-clickhouse-shard0 \
        StatefulSet@oneuptime-postgresql)" \
    "$(refused_workloads "${WORK_DIR}/default" | sort)"

for preset in restricted gke-autopilot openshift; do
    render "${WORK_DIR}/${preset}.yaml" "${EVERY_WORKLOAD[@]}" --set "platform.preset=${preset}"
    split_workloads "${WORK_DIR}/${preset}.yaml" "${WORK_DIR}/${preset}"
    assert_eq "with platform.preset ${preset}, it refuses nothing" "" "$(refused_workloads "${WORK_DIR}/${preset}")"
done

# ---------------------------------------------------------------------------
echo
echo "=== 2. an install from an earlier release, upgraded ==="
# ---------------------------------------------------------------------------

harness_namespace "$NAMESPACE"
# A cluster kept from an earlier run (KEEP_CLUSTER=true) still has the release
# and its volumes; start from nothing either way.
kubectl label namespace "$NAMESPACE" pod-security.kubernetes.io/enforce- >/dev/null 2>&1 || true
helm uninstall "$RELEASE" --namespace "$NAMESPACE" --wait >/dev/null 2>&1 || true
in_namespace delete persistentvolumeclaim --all --wait >/dev/null 2>&1 || true

HELM_ARGS=(
    --namespace "$NAMESPACE"
    --values "${TESTS_DIR}/ci-values.yaml"
    --set deployment.disableDeployments=true
)

datastores_ready() {
    # datastores_ready <when>
    local workload
    for workload in "$POSTGRES" "$CLICKHOUSE" "$VALKEY"; do
        if in_namespace rollout status "$workload" --timeout="$READY_TIMEOUT" >/dev/null; then
            pass "${workload#*/} is ready, $1"
        else
            fail "${workload#*/} did not become ready, $1"
            in_namespace describe "$workload" | tail -n 15 || true
            in_namespace logs "$workload" --all-containers --tail=40 || true
        fi
    done
}

# The chart's pg_hba.conf trusts local connections.
psql_query() {
    in_namespace exec "$POSTGRES" --container postgresql -- psql -U postgres -d oneuptimedb -tAc "$1" 2>&1 || true
}

clickhouse_query() {
    # The query goes in as an argument, so the shell in the pod does not read it.
    # shellcheck disable=SC2016
    in_namespace exec "$CLICKHOUSE" --container clickhouse -- sh -c \
        'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD" --query "$1"' sh "$1" 2>&1 || true
}

# What the kernel holds a container's first process to: its user, the
# capabilities it or anything it starts can ever have, and whether it can gain
# more than it has.
rights_of() {
    # rights_of <container of the workload> <workload>
    in_namespace exec "$2" --container "$1" -- awk '
        /^Uid:/ { uid = $2 }
        /^CapBnd:/ { capabilities = $2 }
        /^NoNewPrivs:/ { stuck = $2 }
        END { print "user " uid ", capabilities " capabilities ", no new privileges " stuck }
    ' /proc/1/status 2>&1 || true
}

helm install "$RELEASE" "$HELM_CHART_DIR" "${HELM_ARGS[@]}" --set platform.preset=none >/dev/null
datastores_ready "as in an earlier release"

assert_present "PostgreSQL can still gain rights then" "$(rights_of postgresql "$POSTGRES")" "no new privileges 0"
assert_present "ClickHouse can still gain rights then" "$(rights_of clickhouse "$CLICKHOUSE")" "no new privileges 0"
assert_present "and Valkey is root" "$(rights_of valkey "$VALKEY")" "user 0,"

# In ClickHouse's default database: OneUptime's is made by its migrations.
psql_query "CREATE TABLE hardening_check AS SELECT 17125 AS written" >/dev/null
clickhouse_query "CREATE TABLE default.HardeningCheck (written Int32) ENGINE = MergeTree ORDER BY written" >/dev/null
clickhouse_query "INSERT INTO default.HardeningCheck VALUES (17125)" >/dev/null
assert_eq "PostgreSQL holds a row" "17125" "$(psql_query "SELECT written FROM hardening_check")"
assert_eq "ClickHouse holds a row" "17125" "$(clickhouse_query "SELECT written FROM default.HardeningCheck")"

helm upgrade "$RELEASE" "$HELM_CHART_DIR" "${HELM_ARGS[@]}" >/dev/null
datastores_ready "after the upgrade"

# CHOWN, DAC_OVERRIDE, FOWNER, FSETID, KILL, SETGID and SETUID: what the images
# take to give the volume to the database's user and to become that user.
assert_eq "PostgreSQL runs as its own user, with nothing but what its start takes" \
    "user 999, capabilities 00000000000000fb, no new privileges 1" "$(rights_of postgresql "$POSTGRES")"
assert_eq "ClickHouse does too" \
    "user 101, capabilities 00000000000000fb, no new privileges 1" "$(rights_of clickhouse "$CLICKHOUSE")"
assert_eq "Valkey runs as its own user, with nothing" \
    "user 999, capabilities 0000000000000000, no new privileges 1" "$(rights_of valkey "$VALKEY")"

assert_eq "PostgreSQL still holds the row" "17125" "$(psql_query "SELECT written FROM hardening_check")"
assert_eq "ClickHouse still holds the row" "17125" "$(clickhouse_query "SELECT written FROM default.HardeningCheck")"
psql_query "INSERT INTO hardening_check VALUES (19)" >/dev/null
clickhouse_query "INSERT INTO default.HardeningCheck VALUES (19)" >/dev/null
assert_eq "PostgreSQL takes another" "17144" "$(psql_query "SELECT sum(written) FROM hardening_check")"
assert_eq "ClickHouse takes another" "17144" "$(clickhouse_query "SELECT sum(written) FROM default.HardeningCheck")"
# shellcheck disable=SC2016
assert_eq "Valkey answers, with the chart's password" "PONG" \
    "$(in_namespace exec "$VALKEY" -- sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli ping' 2>&1 || true)"

assert_eq "none of them holds a token for the Kubernetes API" "" \
    "$(in_namespace get pods -o jsonpath='{range .items[*]}{.metadata.name}{" "}{range .spec.volumes[*]}{.projected.sources[*].serviceAccountToken.path}{end}{"\n"}{end}' | awk 'NF > 1')"

# ---------------------------------------------------------------------------
echo
echo "=== 3. the same install, in a namespace that enforces restricted ==="
# ---------------------------------------------------------------------------

kubectl label namespace "$NAMESPACE" --overwrite pod-security.kubernetes.io/enforce=restricted >/dev/null
helm upgrade "$RELEASE" "$HELM_CHART_DIR" "${HELM_ARGS[@]}" --set platform.preset=restricted >/dev/null
datastores_ready "under platform.preset: restricted"

assert_eq "PostgreSQL runs as its own user, with nothing" \
    "user 999, capabilities 0000000000000000, no new privileges 1" "$(rights_of postgresql "$POSTGRES")"
assert_eq "ClickHouse does too, with nothing" \
    "user 101, capabilities 0000000000000000, no new privileges 1" "$(rights_of clickhouse "$CLICKHOUSE")"
assert_eq "PostgreSQL holds both rows" "17144" "$(psql_query "SELECT sum(written) FROM hardening_check")"
assert_eq "ClickHouse holds both rows" "17144" "$(clickhouse_query "SELECT sum(written) FROM default.HardeningCheck")"

harness_report
