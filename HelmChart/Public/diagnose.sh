#!/usr/bin/env bash
#
# OneUptime Self-Hosted Performance Diagnostic
#
# Read-only script that inspects an OneUptime deployment on Kubernetes,
# flags performance issues, and prints a ranked summary of action steps.
#
# It also prints what OneUptime says is wrong with itself - the same checks
# as `npm run doctor` on Docker Compose and the "What needs attention" card
# of Admin > OneUptime Health - asked from inside the app pod, and checks
# the address people open (host in your Helm values): that it resolves,
# reaches this OneUptime and presents a valid certificate, from inside the
# cluster and from this computer (with curl).
#
# Usage:
#   ./diagnose.sh                                # auto-detect namespace
#   ./diagnose.sh -n my-namespace                # specify namespace
#   ./diagnose.sh -n my-namespace -r my-release  # specify helm release name
#   ./diagnose.sh --no-color                     # disable color output
#   ./diagnose.sh --output report.txt            # custom report file
#
# Requirements: kubectl with access to the cluster. jq and curl are optional.
# The script only runs read queries; it does not modify cluster state.

set -u
set -o pipefail

# ---------------------------------------------------------------------------
# Config / flags
# ---------------------------------------------------------------------------

NAMESPACE=""
RELEASE=""
USE_COLOR=1
REPORT_FILE=""
LOG_LOOKBACK_LINES=500

usage() {
  sed -n '2,23p' "$0"
  exit 0
}

while [ $# -gt 0 ]; do
  case "$1" in
    -n|--namespace) NAMESPACE="$2"; shift 2 ;;
    -r|--release)   RELEASE="$2"; shift 2 ;;
    --output)       REPORT_FILE="$2"; shift 2 ;;
    --no-color)     USE_COLOR=0; shift ;;
    -h|--help)      usage ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done

if [ ! -t 1 ]; then
  USE_COLOR=0
fi

if [ "$USE_COLOR" = "1" ]; then
  C_RED=$'\033[31m';    C_YEL=$'\033[33m'; C_GRN=$'\033[32m'
  C_BLU=$'\033[34m';    C_DIM=$'\033[2m';  C_BOLD=$'\033[1m'
  C_RST=$'\033[0m'
else
  C_RED=""; C_YEL=""; C_GRN=""; C_BLU=""; C_DIM=""; C_BOLD=""; C_RST=""
fi

TS=$(date -u +"%Y-%m-%dT%H:%M:%SZ")
TS_FILE=$(date -u +"%Y%m%d-%H%M%S")
if [ -z "$REPORT_FILE" ]; then
  REPORT_FILE="oneuptime-diagnostic-${TS_FILE}.txt"
fi

# Findings storage. Each entry: "SEVERITY|COMPONENT|MESSAGE|ACTION"
# Bash 3.2 compatible (no associative arrays).
FINDINGS=()

add_finding() {
  # $1=severity (CRIT|WARN|INFO|OK)  $2=component  $3=message  $4=action
  FINDINGS+=("$1|$2|$3|$4")
}

# ---------------------------------------------------------------------------
# Output helpers
# ---------------------------------------------------------------------------

section()   { echo; echo "${C_BOLD}${C_BLU}== $* ==${C_RST}"; }
step()      { printf "%s\n" "$*"; }
ok()        { printf "  ${C_GRN}OK${C_RST}    %s\n" "$*"; }
warn()      { printf "  ${C_YEL}WARN${C_RST}  %s\n" "$*"; }
crit()      { printf "  ${C_RED}CRIT${C_RST}  %s\n" "$*"; }
info()      { printf "  ${C_DIM}info${C_RST}  %s\n" "$*"; }
note()      { printf "  ${C_DIM}%s${C_RST}\n" "$*"; }

# Capture all output to report file too. Use tee via process substitution.
exec > >(tee "$REPORT_FILE") 2>&1

trap 'echo; echo "Report saved to: $REPORT_FILE"' EXIT

# ---------------------------------------------------------------------------
# kubectl helpers
# ---------------------------------------------------------------------------

require_kubectl() {
  if ! command -v kubectl >/dev/null 2>&1; then
    echo "ERROR: kubectl not found on PATH" >&2
    exit 1
  fi
  if ! kubectl version --client=true --output=json >/dev/null 2>&1 && \
     ! kubectl version --client >/dev/null 2>&1; then
    echo "ERROR: kubectl is not working" >&2
    exit 1
  fi
}

kc() { kubectl -n "$NAMESPACE" "$@"; }

# Run a command inside a pod, suppress stderr unless it failed.
kc_exec() {
  local pod="$1"; shift
  local container_flag=()
  if [ -n "${EXEC_CONTAINER:-}" ]; then
    container_flag=(-c "$EXEC_CONTAINER")
  fi
  kubectl -n "$NAMESPACE" exec "$pod" "${container_flag[@]}" -- "$@" 2>/dev/null
}

# Return the first ready pod matching a label selector, or empty.
first_ready_pod() {
  local selector="$1"
  kc get pod -l "$selector" \
    -o jsonpath='{range .items[?(@.status.phase=="Running")]}{.metadata.name}{"\n"}{end}' \
    2>/dev/null | head -n1
}

# Get a secret value (b64 decoded) safely.
secret_value() {
  local name="$1" key="$2"
  kc get secret "$name" -o jsonpath="{.data.$key}" 2>/dev/null | base64 -d 2>/dev/null
}

# ---------------------------------------------------------------------------
# Discovery
# ---------------------------------------------------------------------------

discover() {
  section "Discovery"
  require_kubectl

  local ctx
  ctx=$(kubectl config current-context 2>/dev/null || echo "unknown")
  step "kube context : $ctx"
  step "started at   : $TS"

  if [ -z "$NAMESPACE" ]; then
    NAMESPACE=$(kubectl get pods -A -l appname=oneuptime \
      -o jsonpath='{.items[0].metadata.namespace}' 2>/dev/null)
    if [ -z "$NAMESPACE" ]; then
      echo "ERROR: could not auto-detect OneUptime namespace." >&2
      echo "Pass --namespace <name>." >&2
      exit 1
    fi
  fi
  step "namespace    : $NAMESPACE"

  if [ -z "$RELEASE" ]; then
    # Release name is the prefix of "<release>-app" pod's `app` label.
    local app_label
    app_label=$(kc get pod -l "appname=oneuptime" \
      -o jsonpath='{range .items[*]}{.metadata.labels.app}{"\n"}{end}' 2>/dev/null \
      | grep -E -- '-app$' | head -n1)
    if [ -n "$app_label" ]; then
      RELEASE="${app_label%-app}"
    fi
    if [ -z "$RELEASE" ]; then
      # Fall back to common name.
      RELEASE="oneuptime"
    fi
  fi
  step "release      : $RELEASE"
  step "report file  : $REPORT_FILE"
}

# ---------------------------------------------------------------------------
# 1. Pod health
# ---------------------------------------------------------------------------

check_pod_health() {
  section "Pod health"
  local all_pods
  all_pods=$(kc get pods -l appname=oneuptime -o wide 2>/dev/null)
  if [ -z "$all_pods" ]; then
    crit "No OneUptime pods found in namespace $NAMESPACE."
    add_finding "CRIT" "cluster" \
      "No pods found with label appname=oneuptime in namespace $NAMESPACE" \
      "Verify the helm release is installed: helm -n $NAMESPACE list"
    return
  fi
  echo "$all_pods" | sed 's/^/    /'

  # Pending pods.
  local pending
  pending=$(kc get pods -l appname=oneuptime \
    --field-selector=status.phase=Pending \
    -o jsonpath='{range .items[*]}{.metadata.name}{" "}{end}' 2>/dev/null)
  if [ -n "$pending" ]; then
    crit "Pods stuck Pending: $pending"
    add_finding "CRIT" "scheduler" \
      "Pods are Pending and not scheduled: $pending" \
      "Run 'kubectl -n $NAMESPACE describe pod <name>' for each; common causes are insufficient CPU/memory in the cluster or PVCs that cannot bind. Add nodes or relax resource requests in values.yaml."
  fi

  # CrashLoopBackOff / Error.
  local bad
  bad=$(kc get pods -l appname=oneuptime \
    -o jsonpath='{range .items[*]}{.metadata.name}={.status.containerStatuses[*].state.waiting.reason}{"\n"}{end}' \
    2>/dev/null | grep -E "CrashLoopBackOff|Error|ImagePullBackOff|CreateContainerConfigError" || true)
  if [ -n "$bad" ]; then
    crit "Pods in error state:"
    echo "$bad" | sed 's/^/      /'
    add_finding "CRIT" "pods" \
      "Pods in CrashLoopBackOff or error state" \
      "Run 'kubectl -n $NAMESPACE logs <pod> --previous' and 'kubectl -n $NAMESPACE describe pod <pod>'. CrashLoopBackOff typically means missing config/secret, failed migration, or a database the app cannot reach."
  fi

  # Restart counts and OOMKilled.
  local restarts_out
  restarts_out=$(kc get pods -l appname=oneuptime \
    -o jsonpath='{range .items[*]}{.metadata.name}{" "}{.status.containerStatuses[0].restartCount}{" "}{.status.containerStatuses[0].lastState.terminated.reason}{"\n"}{end}' \
    2>/dev/null)
  while IFS=' ' read -r pod restarts last_reason; do
    [ -z "$pod" ] && continue
    if [ "${restarts:-0}" -ge 5 ]; then
      warn "$pod restarted ${restarts} times (last: ${last_reason:-unknown})"
      if [ "${last_reason:-}" = "OOMKilled" ]; then
        add_finding "CRIT" "$pod" \
          "OOMKilled — container memory limit too low (restarted ${restarts}x)" \
          "Raise the container's memory limit in values.yaml for this component and run 'helm upgrade'. For clickhouse/postgresql/valkey, also raise the JVM/buffer-cache settings if applicable."
      else
        add_finding "WARN" "$pod" \
          "Restarted ${restarts} times (last reason: ${last_reason:-unknown})" \
          "Check 'kubectl -n $NAMESPACE logs $pod --previous' and 'kubectl -n $NAMESPACE describe pod $pod' for the termination cause."
      fi
    fi
  done <<< "$restarts_out"

  # Recent events that look bad.
  local events
  events=$(kc get events --sort-by=.lastTimestamp 2>/dev/null \
    | grep -E "Warning|Error|Failed|Evicted|FailedScheduling|OOM" \
    | tail -n 15 || true)
  if [ -n "$events" ]; then
    info "Recent warning/error events:"
    echo "$events" | sed 's/^/      /'
  fi
}

# What OneUptime logs, whatever LOG_LEVEL is but OFF, when ENCRYPTION_SECRET
# is not the key its database was encrypted with (#12874,
# Common/Server/Utils/EncryptionKeyCheck.ts). The app, every worker and the
# migrate Job then stop at start rather than write anything with the wrong
# key, so OneUptime's own checks cannot say it: the pods' logs do.
ENCRYPTION_SECRET_MISMATCH_LINE="ENCRYPTION_SECRET is not the key this database was encrypted with"

# The pods that are not running well - not ready, restarted, or failed (a
# Job's) - whose log, or whose log before their last restart, says so.
check_encryption_secret_logs() {
  local pods
  pods=$(kc get pods -l appname=oneuptime \
    -o jsonpath='{range .items[*]}{.metadata.name}{" "}{.status.phase}{" "}{.status.containerStatuses[0].ready}{" "}{.status.containerStatuses[0].restartCount}{"\n"}{end}' \
    2>/dev/null || true)

  local stopped=""
  local pod phase ready restarts logs
  while IFS=' ' read -r pod phase ready restarts; do
    [ -z "$pod" ] && continue
    if [ "$phase" = "Running" ] && [ "$ready" = "true" ] && [ "${restarts:-0}" = "0" ]; then
      continue
    fi
    # Read whole, then matched without a pipe: a pod that never restarted
    # has no --previous log, and pipefail would fail a grep that matched.
    logs=$({ kc logs "$pod" --all-containers=true --tail=200; kc logs "$pod" --all-containers=true --previous --tail=200; } 2>/dev/null || true)
    if [[ "$logs" == *"$ENCRYPTION_SECRET_MISMATCH_LINE"* ]]; then
      stopped="${stopped:+$stopped, }$pod"
    fi
  done <<< "$pods"

  if [ -n "$stopped" ]; then
    crit "ENCRYPTION_SECRET is not the key this database was encrypted with: $stopped"
    add_finding "CRIT" "encryption-secret" \
      "ENCRYPTION_SECRET is not the key this database was encrypted with, so these pods stopped at start: $stopped. Stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match." \
      "Set ENCRYPTION_SECRET back to the value it had when the data was written: the chart's encryptionSecret, the encryption-secret key of the ${RELEASE}-secrets Secret, or your secret store (externalSecrets.encryptionSecret). Then run helm upgrade. https://oneuptime.com/docs/self-hosted/secrets#when-encryption_secret-does-not-match-the-database"
  fi
}

# ---------------------------------------------------------------------------
# 2. Resource usage (CPU/memory)
# ---------------------------------------------------------------------------

check_resources() {
  section "Resource usage"

  local top_out
  top_out=$(kc top pods -l appname=oneuptime --no-headers 2>&1)
  if echo "$top_out" | grep -qiE "metrics.*not available|metrics-server|error"; then
    warn "kubectl top is unavailable (metrics-server not installed?)"
    add_finding "WARN" "cluster" \
      "metrics-server not available — cannot measure pod CPU/memory" \
      "Install metrics-server: kubectl apply -f https://github.com/kubernetes-sigs/metrics-server/releases/latest/download/components.yaml"
    return
  fi
  echo "$top_out" | sed 's/^/    /'

  # Compare usage vs limits for each pod (first container only).
  while IFS= read -r line; do
    [ -z "$line" ] && continue
    local pod cpu mem
    pod=$(echo "$line" | awk '{print $1}')
    cpu=$(echo "$line" | awk '{print $2}')
    mem=$(echo "$line" | awk '{print $3}')

    local cpu_m mem_mi
    cpu_m=$(parse_cpu "$cpu")
    mem_mi=$(parse_mem "$mem")

    local cpu_limit_raw mem_limit_raw cpu_limit mem_limit
    cpu_limit_raw=$(kc get pod "$pod" -o jsonpath='{.spec.containers[0].resources.limits.cpu}' 2>/dev/null)
    mem_limit_raw=$(kc get pod "$pod" -o jsonpath='{.spec.containers[0].resources.limits.memory}' 2>/dev/null)
    cpu_limit=$([ -n "$cpu_limit_raw" ] && parse_cpu "$cpu_limit_raw" || echo "")
    mem_limit=$([ -n "$mem_limit_raw" ] && parse_mem "$mem_limit_raw" || echo "")

    if [ -n "$cpu_limit" ] && [ "$cpu_limit" -gt 0 ] 2>/dev/null; then
      local cpu_pct=$(( cpu_m * 100 / cpu_limit ))
      if [ "$cpu_pct" -ge 90 ]; then
        warn "$pod CPU at ${cpu_pct}% of limit"
        add_finding "WARN" "$pod" \
          "CPU usage at ${cpu_pct}% of configured limit — likely throttling" \
          "Raise the CPU limit for this component in values.yaml, or scale horizontally by increasing replicaCount / enabling HPA."
      fi
    fi
    if [ -n "$mem_limit" ] && [ "$mem_limit" -gt 0 ] 2>/dev/null; then
      local mem_pct=$(( mem_mi * 100 / mem_limit ))
      if [ "$mem_pct" -ge 90 ]; then
        crit "$pod memory at ${mem_pct}% of limit — OOM risk"
        add_finding "CRIT" "$pod" \
          "Memory at ${mem_pct}% of configured limit — imminent OOMKill risk" \
          "Raise the memory limit for this component in values.yaml and run 'helm upgrade'."
      elif [ "$mem_pct" -ge 75 ]; then
        warn "$pod memory at ${mem_pct}% of limit"
        add_finding "WARN" "$pod" \
          "Memory at ${mem_pct}% of configured limit" \
          "Consider raising the memory limit before it becomes critical."
      fi
    fi
  done <<< "$top_out"

  # Node pressure.
  local nodes
  nodes=$(kubectl top nodes --no-headers 2>/dev/null || true)
  if [ -n "$nodes" ]; then
    info "Node resource usage:"
    echo "$nodes" | sed 's/^/      /'
    while IFS= read -r nline; do
      [ -z "$nline" ] && continue
      local cpu_pct mem_pct
      cpu_pct=$(echo "$nline" | awk '{print $3}' | tr -d '%')
      mem_pct=$(echo "$nline" | awk '{print $5}' | tr -d '%')
      local name
      name=$(echo "$nline" | awk '{print $1}')
      if [ -n "$cpu_pct" ] && [ "$cpu_pct" -ge 85 ] 2>/dev/null; then
        add_finding "WARN" "node/$name" \
          "Node CPU at ${cpu_pct}%" \
          "Add nodes to the cluster or reduce request counts on heavy workloads (e.g., scale down probe replicas)."
      fi
      if [ -n "$mem_pct" ] && [ "$mem_pct" -ge 85 ] 2>/dev/null; then
        add_finding "WARN" "node/$name" \
          "Node memory at ${mem_pct}%" \
          "Add nodes or move heavy workloads (clickhouse, postgresql) to a dedicated node pool."
      fi
    done <<< "$nodes"
  fi
}

# Convert CPU string (e.g. "250m", "1") to millicores.
parse_cpu() {
  local s="$1"
  case "$s" in
    *m) echo "${s%m}" ;;
    *)  echo $(( ${s%.*} * 1000 )) ;;
  esac
}

# Convert memory string (e.g. "128Mi", "1Gi") to Mi.
parse_mem() {
  local s="$1"
  case "$s" in
    *Gi) echo $(( ${s%Gi} * 1024 )) ;;
    *Mi) echo "${s%Mi}" ;;
    *G)  echo $(( ${s%G} * 1024 )) ;;
    *M)  echo "${s%M}" ;;
    *Ki) echo $(( ${s%Ki} / 1024 )) ;;
    *)   echo "0" ;;
  esac
}

# ---------------------------------------------------------------------------
# 3. PostgreSQL
# ---------------------------------------------------------------------------

check_postgres() {
  section "PostgreSQL"
  local pod secret="${RELEASE}-postgresql" secret_key="postgres-password"
  pod=$(first_ready_pod "app=${RELEASE}-postgresql")
  if [ -z "$pod" ]; then
    # CloudNativePG (postgresOperator.cnpg): its primary, which carries no
    # app= label, and the superuser Secret the chart makes for the cluster.
    pod=$(first_ready_pod "cnpg.io/cluster=${RELEASE}-postgresql-cnpg,cnpg.io/instanceRole=primary")
    if [ -z "$pod" ]; then
      pod=$(first_ready_pod "cnpg.io/cluster=${RELEASE}-postgresql-cnpg,role=primary")
    fi
    secret="${RELEASE}-postgresql-cnpg-superuser"
    secret_key="password"
  fi
  if [ -z "$pod" ]; then
    info "No in-cluster PostgreSQL found (external Postgres?). Skipping."
    add_finding "INFO" "postgresql" \
      "No in-cluster PostgreSQL detected" \
      "If using externalPostgres, check the managed DB's monitoring console for slow queries, CPU, and connection saturation."
    return
  fi
  step "pod: $pod"

  local pw db user
  pw=$(secret_value "$secret" "$secret_key")
  db="oneuptimedb"
  user="postgres"
  if [ -z "$pw" ]; then
    warn "Could not read postgres password from secret ${secret}"
    add_finding "WARN" "postgresql" \
      "Could not read postgres password — DB checks skipped" \
      "Verify secret '${secret}' exists and your kubeconfig can read it."
    return
  fi

  local psql_cmd="PGPASSWORD=$pw psql -U $user -d $db -tA"

  # Connection count vs max.
  local conn_used conn_max
  conn_used=$(kc_exec "$pod" sh -c "$psql_cmd -c 'SELECT count(*) FROM pg_stat_activity;'" | tr -d ' \r')
  conn_max=$(kc_exec "$pod" sh -c "$psql_cmd -c 'SHOW max_connections;'" | tr -d ' \r')
  if [ -n "$conn_used" ] && [ -n "$conn_max" ]; then
    local pct=$(( conn_used * 100 / conn_max ))
    step "connections: ${conn_used}/${conn_max} (${pct}%)"
    if [ "$pct" -ge 90 ]; then
      crit "Postgres connection pool near exhaustion: ${conn_used}/${conn_max}"
      add_finding "CRIT" "postgresql" \
        "Connection pool at ${pct}% (${conn_used}/${conn_max})" \
        "Raise max_connections in values.yaml — edit the postgresql.primary.configuration block (StatefulSet) or postgresOperator.cnpg.parameters.max_connections (CloudNativePG operator). Or check app/worker for connection leaks. Also confirm pgbouncer is in front if you have many app replicas."
    elif [ "$pct" -ge 70 ]; then
      warn "Postgres connections at ${pct}%"
      add_finding "WARN" "postgresql" \
        "Connection pool at ${pct}% (${conn_used}/${conn_max})" \
        "Monitor; if it climbs further, bump max_connections or add pgbouncer."
    fi
  fi

  # Long-running queries.
  local long_queries
  long_queries=$(kc_exec "$pod" sh -c "$psql_cmd -c \"SELECT pid, EXTRACT(EPOCH FROM (now()-query_start))::int AS secs, state, left(query, 200) FROM pg_stat_activity WHERE state != 'idle' AND query_start IS NOT NULL ORDER BY secs DESC LIMIT 5;\"")
  if [ -n "$long_queries" ]; then
    info "Top in-flight queries (pid | seconds | state | query):"
    echo "$long_queries" | sed 's/^/      /'
    local worst
    worst=$(echo "$long_queries" | head -n1 | awk -F'|' '{print $2}' | tr -d ' ')
    if [ -n "$worst" ] && [ "$worst" -ge 60 ] 2>/dev/null; then
      warn "Longest active query has been running ${worst}s"
      add_finding "WARN" "postgresql" \
        "A query has been running for ${worst}s" \
        "Inspect with: kubectl -n $NAMESPACE exec $pod -- psql -U $user -d $db -c \"SELECT * FROM pg_stat_activity WHERE state != 'idle' ORDER BY query_start;\". Add an index, kill the query, or tune the offending app code path."
    fi
  fi

  # Dead tuples (autovacuum keeping up?).
  local bloat
  bloat=$(kc_exec "$pod" sh -c "$psql_cmd -c \"SELECT relname, n_live_tup, n_dead_tup, last_autovacuum FROM pg_stat_user_tables WHERE n_dead_tup > 50000 ORDER BY n_dead_tup DESC LIMIT 5;\"")
  if [ -n "$bloat" ]; then
    warn "Tables with high dead-tuple counts (autovacuum may be falling behind):"
    echo "$bloat" | sed 's/^/      /'
    add_finding "WARN" "postgresql" \
      "Tables have >50k dead tuples — autovacuum may not be keeping up" \
      "Run 'VACUUM (VERBOSE, ANALYZE) <table>' on the worst offenders. Long-term: tune autovacuum (autovacuum_vacuum_scale_factor=0.05, autovacuum_naptime=15s) in values.yaml."
  fi

  # Database size.
  local dbsize
  dbsize=$(kc_exec "$pod" sh -c "$psql_cmd -c \"SELECT pg_size_pretty(pg_database_size('$db'));\"" | tr -d ' \r')
  step "database size: $dbsize"

  # Cache hit ratio.
  local cache_hit
  cache_hit=$(kc_exec "$pod" sh -c "$psql_cmd -c \"SELECT round(100.0 * sum(blks_hit) / nullif(sum(blks_hit) + sum(blks_read), 0), 2) FROM pg_stat_database;\"" | tr -d ' \r')
  if [ -n "$cache_hit" ]; then
    step "cache hit ratio: ${cache_hit}%"
    # Compare as integer percentage.
    local hit_int=${cache_hit%.*}
    if [ -n "$hit_int" ] && [ "$hit_int" -lt 95 ] 2>/dev/null; then
      warn "Postgres cache hit ratio ${cache_hit}% is low (target >99%)"
      add_finding "WARN" "postgresql" \
        "Cache hit ratio ${cache_hit}% — shared_buffers likely too small for working set" \
        "Raise shared_buffers (rule of thumb: 25% of pod memory) in values.yaml — edit the postgresql.primary.configuration block (StatefulSet) or postgresOperator.cnpg.parameters.shared_buffers (CloudNativePG operator). Also bump effective_cache_size to ~50%."
    fi
  fi
}

# ---------------------------------------------------------------------------
# 4. Clickhouse
# ---------------------------------------------------------------------------

check_clickhouse() {
  section "Clickhouse"
  local pod
  pod=$(first_ready_pod "app=${RELEASE}-clickhouse")
  if [ -z "$pod" ]; then
    # Also try app.kubernetes.io/name=clickhouse.
    pod=$(first_ready_pod "app.kubernetes.io/name=clickhouse")
  fi
  if [ -z "$pod" ]; then
    info "No in-cluster Clickhouse found (external Clickhouse?). Skipping."
    add_finding "INFO" "clickhouse" \
      "No in-cluster Clickhouse detected" \
      "If using externalClickhouse, check its query_log and disk usage directly."
    return
  fi
  step "pod: $pod"

  local pw user db
  pw=$(secret_value "${RELEASE}-clickhouse" "admin-password")
  user="oneuptime"
  db="default"
  local ch_args=(--user "$user" --database "$db")
  if [ -n "$pw" ]; then
    ch_args+=(--password "$pw")
  fi

  # In-flight queries.
  local procs
  procs=$(kc_exec "$pod" clickhouse-client "${ch_args[@]}" \
    --query "SELECT round(elapsed,1) AS secs, formatReadableSize(memory_usage) AS mem, left(query, 160) FROM system.processes ORDER BY elapsed DESC LIMIT 5 FORMAT TabSeparated")
  if [ -n "$procs" ]; then
    info "Top in-flight Clickhouse queries (secs | memory | query):"
    echo "$procs" | sed 's/^/      /'
    local worst
    worst=$(echo "$procs" | head -n1 | awk '{print $1}')
    # ${worst%.*} strips decimals.
    if [ -n "$worst" ] && [ "${worst%.*}" -ge 30 ] 2>/dev/null; then
      warn "Clickhouse has a query running for ${worst}s"
      add_finding "WARN" "clickhouse" \
        "A Clickhouse query has been running ${worst}s" \
        "Check system.query_log for the pattern. Common fixes: add a PRIMARY KEY column to the WHERE clause, lower the dashboard time range, or shorten retention so tables stay smaller."
    fi
  fi

  # Disk usage.
  local df_out
  df_out=$(kc_exec "$pod" df -h /var/lib/clickhouse 2>/dev/null | tail -n1)
  if [ -n "$df_out" ]; then
    local used_pct=$(echo "$df_out" | awk '{print $5}' | tr -d '%')
    step "disk: $df_out"
    if [ -n "$used_pct" ] && [ "$used_pct" -ge 85 ] 2>/dev/null; then
      crit "Clickhouse disk at ${used_pct}% full"
      add_finding "CRIT" "clickhouse" \
        "Clickhouse data disk at ${used_pct}% full" \
        "Resize the PVC (clickhouse.persistence.size in values.yaml), or shorten retention. Telemetry retention per project is set in the OneUptime UI under Project Settings → Telemetry."
    elif [ -n "$used_pct" ] && [ "$used_pct" -ge 70 ] 2>/dev/null; then
      warn "Clickhouse disk at ${used_pct}%"
      add_finding "WARN" "clickhouse" \
        "Clickhouse data disk at ${used_pct}% full" \
        "Plan to expand the PVC or reduce retention soon."
    fi
  fi

  # Top tables by size.
  local tables
  tables=$(kc_exec "$pod" clickhouse-client "${ch_args[@]}" \
    --query "SELECT table, formatReadableSize(sum(bytes_on_disk)) AS size, sum(rows) AS rows FROM system.parts WHERE active GROUP BY table ORDER BY sum(bytes_on_disk) DESC LIMIT 10 FORMAT PrettyCompactNoEscapes")
  if [ -n "$tables" ]; then
    info "Top Clickhouse tables by size:"
    echo "$tables" | sed 's/^/      /'
  fi

  # Slow queries from query_log.
  local slow
  slow=$(kc_exec "$pod" clickhouse-client "${ch_args[@]}" \
    --query "SELECT round(query_duration_ms/1000,1) AS secs, formatReadableSize(memory_usage) AS mem, read_rows, left(query, 160) FROM system.query_log WHERE event_time > now()-3600 AND type='QueryFinish' AND query_duration_ms > 5000 ORDER BY query_duration_ms DESC LIMIT 5 FORMAT TabSeparated")
  if [ -n "$slow" ]; then
    warn "Slow Clickhouse queries in the last hour (>5s):"
    echo "$slow" | sed 's/^/      /'
    add_finding "WARN" "clickhouse" \
      "Slow Clickhouse queries (>5s) observed in the last hour" \
      "Open Clickhouse system.query_log for full context. Often caused by dashboards with wide time ranges or missing index columns. Consider lowering default dashboard ranges and tuning Clickhouse merge_tree settings."
  fi

  # Merge backlog.
  local merges
  merges=$(kc_exec "$pod" clickhouse-client "${ch_args[@]}" \
    --query "SELECT count() FROM system.merges" | tr -d ' \r')
  if [ -n "$merges" ] && [ "$merges" -ge 10 ] 2>/dev/null; then
    warn "Clickhouse merge backlog: $merges in-flight merges"
    add_finding "WARN" "clickhouse" \
      "Clickhouse has $merges merges in flight — ingest may be outrunning compaction" \
      "Check insert volume; consider batching inserts (larger batches via OTel Collector) or raising background_pool_size."
  fi
}

# ---------------------------------------------------------------------------
# 5. Valkey (cache and queues)
# ---------------------------------------------------------------------------

check_valkey() {
  section "Valkey (cache and queues)"
  local pod

  # Detect split Queue Valkey (VALKEY_QUEUE_HOST / VALKEY_QUEUE_SENTINELS or
  # legacy REDIS_QUEUE_*) from the running app or worker pod so operators know
  # when BullMQ queues live on a dedicated Valkey separate from the primary cache.
  local queue_env_pod queue_valkey_host queue_valkey_port queue_valkey_sentinels
  queue_env_pod=$(first_ready_pod "app=${RELEASE}-app")
  if [ -z "$queue_env_pod" ]; then
    queue_env_pod=$(first_ready_pod "app=${RELEASE}-worker")
  fi
  if [ -n "$queue_env_pod" ]; then
    queue_valkey_host=$(kc_exec "$queue_env_pod" printenv VALKEY_QUEUE_HOST 2>/dev/null | tr -d '\r')
    [ -z "$queue_valkey_host" ] && queue_valkey_host=$(kc_exec "$queue_env_pod" printenv REDIS_QUEUE_HOST 2>/dev/null | tr -d '\r')
    queue_valkey_port=$(kc_exec "$queue_env_pod" printenv VALKEY_QUEUE_PORT 2>/dev/null | tr -d '\r')
    [ -z "$queue_valkey_port" ] && queue_valkey_port=$(kc_exec "$queue_env_pod" printenv REDIS_QUEUE_PORT 2>/dev/null | tr -d '\r')
    queue_valkey_sentinels=$(kc_exec "$queue_env_pod" printenv VALKEY_QUEUE_SENTINELS 2>/dev/null | tr -d '\r')
    [ -z "$queue_valkey_sentinels" ] && queue_valkey_sentinels=$(kc_exec "$queue_env_pod" printenv REDIS_QUEUE_SENTINELS 2>/dev/null | tr -d '\r')
  fi
  local has_split_queue_valkey=false
  if [ -n "$queue_valkey_sentinels" ]; then
    has_split_queue_valkey=true
    info "Split Queue Valkey configured via Sentinel (VALKEY_QUEUE_SENTINELS=$queue_valkey_sentinels) — BullMQ queues run separately from the primary cache."
  elif [ -n "$queue_valkey_host" ]; then
    has_split_queue_valkey=true
    info "Split Queue Valkey configured (VALKEY_QUEUE_HOST=${queue_valkey_host}${queue_valkey_port:+:$queue_valkey_port}) — BullMQ queues run separately from the primary cache."
  fi

  # Everything here is name-probed rather than assumed, because this script is
  # routinely run against a release older than itself. The workload was called
  # <release>-redis, holding a <release>-redis secret keyed redis-password and
  # running the redis image, until 13.0.0.
  pod=$(first_ready_pod "app=${RELEASE}-valkey")
  if [ -z "$pod" ]; then
    pod=$(first_ready_pod "app=${RELEASE}-redis")
  fi
  if [ -z "$pod" ]; then
    info "No in-cluster cache found (external Valkey/Redis?). Skipping."
    add_finding "INFO" "valkey" \
      "No in-cluster cache detected" \
      "If using externalValkey (or the deprecated externalRedis), check its INFO memory and stats from the managed console."
    return
  fi
  step "pod: $pod"

  # The valkey image ships a redis-cli symlink, but not the reverse.
  local cli="valkey-cli"
  if ! kc_exec "$pod" "$cli" --version >/dev/null 2>&1; then
    cli="redis-cli"
  fi

  local pw
  pw=$(secret_value "${RELEASE}-valkey" "valkey-password")
  if [ -z "$pw" ]; then
    pw=$(secret_value "${RELEASE}-redis" "redis-password")
  fi
  local auth_arg=()
  if [ -n "$pw" ]; then
    auth_arg=(-a "$pw" --no-auth-warning)
  fi

  local info_mem info_stats
  info_mem=$(kc_exec "$pod" "$cli" "${auth_arg[@]}" INFO memory 2>/dev/null)
  info_stats=$(kc_exec "$pod" "$cli" "${auth_arg[@]}" INFO stats 2>/dev/null)

  if [ -z "$info_mem" ]; then
    warn "Could not query the cache (auth failed or pod not ready)"
    return
  fi

  local used_human used_bytes max_bytes evicted
  used_human=$(echo "$info_mem" | grep -E "^used_memory_human:" | tr -d '\r' | cut -d: -f2)
  used_bytes=$(echo "$info_mem" | grep -E "^used_memory:" | tr -d '\r' | cut -d: -f2)
  max_bytes=$(echo "$info_mem" | grep -E "^maxmemory:" | tr -d '\r' | cut -d: -f2)
  evicted=$(echo "$info_stats" | grep -E "^evicted_keys:" | tr -d '\r' | cut -d: -f2)

  step "memory used: $used_human  evicted_keys: ${evicted:-0}"

  if [ -n "$max_bytes" ] && [ "$max_bytes" -gt 0 ] 2>/dev/null; then
    local pct=$(( used_bytes * 100 / max_bytes ))
    step "memory pct : ${pct}% of maxmemory"
    if [ "$pct" -ge 85 ]; then
      warn "Valkey memory at ${pct}% of maxmemory"
      add_finding "WARN" "valkey" \
        "Valkey memory at ${pct}% of maxmemory" \
        "Raise valkey.master.resources.limits.memory and maxmemory in values.yaml."
    fi
  fi
  if [ -n "$evicted" ] && [ "$evicted" -gt 0 ] 2>/dev/null; then
    crit "Valkey has evicted ${evicted} keys — cache or queue data is being lost"
    add_finding "CRIT" "valkey" \
      "Valkey has evicted ${evicted} keys" \
      "Increase Valkey memory immediately (values.yaml: valkey.master.resources.limits.memory). If used as a queue (BullMQ), eviction loses jobs — switch maxmemory-policy to 'noeviction' so the app fails fast instead, then size up."
  fi

  # Queue backlog (BullMQ uses bull:* keys). When split Queue Valkey is enabled,
  # BullMQ keys live on the dedicated queue instance rather than the primary cache.
  if [ "$has_split_queue_valkey" = "true" ]; then
    local qpod
    qpod=$(first_ready_pod "app=${RELEASE}-valkey-queue")
    if [ -n "$qpod" ]; then
      step "queue valkey pod: $qpod"
      local qpw qauth_arg=()
      qpw=$(secret_value "${RELEASE}-valkey-queue" "valkey-password")
      [ -n "$qpw" ] && qauth_arg=(-a "$qpw" --no-auth-warning)
      local q_keys
      q_keys=$(kc_exec "$qpod" "$cli" "${qauth_arg[@]}" --scan --pattern "bull:*:wait" 2>/dev/null | head -n 10)
      if [ -n "$q_keys" ]; then
        info "BullMQ wait queues on dedicated Queue Valkey ($qpod):"
        while IFS= read -r k; do
          [ -z "$k" ] && continue
          local depth
          depth=$(kc_exec "$qpod" "$cli" "${qauth_arg[@]}" LLEN "$k" 2>/dev/null | tr -d ' \r')
          echo "      $k -> $depth"
          if [ -n "$depth" ] && [ "$depth" -ge 1000 ] 2>/dev/null; then
            add_finding "WARN" "worker" \
              "Queue $k has $depth jobs waiting" \
              "Scale up the worker deployment (replicaCount in values.yaml) or check worker logs for stuck/failed jobs."
          fi
        done <<< "$q_keys"
      fi
    else
      info "Skipping primary-cache bull:* scan because BullMQ uses the dedicated external Queue Valkey (${queue_valkey_sentinels:-$queue_valkey_host}); check its memory and queue depths there."
    fi
    return
  fi

  local queue_keys
  queue_keys=$(kc_exec "$pod" "$cli" "${auth_arg[@]}" --scan --pattern "bull:*:wait" 2>/dev/null | head -n 10)
  if [ -n "$queue_keys" ]; then
    info "BullMQ wait queues found (showing depth):"
    while IFS= read -r k; do
      [ -z "$k" ] && continue
      local depth
      depth=$(kc_exec "$pod" "$cli" "${auth_arg[@]}" LLEN "$k" 2>/dev/null | tr -d ' \r')
      echo "      $k -> $depth"
      if [ -n "$depth" ] && [ "$depth" -ge 1000 ] 2>/dev/null; then
        add_finding "WARN" "worker" \
          "Queue $k has $depth jobs waiting" \
          "Scale up the worker deployment (replicaCount in values.yaml) or check worker logs for stuck/failed jobs."
      fi
    done <<< "$queue_keys"
  fi
}

# ---------------------------------------------------------------------------
# 6. Storage / PVCs
# ---------------------------------------------------------------------------

check_storage() {
  section "Storage / PVCs"
  local pvcs
  pvcs=$(kc get pvc 2>/dev/null)
  if [ -z "$pvcs" ]; then
    info "No PVCs in namespace."
    return
  fi
  echo "$pvcs" | sed 's/^/    /'

  # PVC fullness — only meaningful for pods we can exec into. Each entry:
  # component|label selector|data path|the setting that sizes the volume.
  # The chart mounts Postgres' data at /var/lib/postgresql/data (this looked
  # at Bitnami's old /bitnami/postgresql, found nothing, and skipped it), and
  # its ClickHouse pods carry app.kubernetes.io labels, not app=.
  local mounts=(
    "postgresql|app=${RELEASE}-postgresql|/var/lib/postgresql/data|postgresql.primary.persistence.size"
    "postgresql|cnpg.io/cluster=${RELEASE}-postgresql-cnpg,cnpg.io/instanceRole=primary|/var/lib/postgresql/data|postgresOperator.cnpg.persistence.size"
    "clickhouse|app.kubernetes.io/name=clickhouse,app.kubernetes.io/instance=${RELEASE}|/var/lib/clickhouse|clickhouse.persistence.size"
    "clickhouse|clickhouse.altinity.com/chi=${RELEASE}-clickhouse-altinity|/var/lib/clickhouse|clickhouseOperator.altinity.persistence.size"
    "valkey|app=${RELEASE}-valkey|/data|valkey.master.persistence.size"
    "redis|app=${RELEASE}-redis|/data|redis.master.persistence.size"
  )

  local entry
  for entry in "${mounts[@]}"; do
    local comp selector path size_key
    IFS='|' read -r comp selector path size_key <<<"$entry"
    local pod
    pod=$(first_ready_pod "$selector")
    [ -z "$pod" ] && continue
    local df_line
    df_line=$(kc_exec "$pod" df -h "$path" 2>/dev/null | tail -n1)
    [ -z "$df_line" ] && continue
    local pct
    pct=$(echo "$df_line" | awk '{print $5}' | tr -d '%')
    step "$comp ($path): $df_line"
    if [ -n "$pct" ] && [ "$pct" -ge 90 ] 2>/dev/null; then
      crit "$comp PVC at ${pct}% full"
      add_finding "CRIT" "$comp" \
        "$comp data volume at ${pct}% full" \
        "Raise ${size_key} in values.yaml and run 'helm upgrade': the volume grows in place when its storage class allows expansion (kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion)."
    elif [ -n "$pct" ] && [ "$pct" -ge 75 ] 2>/dev/null; then
      warn "$comp PVC at ${pct}%"
      add_finding "WARN" "$comp" \
        "$comp data volume at ${pct}% full" \
        "Plan to grow it before it fills up: raise ${size_key} and run 'helm upgrade'."
    fi
  done
}

# ---------------------------------------------------------------------------
# 7. Logs scan (app, worker, probe)
# ---------------------------------------------------------------------------

# A OneUptime log line without what makes each one unique (#12829): the time
# and request reference LOG_FORMAT=text puts before the message, or, from a
# LOG_FORMAT=json line, all but its level and message (whose keys, such as
# error.class, are no words of the line). The same error repeated is then one
# pattern. Any other line is printed as it is.
strip_log_prefix() {
  sed -E \
    -e 's/^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]+)?Z (TRACE|DEBUG|INFO|WARN|ERROR|FATAL)( \[ref [0-9a-f]{8}\])? /\2 /' \
    -e 's/^\{"time":"[^"]*","level":"([A-Z]+)",("service":"[^"]*",)?"message":"(([^"\\]|\\.)*)".*$/\1 \3/'
}

check_logs() {
  section "Application logs (last ${LOG_LOOKBACK_LINES} lines)"
  local components="app worker probe global-runner home"
  for comp in $components; do
    local pod
    pod=$(first_ready_pod "app=${RELEASE}-${comp}")
    if [ -z "$pod" ]; then
      # Probes have suffixes — try a glob via grep on names.
      pod=$(kc get pod -l appname=oneuptime \
        -o jsonpath='{range .items[?(@.status.phase=="Running")]}{.metadata.name}{"\n"}{end}' \
        2>/dev/null | grep -E "^${RELEASE}-${comp}" | head -n1)
    fi
    [ -z "$pod" ] && continue

    local errs
    errs=$(kc logs "$pod" --tail="$LOG_LOOKBACK_LINES" 2>/dev/null \
      | strip_log_prefix \
      | grep -iE "error|timeout|econnrefused|slow query|stalled|out of memory" \
      | grep -viE "no error|errorhandler|errorboundary" \
      | sort | uniq -c | sort -rn | head -n 5 || true)

    if [ -z "$errs" ]; then
      ok "$comp ($pod): no notable errors in last ${LOG_LOOKBACK_LINES} lines"
    else
      warn "$comp ($pod): repeated error patterns:"
      echo "$errs" | sed 's/^/      /'
      # Heuristic findings.
      if echo "$errs" | grep -qi "ECONNREFUSED"; then
        add_finding "WARN" "$comp" \
          "Connection refused errors in $comp logs" \
          "Identify the unreachable service from the logs. Common targets: postgres, clickhouse, valkey — check those pods are Running."
      fi
      if echo "$errs" | grep -qi "timeout"; then
        add_finding "WARN" "$comp" \
          "Timeout errors in $comp logs" \
          "Check whether the slow dependency is the database (see Postgres/Clickhouse sections) or an external HTTP target."
      fi
      if echo "$errs" | grep -qi "slow query"; then
        add_finding "WARN" "$comp" \
          "Slow query warnings in $comp logs" \
          "Cross-reference timestamps with the Postgres pg_stat_activity or Clickhouse query_log output above to identify the offending query."
      fi
      if echo "$errs" | grep -qi "out of memory\|JavaScript heap"; then
        add_finding "CRIT" "$comp" \
          "Out-of-memory errors in $comp logs" \
          "Raise the memory limit for $comp in values.yaml (resources.limits.memory): its Node.js heap follows it, at three quarters of the limit. A --max-old-space-size set in its NODE_OPTIONS (extraEnv) overrides that."
      fi
    fi
  done
}

# ---------------------------------------------------------------------------
# 8. Autoscaling
# ---------------------------------------------------------------------------

check_autoscaling() {
  section "Autoscaling (HPA / KEDA)"
  local hpa
  hpa=$(kc get hpa 2>/dev/null)
  if [ -n "$hpa" ]; then
    echo "$hpa" | sed 's/^/    /'
    # Look for HPAs at maxReplicas.
    local maxed
    maxed=$(kc get hpa -o jsonpath='{range .items[*]}{.metadata.name}={.status.currentReplicas}/{.spec.maxReplicas}{"\n"}{end}' 2>/dev/null \
      | awk -F'=' '{split($2, a, "/"); if (a[1] == a[2] && a[1] > 0) print $0}')
    if [ -n "$maxed" ]; then
      warn "HPAs at max replicas (cannot scale further):"
      echo "$maxed" | sed 's/^/      /'
      add_finding "WARN" "autoscaling" \
        "One or more HPAs are pinned at maxReplicas — cannot scale further" \
        "Raise maxReplicas in values.yaml for the affected component, or investigate why load is sustained at the cap."
    fi
  fi

  local scaledobjects
  scaledobjects=$(kc get scaledobjects 2>/dev/null)
  if [ -n "$scaledobjects" ]; then
    info "KEDA ScaledObjects:"
    echo "$scaledobjects" | sed 's/^/    /'
  fi
}

# ---------------------------------------------------------------------------
# 8b. The gateway Service's external address
#
# A LoadBalancer Service shows EXTERNAL-IP <pending> until something gives it
# an address: a cloud's load balancer, or on bare metal MetalLB, from the pool
# the Service asks for in its address-pool annotation (metalLb.ipAddressPool,
# #12871). Until then nobody reaches OneUptime through it, unless it has
# externalIPs (nginx.service.externalIPs), which count as its addresses.
# ---------------------------------------------------------------------------

check_gateway_address() {
  section "The gateway Service's address"
  local service rc
  service=$(kc get service "${RELEASE}-nginx" \
    -o jsonpath='{.spec.type}|{.status.loadBalancer.ingress[*].ip} {.status.loadBalancer.ingress[*].hostname} {.spec.externalIPs[*]}|{.metadata.annotations.metallb\.io/address-pool} {.metadata.annotations.metallb\.universe\.tf/address-pool}' \
    2>&1)
  rc=$?
  if [ "$rc" -ne 0 ]; then
    case "$service" in
      *NotFound*|*"not found"*)
        info "No Service ${RELEASE}-nginx: the chart's gateway is off (nginx.enabled), so it has no address to check."
        ;;
      *)
        info "Could not read the Service ${RELEASE}-nginx, so this does not check its address: $(printf '%s\n' "$service" | head -n1)"
        ;;
    esac
    return
  fi

  local type addresses pools pool
  IFS='|' read -r type addresses pools <<EOF
$service
EOF
  addresses=$(printf '%s' "$addresses" | awk '{$1=$1; print}')
  pool=$(printf '%s' "$pools" | awk '{print $1}')

  if [ "$type" != "LoadBalancer" ]; then
    info "The Service ${RELEASE}-nginx is ${type:-of no type}, so it has no external address of its own to check."
    return
  fi
  if [ -n "$addresses" ]; then
    if [ -n "$pool" ]; then
      ok "The Service ${RELEASE}-nginx has the external address ${addresses}, from the MetalLB pool ${pool}"
    else
      ok "The Service ${RELEASE}-nginx has the external address ${addresses}"
    fi
    return
  fi

  local describe="kubectl describe service ${RELEASE}-nginx --namespace ${NAMESPACE}"
  if [ -n "$pool" ]; then
    warn "The Service ${RELEASE}-nginx has no external address yet (EXTERNAL-IP <pending>): MetalLB has given it none from the pool ${pool}"
    add_finding "WARN" "nginx" \
      "The Service ${RELEASE}-nginx has no external address yet (EXTERNAL-IP <pending>), so nobody reaches OneUptime through it: MetalLB has given it none from the pool ${pool}." \
      "${describe} shows MetalLB's reason. Check that MetalLB runs, and that the pool ${pool} exists and has an address no other Service holds (kubectl get ipaddresspools --all-namespaces). The chart creates that pool from metalLb.ipAddressPool.addresses: see \"MetalLB\" in the chart's docs/configuration.md."
    return
  fi
  warn "The Service ${RELEASE}-nginx has no external address yet (EXTERNAL-IP <pending>)"
  add_finding "WARN" "nginx" \
    "The Service ${RELEASE}-nginx has no external address yet (EXTERNAL-IP <pending>), so nobody reaches OneUptime through it." \
    "${describe} shows why. In a cloud, the cloud's load balancer gives it one. On bare metal, or a cluster without a load balancer, nothing does: install MetalLB and set metalLb.ipAddressPool (see \"MetalLB\" in the chart's docs/configuration.md), or set nginx.service.type to NodePort. Then run helm upgrade."
}

# ---------------------------------------------------------------------------
# 9a. How visitors reach OneUptime
#
# With the release's Ingress (ingress.enabled, #12855), OneUptime reads each
# visitor's address trustedProxyHops entries in from the end of
# X-Forwarded-For, one for each proxy in front of the app that adds to it:
# the gateway, and the ingress controller in front of it (two for Google's
# load balancers). With fewer, everyone who comes through the controller is
# one visitor to OneUptime: one person's failed sign-ins lock out the others,
# and IP allowlists match nobody. While the gateway's own Service also takes
# visitors from outside the cluster, it is a second way in around the
# controller, and past one entry a visitor who comes in there writes the one
# OneUptime reads. ingress-nginx refuses a request body over 1 MB unless the
# Ingress says otherwise. Tests/Ops/DiagnoseRouting.test.js runs it with a
# fake kubectl.
# ---------------------------------------------------------------------------

# How many entries an ingress controller of class $1 adds to X-Forwarded-For,
# or nothing for a class this script does not know (as the chart's
# oneuptime.ingress.appendedEntries).
ingress_class_entries() {
  case "$1" in
    nginx|traefik|alb) echo 1 ;;
    gce|gce-internal) echo 2 ;;
  esac
}

# A body size as nginx reads it (512k, 50m, 1g, 1048576) in bytes, 0 for no
# limit; nothing for what it cannot read.
size_in_bytes() {
  printf '%s\n' "$1" | awk '{
    v = tolower($0)
    if (v ~ /^[0-9]+$/) { printf "%d\n", v }
    else if (v ~ /^[0-9]+k$/) { printf "%d\n", v * 1024 }
    else if (v ~ /^[0-9]+m$/) { printf "%d\n", v * 1048576 }
    else if (v ~ /^[0-9]+g$/) { printf "%d\n", v * 1073741824 }
  }'
}

# Judges TRUSTED_PROXY_HOPS for visitors who come in through a proxy of yours
# (an ingress controller, or a Gateway) that forwards to the Service $1 and
# adds $2 entries to X-Forwarded-For (empty: not known, so at least 1). The
# rest are words for what it says: $3 the object people come in through ("the
# Ingress"), $4 the proxy as the reader knows it ("your ingress controller"),
# $5 the proxy again ("the controller"), $6 the proxy with what kind it is,
# $7 where the chart takes the count from ("from ingress.className"), and $8
# the findings' area. Behind the gateway, it also says whether the gateway's
# own Service is a second way in around the proxy.
judge_visitor_hops() {
  local backend="$1" entries="$2" front="$3" yours="$4" the_proxy="$5" \
    described="$6" sets_from="$7" area="$8"

  local hops
  hops=$(kc get deployment "${RELEASE}-app" \
    -o jsonpath='{.spec.template.spec.containers[0].env[?(@.name=="TRUSTED_PROXY_HOPS")].value}' \
    2>/dev/null)
  case "$hops" in
    ""|*[!0-9]*) hops="" ;;
  esac

  # The gateway's own Service, when the proxy forwards to it.
  local through_gateway="" exposed="" gateway_type="" gateway_ips=""
  if [ "$backend" = "${RELEASE}-nginx" ]; then
    through_gateway=1
    local gateway
    gateway=$(kc get service "${RELEASE}-nginx" -o jsonpath='{.spec.type}|{.spec.externalIPs}' 2>/dev/null)
    gateway_type="${gateway%%|*}"
    gateway_ips="${gateway#*|}"
    case "$gateway_type" in
      LoadBalancer|NodePort) exposed=1 ;;
    esac
    if [ -n "$gateway_ips" ] && [ "$gateway_ips" != "$gateway" ]; then
      exposed=1
    fi
  fi

  local close_it="Point DNS records, the CNAME records of status pages and dashboards on custom domains, probes and OpenTelemetry exporters at ${yours}. Then run helm upgrade with nginx.service.type=ClusterIP and without nginx.service.externalIPs: the chart then sets trustedProxyHops ${sets_from}."
  if [ -n "$through_gateway" ] && [ -z "$gateway_type" ]; then
    info "Could not read the Service ${RELEASE}-nginx ${front} forwards to, so this does not check TRUSTED_PROXY_HOPS"
  elif [ -n "$exposed" ]; then
    if [ -n "$hops" ] && [ "$hops" -ge 2 ]; then
      crit "${RELEASE}-nginx (${gateway_type}) takes visitors around ${front}, and TRUSTED_PROXY_HOPS is ${hops}"
      add_finding "CRIT" "$area" \
        "The gateway's own Service, ${RELEASE}-nginx (${gateway_type}), takes visitors from outside the cluster around ${yours}, and with TRUSTED_PROXY_HOPS at ${hops} whoever connects to it directly chooses the address OneUptime sees: IP allowlists and sign-in limits stop meaning anything." \
        "$close_it"
    else
      warn "${RELEASE}-nginx (${gateway_type}) takes visitors around ${front}"
      add_finding "WARN" "$area" \
        "The gateway's own Service, ${RELEASE}-nginx (${gateway_type}), takes visitors from outside the cluster around ${yours}, so TRUSTED_PROXY_HOPS stays at ${hops:-1} and OneUptime sees everyone who comes through ${the_proxy} at one address." \
        "$close_it"
    fi
  else
    local needed at_least=""
    if [ -z "$entries" ]; then
      entries=1
      at_least="at least "
    fi
    needed=$((entries + ${through_gateway:-0}))
    if [ -z "$hops" ]; then
      info "Could not read TRUSTED_PROXY_HOPS from the Deployment ${RELEASE}-app"
    elif [ "$hops" -lt "$needed" ]; then
      warn "TRUSTED_PROXY_HOPS is ${hops}, below the ${at_least}${needed} ${front} needs"
      add_finding "WARN" "$area" \
        "TRUSTED_PROXY_HOPS is ${hops}, below the ${at_least}${needed} that visitors who come through ${described} need, so OneUptime sees them all at one address: one visitor's failed sign-ins lock out the others, and IP allowlists match nobody." \
        "Remove trustedProxyHops from your Helm values so the chart sets it ${sets_from}, or set it to ${needed} (1 more for each proxy or CDN in front of ${the_proxy}), and make the gateway's Service internal (nginx.service.type ClusterIP). Then run helm upgrade."
    else
      ok "TRUSTED_PROXY_HOPS is ${hops} behind ${front}${gateway_type:+, and ${RELEASE}-nginx is internal (${gateway_type})}"
    fi
  fi
}

check_routing() {
  section "How visitors reach OneUptime"
  local ingress status
  ingress=$(kc get ingress "${RELEASE}-ingress" \
    -o jsonpath='{.spec.ingressClassName}|{.metadata.annotations.kubernetes\.io/ingress\.class}|{.spec.rules[0].http.paths[0].backend.service.name}|{.metadata.annotations.nginx\.ingress\.kubernetes\.io/proxy-body-size}|{.metadata.annotations.nginx\.org/client-max-body-size}' \
    2>&1)
  status=$?
  if [ "$status" -ne 0 ]; then
    case "$ingress" in
      *NotFound*|*"not found"*)
        info "No Ingress ${RELEASE}-ingress: visitors come in through the gateway's Service, ${RELEASE}-nginx."
        ;;
      *)
        info "Could not read the Ingress ${RELEASE}-ingress, so this does not check it: $(printf '%s\n' "$ingress" | head -n1)"
        ;;
    esac
    return
  fi

  local class annotated_class backend body_size f5_body_size
  IFS='|' read -r class annotated_class backend body_size f5_body_size <<EOF
$ingress
EOF
  class="${class:-$annotated_class}"
  # No apostrophe inside ${...:-...}: bash would read it as an open quote.
  local class_words="ingress class ${class}"
  if [ -z "$class" ]; then
    class_words="the cluster's default ingress class"
  fi
  step "Ingress ${RELEASE}-ingress: ${class_words}, to the Service ${backend:-(none)}"

  judge_visitor_hops "$backend" "$(ingress_class_entries "$class")" \
    "the Ingress" "your ingress controller" "the controller" \
    "your ingress controller (${class_words})" "from ingress.className" "ingress"

  # ingress-nginx refuses bodies over 1m unless the Ingress says (the chart
  # says 50m for className nginx); F5's controller reads its own annotation.
  if [ "$class" = "nginx" ]; then
    local limit="${body_size:-$f5_body_size}"
    local bytes
    bytes=$(size_in_bytes "${limit:-1m}")
    if [ -z "$bytes" ]; then
      info "Could not read the Ingress's body size limit, ${limit}"
    elif [ "$bytes" -ne 0 ] && [ "$bytes" -lt 52428800 ]; then
      local which_limit="its default, with no proxy-body-size annotation"
      if [ -n "$limit" ]; then
        which_limit="its proxy-body-size annotation"
      fi
      warn "The Ingress lets ingress-nginx refuse request bodies over ${limit:-1m}"
      add_finding "WARN" "ingress" \
        "The Ingress lets ingress-nginx refuse request bodies over ${limit:-1m} (${which_limit}): OpenTelemetry batches, profiles and attachments over it fail with HTTP 413 before they reach OneUptime." \
        "Set nginx.ingress.kubernetes.io/proxy-body-size to 50m in ingress.annotations, or remove it from your Helm values so the chart sets it for className nginx. Then run helm upgrade."
    elif [ "$bytes" -eq 0 ]; then
      ok "The Ingress lets ingress-nginx pass request bodies of any size"
    else
      ok "The Ingress lets ingress-nginx pass request bodies of up to ${limit}"
    fi
  fi
}

# ---------------------------------------------------------------------------
# 9b. Gateway API routes
#
# With gatewayApi.enabled (#12867) people come in through a Gateway of yours,
# by the release's routes: the HTTPRoute <release>-http, and when they are on
# <release>-custom-domains and the GRPCRoute <release>-otlp-grpc. A route takes
# visitors only once the controller of each Gateway it attaches to has
# accepted it (Accepted) and found the Service it forwards to (ResolvedRefs),
# which the route's status says, Gateway by Gateway. Behind the Gateway, the
# hop count and the gateway's own Service are judged as behind an Ingress.
# Tests/Ops/DiagnoseGatewayRoutes.test.js runs it with a fake kubectl.
# ---------------------------------------------------------------------------

# What the reasons Gateway API gives for a route it refuses mean.
route_reason_words() {
  case "$1" in
    NotAllowedByListeners) echo "no listener of the Gateway takes routes from namespace ${NAMESPACE}: a listener's allowedRoutes must let it attach (from: All, or a selector that matches it)" ;;
    NoMatchingListenerHostname) echo "no listener of the Gateway takes the route's names: give the Gateway a listener for them, or set gatewayApi.hostnames to names a listener takes" ;;
    NoMatchingParent) echo "the Gateway has no listener with the sectionName or port the route names in its parentRefs" ;;
    UnsupportedValue) echo "the Gateway does not support something the route sets, such as gatewayApi.timeouts" ;;
    BackendNotFound) echo "the Service the route forwards to does not exist" ;;
    RefNotPermitted) echo "the route forwards to a Service in another namespace, which a ReferenceGrant there has to allow" ;;
    InvalidKind) echo "the route forwards to something the Gateway cannot forward to" ;;
    UnsupportedProtocol) echo "the Gateway cannot speak the protocol of the port the route forwards to" ;;
    Pending) echo "the Gateway's controller has not settled the route yet" ;;
    *) echo "the Gateway's controller explains it in the route's status" ;;
  esac
}

# Reports how each Gateway the route $2 (kind $1: httproute or grpcroute)
# attaches to has taken it. A route that is not there is said so, unless $3
# is "optional": the chart renders that one only when its value is on.
check_route_status() {
  local kind="$1" name="$2" optional="${3:-}"
  local label="HTTPRoute"
  if [ "$kind" = "grpcroute" ]; then
    label="GRPCRoute"
  fi
  local describe="kubectl describe ${kind} ${name} --namespace ${NAMESPACE}"

  local parents rc
  parents=$(kc get "$kind" "$name" \
    -o jsonpath='{range .status.parents[*]}{.parentRef.name}|{.conditions[?(@.type=="Accepted")].status}|{.conditions[?(@.type=="Accepted")].reason}|{.conditions[?(@.type=="ResolvedRefs")].status}|{.conditions[?(@.type=="ResolvedRefs")].reason}{"\n"}{end}' \
    2>&1)
  rc=$?
  if [ "$rc" -ne 0 ]; then
    case "$parents" in
      *NotFound*|*"not found"*|*"doesn't have a resource type"*)
        if [ "$optional" != "optional" ]; then
          info "No ${label} ${name}"
        fi
        ;;
      *)
        info "Could not read the ${label} ${name}, so this does not check it: $(printf '%s\n' "$parents" | head -n1)"
        ;;
    esac
    return
  fi

  if [ -z "$parents" ]; then
    warn "No Gateway has taken the ${label} ${name}"
    add_finding "WARN" "gateway-api" \
      "No Gateway has taken the ${label} ${name}: its status names none, so no controller routes anyone by it. gatewayApi.parentRefs may name a Gateway that does not exist, or one whose controller is not running." \
      "Check that kubectl get gateways --all-namespaces lists the Gateway gatewayApi.parentRefs names, and that it is PROGRAMMED. ${describe} shows the route as the cluster has it."
    return
  fi

  local gateway accepted accepted_reason resolved resolved_reason
  while IFS='|' read -r gateway accepted accepted_reason resolved resolved_reason; do
    [ -n "${gateway}${accepted}${resolved}" ] || continue
    if [ "$accepted" = "False" ]; then
      crit "The Gateway ${gateway} refuses the ${label} ${name}: ${accepted_reason:-no reason given}"
      add_finding "CRIT" "gateway-api" \
        "The Gateway ${gateway} refuses the ${label} ${name} (Accepted False, ${accepted_reason:-no reason given}), so nobody reaches OneUptime that way: $(route_reason_words "$accepted_reason")." \
        "${describe} gives the Gateway's own words. Then set gatewayApi.parentRefs and gatewayApi.hostnames to a listener and names the Gateway takes, or change the Gateway, and run helm upgrade."
    elif [ "$resolved" = "False" ]; then
      crit "The Gateway ${gateway} cannot reach the Service the ${label} ${name} forwards to: ${resolved_reason:-no reason given}"
      add_finding "CRIT" "gateway-api" \
        "The Gateway ${gateway} accepts the ${label} ${name} but cannot reach the Service it forwards to (ResolvedRefs False, ${resolved_reason:-no reason given}), so it answers every request with an error: $(route_reason_words "$resolved_reason")." \
        "${describe} gives the Gateway's own words; kubectl get services --namespace ${NAMESPACE} lists the Services the chart made."
    elif [ "$accepted" = "True" ]; then
      ok "The Gateway ${gateway} takes the ${label} ${name}"
    else
      warn "The Gateway ${gateway} has not accepted the ${label} ${name} yet (${accepted:-no Accepted condition}${accepted_reason:+, ${accepted_reason}})"
      add_finding "WARN" "gateway-api" \
        "The Gateway ${gateway} has not accepted the ${label} ${name} yet (${accepted:-no Accepted condition}${accepted_reason:+, ${accepted_reason}}), so nobody may reach OneUptime that way." \
        "Run diagnose again in a minute. If it stays, ${describe} gives the Gateway's own words."
    fi
  done <<EOF
$parents
EOF
}

check_gateway_routes() {
  section "Gateway API routes"
  local backend rc
  backend=$(kc get httproute "${RELEASE}-http" -o jsonpath='{.spec.rules[0].backendRefs[0].name}' 2>&1)
  rc=$?
  if [ "$rc" -ne 0 ]; then
    case "$backend" in
      *"doesn't have a resource type"*)
        info "This cluster serves no Gateway API routes (no HTTPRoute resource type), so OneUptime has none."
        ;;
      *NotFound*|*"not found"*)
        info "No HTTPRoute ${RELEASE}-http: people do not come in through Gateway API routes (gatewayApi.enabled)."
        ;;
      *)
        info "Could not read the HTTPRoute ${RELEASE}-http, so this does not check the routes: $(printf '%s\n' "$backend" | head -n1)"
        ;;
    esac
    return
  fi
  step "HTTPRoute ${RELEASE}-http: to the Service ${backend:-(none)}"

  check_route_status httproute "${RELEASE}-http"
  check_route_status httproute "${RELEASE}-custom-domains" optional
  check_route_status grpcroute "${RELEASE}-otlp-grpc" optional

  # A Gateway adds the visitor's address to X-Forwarded-For, as an ingress
  # controller does (GKE's adds its load balancer's too).
  judge_visitor_hops "$backend" 1 \
    "the Gateway" "your Gateway" "the Gateway" \
    "your Gateway" "for a Gateway, with gatewayApi.extraProxyHops" "gateway-api"
}

# ---------------------------------------------------------------------------
# 9. Ingress / Nginx
# ---------------------------------------------------------------------------

check_ingress() {
  section "Ingress / Nginx"
  local pod
  pod=$(first_ready_pod "app=${RELEASE}-nginx")
  if [ -z "$pod" ]; then
    info "No nginx pod found — may be using cluster ingress controller. Skipping."
    return
  fi
  step "pod: $pod"

  local errs
  errs=$(kc logs "$pod" --tail=2000 2>/dev/null \
    | grep -E "\" 5[0-9]{2} | \" 499 " \
    | awk '{print $9}' | sort | uniq -c | sort -rn | head -n 5)
  if [ -n "$errs" ]; then
    warn "5xx/499 responses (count | status):"
    echo "$errs" | sed 's/^/      /'
    local total_5xx
    total_5xx=$(echo "$errs" | awk '{s+=$1} END{print s+0}')
    if [ "$total_5xx" -ge 50 ]; then
      add_finding "WARN" "nginx" \
        "$total_5xx 5xx/499 responses in last 2000 log lines" \
        "Trace 5xx to the upstream service (app/probe/api). 499 = client disconnected before response, usually means app is too slow — check app pod CPU and DB queries."
    fi
  else
    ok "No notable 5xx/499 spikes in nginx access log"
  fi
}

# ---------------------------------------------------------------------------
# 10. What OneUptime says is wrong with itself
#
# The same checks as `npm run doctor` on Docker Compose and the "What needs
# attention" card of Admin > OneUptime Health (Common/Types/InstallationHealth):
# PostgreSQL, ClickHouse and Valkey answer, the migrations, ClickHouse's disks,
# the queues, the version, and the server setup checklist (email, HTTPS,
# sign-ups, SMS and calls, probes, backups, update checks). Asked from inside
# the app pod, with the cluster key the pod already holds, so the key never
# leaves the pod: only the findings do. It is a POST to
# /api/admin/health/doctor, the key in the clusterkey header, URI-encoded as
# every request that presents the cluster key (ClusterKeyAuthorization's
# getClusterKey), so a key with + / = @ & % or a letter beyond ASCII is
# accepted too; the POST changes nothing. A redirect is not followed, so the
# key goes to no other address.
#
# A key the app refuses from every caller - unset, blank, or a value the
# repository ships (EnvironmentConfig.isShippedSecretValue) - is not
# presented at all: the app would only answer HTTP 401, and its log says
# nothing about why (#7588). The script says so in its own words instead,
# since nothing outside it may name the key.
# ---------------------------------------------------------------------------

# Run with node inside the app pod. Prints one line a finding,
# LEVEL|TITLE|WHAT IS WRONG|FIX, then VERSION|<version> and PROOF|<a proof
# only this installation answers, for the address check after it>;
# SKIP|WHY|FIX when the pod's key is one the app refuses, so nothing is
# asked; ERROR|<why> when the app does not answer.
SERVER_FINDINGS_SCRIPT='
const port = process.env.PORT || "3002";
const clean = (text) => String(text || "").replace(/[|\s]+/g, " ").trim();
/*
 * "1" when this script has said what the chart found in your values itself,
 * from the ConfigMap they are rendered into (check_chart_findings, #12860):
 * the copy the app reads from the same ConfigMap is then left out.
 */
const chartFindingsSaid = process.argv[1] === "1";
/*
 * The rule of EnvironmentConfig.isShippedSecretValue, which this pod cannot
 * import: unset or blank, "secret", or a "please-change-this" placeholder.
 * The app refuses such a key from every caller. Common runs both over the
 * same values, so they never drift apart.
 */
const isShippedSecretValue = (value) => {
  const trimmed = String(value || "").trim();
  return trimmed === "" || trimmed === "secret" || trimmed.indexOf("please-change-this") !== -1;
};
const secret = process.env.ONEUPTIME_SECRET || "";
if (!isShippedSecretValue(secret)) {
  fetch("http://127.0.0.1:" + port + "/api/admin/health/doctor", {
    method: "POST",
    redirect: "manual",
    headers: { clusterkey: encodeURIComponent(secret) },
  })
    .then(async (response) => {
      if (response.status !== 200) {
        console.log("ERROR|the app answered HTTP " + response.status);
        return;
      }
      const answer = await response.json();
      for (const finding of answer.findings || []) {
        if (finding.level !== "fix" && finding.level !== "warn") {
          continue;
        }
        if (chartFindingsSaid && String(finding.id || "").indexOf("chart-configuration-") === 0) {
          continue;
        }
        console.log([finding.level, clean(finding.title), clean(finding.sentence), clean(finding.fixSentence)].join("|"));
      }
      if (answer.products && typeof answer.products === "object") {
        const p = answer.products;
        const switchedOff = Array.isArray(p.switchedOff) ? p.switchedOff : [];
        const offByIngestion = Array.isArray(p.offByIngestion) ? p.offByIngestion : [];
        const unknownNames = Array.isArray(p.unknownNames) ? p.unknownNames.filter((n) => typeof n === "string" && n) : [];
        const isSaved = p.source === "saved";
        const namesOf = (list) => list.map((item) => clean(typeof item === "string" ? item : item && (item.title || item.key || item.name))).filter(Boolean).join(", ");
        if (!isSaved && unknownNames.length > 0) {
          console.log(["warn", "Products", clean("SERVER_PRODUCTS names what OneUptime does not know, so it left " + (unknownNames.length === 1 ? "it" : "them") + " out: " + unknownNames.join(", ") + "."), "Use everything, monitoring-and-status-pages, incident-response, or valid product keys in SERVER_PRODUCTS (products in Helm values) and run helm upgrade."].join("|"));
        }
        if (switchedOff.length > 0) {
          const count = p.onCount + " of " + p.switchableCount + " on";
          const where = isSaved ? "set in the Admin Dashboard" : "set by SERVER_PRODUCTS";
          const note = p.presetTitle
            ? "Products: " + clean(p.presetTitle) + " (" + count + "), " + where + "."
            : "Products: " + count + ", " + where + ". Switched off: " + namesOf(switchedOff) + ".";
          console.log("PRODUCT_NOTE|" + clean(note));
        }
        if (p.isTelemetryIngestionStopped && offByIngestion.length > 0) {
          console.log("PRODUCT_NOTE|" + clean("Telemetry ingestion is stopped (DISABLE_TELEMETRY_INGESTION=true), so " + namesOf(offByIngestion) + " " + (offByIngestion.length === 1 ? "is" : "are") + " off for every project."));
        }
        if (p.shouldSuggestStoppingIngestion) {
          console.log("PRODUCT_NOTE|All telemetry products are switched off; set DISABLE_TELEMETRY_INGESTION=true to stop accepting telemetry batches.");
        }
      }
      if (Array.isArray(answer.checked)) {
        console.log("CHECKED|" + answer.checked.map(clean).join(","));
      }
      console.log("VERSION|" + clean(answer.version && answer.version.current));
      if (/^[0-9a-f]{32}\.[0-9a-f]{64}$/.test(String(answer.addressProof || ""))) {
        console.log("PROOF|" + answer.addressProof);
      }
    })
    .catch((error) => {
      console.log("ERROR|" + clean(error && error.message));
    });
} else {
  console.log("SKIP|Could not ask OneUptime how it is: oneuptimeSecret (ONEUPTIME_SECRET in the app pod) is empty or still a value OneUptime ships, and OneUptime refuses that value from every caller.|Set oneuptimeSecret in your Helm values to a long random value, such as the output of openssl rand -hex 32, or put one in the Secret that externalSecrets.oneuptimeSecret names. Then run helm upgrade, and this script again.");
}
'

# Set from the script's PROOF line, for check_external_address.
SERVER_ADDRESS_PROOF=""

# Turns the script's lines into findings: fix is CRIT, warn is WARN.
report_server_findings() {
  local output="$1"
  local line level title sentence fix found=0 checked=""

  while IFS= read -r line; do
    case "$line" in
      fix\|*|warn\|*)
        level="${line%%|*}"; line="${line#*|}"
        title="${line%%|*}"; line="${line#*|}"
        sentence="${line%%|*}"
        fix="${line#*|}"
        found=$((found+1))
        if [ "$level" = "fix" ]; then
          crit "$title: $sentence"
          add_finding "CRIT" "$title" "$sentence" "${fix:-See Admin > OneUptime Health.}"
        else
          warn "$title: $sentence"
          add_finding "WARN" "$title" "$sentence" "${fix:-See Admin > OneUptime Health.}"
        fi
        ;;
      VERSION\|*)
        [ -n "${line#VERSION|}" ] && info "OneUptime ${line#VERSION|}"
        ;;
      PRODUCT_NOTE\|*)
        [ -n "${line#PRODUCT_NOTE|}" ] && info "${line#PRODUCT_NOTE|}"
        ;;
      CHECKED\|*)
        checked=",${line#CHECKED|},"
        ;;
      PROOF\|*)
        SERVER_ADDRESS_PROOF="${line#PROOF|}"
        ;;
      SKIP\|*)
        line="${line#SKIP|}"
        sentence="${line%%|*}"
        fix="${line#*|}"
        warn "$sentence"
        add_finding "WARN" "app" "$sentence" "$fix"
        return
        ;;
      ERROR\|*)
        warn "OneUptime could not say how it is: ${line#ERROR|}"
        add_finding "WARN" "app" "OneUptime could not say how its databases, migrations and setup are (${line#ERROR|})" \
          "Read the app pod's log: kubectl -n $NAMESPACE logs deploy/${RELEASE}-app --tail=200"
        return
        ;;
    esac
  done <<EOF
$output
EOF

  if [ "$found" -eq 0 ]; then
    # The queues are moving only when the app read that a server works each
    # of them and their scheduled jobs are on time: it lists queue-workers.
    case "$checked" in
      *,queue-workers,*)
        ok "PostgreSQL, ClickHouse and Valkey answer, migrations are complete, the queues are moving and the server is set up"
        ;;
      *)
        ok "PostgreSQL, ClickHouse and Valkey answer, migrations are complete and the server is set up"
        info "Whether a server takes jobs from the background queues could not be read: Valkey may not list its connections (CLIENT LIST), or OneUptime is older than this check."
        ;;
    esac
  fi
}

check_server_findings() {
  section "OneUptime's own checks"
  local pod
  pod=$(first_ready_pod "app=${RELEASE}-app")
  if [ -z "$pod" ]; then
    crit "No running app pod, so OneUptime cannot say how it is."
    add_finding "CRIT" "app" "No app pod is running" \
      "kubectl -n $NAMESPACE describe pod -l app=${RELEASE}-app, and read its events and logs."
    return
  fi
  step "pod: $pod"

  local output
  output=$(kc_exec "$pod" node -e "$SERVER_FINDINGS_SCRIPT" "$CHART_FINDINGS_SAID")
  if [ -z "$output" ]; then
    info "Could not run node in $pod; skipping OneUptime's own checks."
    return
  fi

  report_server_findings "$output"
}

# ---------------------------------------------------------------------------
# 10b. What the chart found wrong with your values (#12860)
#
# The warnings helm install and helm upgrade print once, at the end of their
# output (NOTES.txt): they scroll away in a CI log, and Argo CD, which renders
# the chart with helm template, never shows them. The chart also renders them
# into the ConfigMap <release>-chart-findings, findings.txt one line a
# finding: SEVERITY|ID|WHAT IS WRONG|FIX. Read with kubectl alone, before
# OneUptime's own checks, so they are said when no app pod runs too; the app
# reads the same ConfigMap, and its copy is then left out.
# ---------------------------------------------------------------------------

# 1 once the chart's findings were read here, for check_server_findings.
CHART_FINDINGS_SAID=0

# Turns findings.txt's lines into findings: fix is CRIT, warn is WARN.
report_chart_findings() {
  local output="$1"
  local line level sentence fix found=0

  while IFS= read -r line; do
    case "$line" in
      fix\|*|warn\|*)
        level="${line%%|*}"; line="${line#*|}"
        line="${line#*|}"
        sentence="${line%%|*}"
        fix="${line#*|}"
        found=$((found+1))
        if [ "$level" = "fix" ]; then
          crit "$sentence"
          add_finding "CRIT" "Helm chart" "$sentence" "${fix:-Change it in your Helm values and run helm upgrade.}"
        else
          warn "$sentence"
          add_finding "WARN" "Helm chart" "$sentence" "${fix:-Change it in your Helm values and run helm upgrade.}"
        fi
        ;;
    esac
  done <<EOF
$output
EOF

  if [ "$found" -eq 0 ]; then
    ok "The chart found nothing wrong with your values when it last rendered them"
  fi
}

check_chart_findings() {
  section "What the chart found in your values"
  local output
  if ! output=$(kc get configmap "${RELEASE}-chart-findings" -o 'jsonpath={.data.findings\.txt}' 2>/dev/null); then
    info "No ${RELEASE}-chart-findings ConfigMap could be read: the chart is from before it (the next helm upgrade adds it), or you may not read ConfigMaps in ${NAMESPACE}."
    return
  fi
  CHART_FINDINGS_SAID=1

  report_chart_findings "$output"
}

# ---------------------------------------------------------------------------
# 11. The address people open, and its certificate (#7051)
#
# What `npm run doctor` checks from a Docker Compose host, from both sides of
# whatever stands in front of OneUptime here - a cloud load balancer, an
# ingress controller with cert-manager, or OneUptime's own gateway with
# ssl.provision:
#
#   - from inside the cluster, with node in the app pod: whether `host` (the
#     HOST the pod runs with) resolves, the certificate it presents (who
#     issued it, which names it covers, until when, whether it is trusted),
#     and whether a request to it reaches this OneUptime - the address proof
#     OneUptime's own checks answered, which only this installation accepts,
#     so another server or a default backend there is told apart. The answer
#     says how that request arrived, so an ingress that changes the host
#     name or drops X-Forwarded-Proto is named too;
#   - from this computer, with curl when it is installed: whether a browser
#     here would reach it and accept its certificate.
#
# Every request is a GET that carries no key and changes nothing, and gives
# up quickly (EXTERNAL_* below): an address that does not answer says so in
# seconds.
# ---------------------------------------------------------------------------

# Seconds a request from this computer may take to connect, and in all.
EXTERNAL_CONNECT_TIMEOUT=5
EXTERNAL_MAX_TIME=10

# Run with node inside the app pod, with the address proof as its argument
# (empty without one). Prints HOST|<host>|<http or https> first when there
# is an address to check, then one line a finding:
# LEVEL|TITLE|WHAT IT SAW|FIX, LEVEL fix, warn, ok or info.
EXTERNAL_ADDRESS_SCRIPT='
const dns = require("dns");
const http = require("http");
const https = require("https");
const net = require("net");
const tls = require("tls");
const clean = (text) => String(text || "").replace(/[|\s]+/g, " ").trim();
const say = (level, title, sentence, fix) => {
  console.log([level, title, clean(sentence), clean(fix)].join("|"));
};
/* kubectl exec waits for this script: it never takes longer than this. */
setTimeout(() => {
  say("warn", "Address", "Checking the address took longer than 30 seconds and was stopped.", "Run this script again. If it stops again, the address does not answer from inside the cluster.");
  process.exit(0);
}, 30000).unref();
const WORDS = {
  ENOTFOUND: "the name does not resolve",
  EAI_AGAIN: "the name does not resolve",
  ECONNREFUSED: "connection refused",
  ETIMEDOUT: "no answer in time",
  ECONNRESET: "the connection was closed",
  EHOSTUNREACH: "the host cannot be reached",
  ENETUNREACH: "the network cannot be reached",
  DEPTH_ZERO_SELF_SIGNED_CERT: "it is self-signed",
  SELF_SIGNED_CERT_IN_CHAIN: "it is signed by a certificate authority of its own",
  UNABLE_TO_VERIFY_LEAF_SIGNATURE: "its issuer is not one browsers know, or the chain is incomplete",
  UNABLE_TO_GET_ISSUER_CERT_LOCALLY: "its issuer is not one browsers know, or the chain is incomplete",
};
const wordsOf = (code) => WORDS[code] || clean(code) || "no answer";
const listOf = (names) => names.length <= 3 ? names.join(", ") : names.slice(0, 3).join(", ") + " and " + (names.length - 3) + " more";
const DAY = 24 * 60 * 60 * 1000;
const WARN_DAYS = 14;
const host = String(process.env.HOST || "").trim();
const protocol = String(process.env.HTTP_PROTOCOL || "").trim().toLowerCase() === "https" ? "https" : "http";
const proof = /^[0-9a-f]{32}\.[0-9a-f]{64}$/.test(process.argv[1] || "") ? process.argv[1] : "";
const shape = /^(?:\[([0-9A-Fa-f:.]+)\]|([A-Za-z0-9.-]+))(?::([0-9]{1,5}))?$/.exec(host);
const hostname = shape ? (shape[1] || shape[2]).toLowerCase() : "";
const isIp = Boolean(shape) && net.isIP(hostname) !== 0;
const isLoopback = ["localhost", "ingress", "0.0.0.0", "::", "::1"].indexOf(hostname) !== -1 || /^127\./.test(hostname) || /\.localhost$/.test(hostname);
const port = shape && shape[3] ? Number(shape[3]) : protocol === "https" ? 443 : 80;
const base = protocol + "://" + host;
const lookup = (name) => new Promise((resolve) => {
  const timer = setTimeout(() => resolve({ error: "ETIMEDOUT" }), 5000);
  dns.lookup(name, { all: true }, (error, addresses) => {
    clearTimeout(timer);
    resolve(error ? { error: error.code || "ENOTFOUND" } : { addresses: (addresses || []).map((entry) => entry.address) });
  });
});
const certificateOf = () => new Promise((resolve) => {
  let settled = false;
  const finish = (answer) => {
    if (!settled) {
      settled = true;
      resolve(answer);
    }
  };
  const socket = tls.connect({ host: hostname, port: port, servername: isIp ? undefined : hostname, rejectUnauthorized: false, timeout: 5000 }, () => {
    const certificate = socket.getPeerCertificate() || {};
    finish({ authorized: socket.authorized === true, reason: socket.authorizationError ? String(socket.authorizationError.code || socket.authorizationError) : "", certificate: certificate, isForAnotherName: Boolean(tls.checkServerIdentity(hostname, certificate)) });
    socket.end();
  });
  socket.on("timeout", () => {
    socket.destroy();
    finish({ error: "ETIMEDOUT" });
  });
  socket.on("error", (error) => finish({ error: (error && error.code) || "ERROR" }));
});
const get = (url) => new Promise((resolve) => {
  let settled = false;
  const finish = (answer) => {
    if (!settled) {
      settled = true;
      resolve(answer);
    }
  };
  let request;
  try {
    request = (url.indexOf("https:") === 0 ? https : http).get(url, { rejectUnauthorized: false, timeout: 10000 }, (response) => {
      let body = "";
      response.setEncoding("utf8");
      response.on("data", (chunk) => {
        if (body.length < 65536) {
          body += chunk;
        }
      });
      response.on("end", () => {
        let json = null;
        try {
          json = JSON.parse(body);
        } catch (error) {
          json = null;
        }
        finish({ status: response.statusCode, json: json });
      });
    });
  } catch (error) {
    finish({ error: (error && error.code) || "EINVAL" });
    return;
  }
  request.on("timeout", () => {
    request.destroy();
    finish({ error: "ETIMEDOUT" });
  });
  request.on("error", (error) => finish({ error: (error && error.code) || "ERROR" }));
});
const checkCertificate = async () => {
  const presented = await certificateOf();
  const certificateFix = "With cert-manager, kubectl describe certificate -A shows why it was not issued or renewed. With ssl.provision, the worker and app pod logs say why: look for CoreSSL.";
  if (presented.error) {
    say("warn", "HTTPS", "From inside the cluster, " + hostname + " does not answer over HTTPS on port " + port + " (" + wordsOf(presented.error) + ").", "If people can open " + base + " from elsewhere, nothing is wrong: some clusters cannot reach their own load balancer. If they cannot, check that the load balancer or ingress for " + hostname + " listens on port " + port + ".");
    return;
  }
  const certificate = presented.certificate;
  const issuer = (certificate.issuer && (certificate.issuer.O || certificate.issuer.CN)) || "an unknown issuer";
  const names = String(certificate.subjectaltname || "").split(",").map((name) => name.trim().replace(/^(DNS|IP Address):/, "")).filter(Boolean);
  const validTo = new Date(certificate.valid_to);
  const isDated = !Number.isNaN(validTo.getTime());
  const until = isDated ? validTo.toISOString().slice(0, 10) : "an unknown date";
  const daysLeft = isDated ? Math.floor((validTo.getTime() - Date.now()) / DAY) : null;
  if (daysLeft !== null && daysLeft < 0) {
    say("fix", "HTTPS", "The certificate " + hostname + " presents expired on " + until + ", so browsers refuse it.", certificateFix);
  } else if (presented.isForAnotherName) {
    say("fix", "HTTPS", "The certificate " + hostname + " presents is not for it: it is for " + (names.length > 0 ? listOf(names) : "no host name") + ", from " + issuer + ", so browsers refuse it.", "Have a certificate issued for " + hostname + ": name it in the tls hosts of your Ingress, or set ssl.provision for host in your Helm values. " + certificateFix);
  } else if (!presented.authorized) {
    say("fix", "HTTPS", "Browsers do not trust the certificate " + hostname + " presents: " + wordsOf(presented.reason) + " (from " + issuer + ").", "If it comes from a certificate authority of your own, nothing is wrong for computers that trust it. Otherwise: " + certificateFix);
  } else if (daysLeft !== null && daysLeft < WARN_DAYS) {
    say("warn", "HTTPS", "The certificate for " + hostname + " expires on " + until + ", in " + daysLeft + " days, and has not been renewed yet.", certificateFix);
  } else {
    say("ok", "HTTPS", "The certificate for " + hostname + ", from " + issuer + ", covers " + listOf(names) + " and is valid until " + until + ".", "");
  }
};
const checkReach = async () => {
  if (!proof) {
    say("info", "Address", "Whether " + base + " reaches this OneUptime was not checked: OneUptime did not answer its own checks above.", "");
    return;
  }
  const reached = await get(base + "/status-page-api/custom-domain-readiness/" + proof);
  if (reached.error) {
    say("warn", "Address", "From inside the cluster, " + base + " could not be opened (" + wordsOf(reached.error) + ").", "If people can open it from elsewhere, nothing is wrong: some clusters cannot reach their own load balancer. If they cannot, point " + hostname + " at the external address of the load balancer or ingress people reach OneUptime through.");
    return;
  }
  if (reached.status !== 200) {
    say("fix", "Address", base + " answers (HTTP " + reached.status + "), but not as this OneUptime, so people who open it do not reach this installation.", "Point " + hostname + " at the external address of the load balancer or ingress people reach this OneUptime through, and check that it passes every request for " + hostname + " on to OneUptime.");
    return;
  }
  say("ok", "Address", "From inside the cluster, " + base + " reaches this OneUptime.", "");
  const seen = reached.json && typeof reached.json.request === "object" ? reached.json.request : null;
  if (!seen) {
    return;
  }
  const reachedAs = String(seen.host || "").toLowerCase().replace(/^\[|\]$/g, "").replace(/\.$/, "");
  if (reachedAs !== hostname.replace(/\.$/, "")) {
    const as = reachedAs ? "as " + reachedAs : "with no host name it could read";
    const hostFix = "Have it pass on the Host header the browser sent: ingress-nginx, Traefik and cloud load balancers do unless told otherwise. Look for an upstream-vhost annotation or a Host rewrite on the route to OneUptime.";
    if (reachedAs === "localhost" || reachedAs === "ingress") {
      say("warn", "Address", "The ingress or load balancer in front of OneUptime changes the host name: a request to " + base + " reached OneUptime " + as + ". The dashboard still opens, but status pages and dashboards on their own domains cannot be served through it.", hostFix);
    } else {
      say("fix", "Address", "The ingress or load balancer in front of OneUptime changes the host name: a request to " + base + " reached OneUptime " + as + ", so people who open " + base + " are told OneUptime is not set up for that address, and signing in fails.", hostFix);
    }
  }
  if (protocol === "https" && seen.isHttps === false) {
    say("warn", "Address", "The ingress or load balancer that ends TLS in front of OneUptime drops X-Forwarded-Proto: OneUptime took an HTTPS request to " + base + " for plain HTTP. Links it writes for status pages start with http://, the sign-in cookies of status pages and dashboards on custom domains are not kept on HTTPS, and Twilio calls to incoming call policies are refused.", "Have it send X-Forwarded-Proto: https. ingress-nginx sends it when it ends TLS itself; behind a load balancer that ends TLS before it, set use-forwarded-headers to true in the ingress-nginx ConfigMap.");
  }
};
const main = async () => {
  if (!shape) {
    say("warn", "Address", "host in your Helm values (" + (clean(host) || "empty") + ") is not a host name, so the address people open was not checked.", "Set host to the domain people open OneUptime at, such as oneuptime.example.com, then run helm upgrade.");
    return;
  }
  if (isLoopback) {
    say("warn", "Address", "host in your Helm values is " + hostname + ": the links OneUptime sends lead nowhere, and people who open it at any other address are told it is not set up for that address.", "Set host to the domain people open OneUptime at, such as oneuptime.example.com, then run helm upgrade.");
    return;
  }
  console.log("HOST|" + host + "|" + protocol);
  if (!isIp) {
    const resolved = await lookup(hostname);
    if (resolved.error) {
      say("warn", "Address", "From inside the cluster, " + hostname + " does not resolve (" + wordsOf(resolved.error) + "), so it was not opened from here.", "If it resolves elsewhere, nothing is wrong. If not, create a DNS record for " + hostname + " that points at the external address of the load balancer or ingress people reach OneUptime through.");
      return;
    }
    say("ok", "Address", hostname + " resolves to " + listOf(resolved.addresses) + " inside the cluster.", "");
  }
  if (protocol === "https") {
    await checkCertificate();
  }
  await checkReach();
};
main()
  .catch((error) => {
    say("warn", "Address", "The address could not be checked (" + clean(error && error.message) + ").", "Run this script again.");
  })
  .then(() => process.exit(0));
'

# Set from the script's HOST line.
EXTERNAL_HOST=""
EXTERNAL_PROTOCOL=""

# Turns the script's lines into findings: fix is CRIT, warn is WARN.
report_external_address() {
  local output="$1"
  local line level title sentence fix

  while IFS= read -r line; do
    case "$line" in
      HOST\|*)
        line="${line#HOST|}"
        EXTERNAL_HOST="${line%%|*}"
        EXTERNAL_PROTOCOL="${line#*|}"
        ;;
      fix\|*|warn\|*|ok\|*|info\|*)
        level="${line%%|*}"; line="${line#*|}"
        title="${line%%|*}"; line="${line#*|}"
        sentence="${line%%|*}"
        fix="${line#*|}"
        case "$level" in
          fix)  crit "$sentence"; add_finding "CRIT" "$title" "$sentence" "$fix" ;;
          warn) warn "$sentence"; add_finding "WARN" "$title" "$sentence" "$fix" ;;
          ok)   ok "$sentence" ;;
          *)    info "$sentence" ;;
        esac
        ;;
    esac
  done <<EOF
$output
EOF
}

# Whether HOST reaches this OneUptime from the computer this script runs on,
# as a browser here sees it: curl, with this computer's DNS and the
# certificate authorities it trusts.
check_address_from_here() {
  local host="$1" protocol="$2" proof="$3"
  local base="${protocol}://${host}"
  local url="${base}/"

  if ! command -v curl >/dev/null 2>&1; then
    info "curl is not installed on this computer, so ${base} was not opened from here."
    return
  fi

  if [ -n "$proof" ]; then
    url="${base}/status-page-api/custom-domain-readiness/${proof}"
  fi

  local out status code message
  out=$(curl -sS -o /dev/null --connect-timeout "$EXTERNAL_CONNECT_TIMEOUT" \
    --max-time "$EXTERNAL_MAX_TIME" -w 'HTTP_CODE=%{http_code}' "$url" 2>&1)
  status=$?
  code=$(printf '%s' "$out" | sed -n 's/.*HTTP_CODE=\([0-9][0-9]*\).*/\1/p' | tail -n1)
  message=$(printf '%s\n' "$out" | sed -n 's/^curl: ([0-9]*) //p' | head -n1 | cut -c1-200)

  local dns_fix="If people elsewhere can open it, this computer's DNS differs. If not, create a DNS record for the host that points at the external address of the load balancer or ingress people reach OneUptime through."
  local reach_fix="Check that the load balancer or ingress for ${host} accepts connections on its port from the internet, and that nothing between blocks it."

  case "$status" in
    0)
      if [ -z "$proof" ] && [ "$protocol" = "https" ]; then
        ok "From this computer, ${base} answers (HTTP ${code}), with a certificate this computer trusts."
      elif [ -z "$proof" ]; then
        ok "From this computer, ${base} answers (HTTP ${code})."
      elif [ "$code" = "200" ]; then
        ok "From this computer, ${base} reaches this OneUptime."
      else
        crit "From this computer, ${base} answers (HTTP ${code}), but not as this OneUptime."
        add_finding "CRIT" "Address" \
          "From this computer, ${base} answers (HTTP ${code}), but not as this OneUptime, so people who open it do not reach this installation." \
          "Point ${host} at the external address of the load balancer or ingress people reach this OneUptime through, and check that it passes every request for ${host} on to OneUptime."
      fi
      ;;
    6)
      warn "From this computer, ${host} does not resolve."
      add_finding "WARN" "Address" "From this computer, ${host} does not resolve." "$dns_fix"
      ;;
    7)
      warn "From this computer, nothing answers at ${base} (${message:-connection refused})."
      add_finding "WARN" "Address" "From this computer, nothing answers at ${base} (${message:-connection refused})." "$reach_fix"
      ;;
    28)
      warn "From this computer, ${base} did not answer within ${EXTERNAL_MAX_TIME} seconds."
      add_finding "WARN" "Address" "From this computer, ${base} did not answer within ${EXTERNAL_MAX_TIME} seconds." "$reach_fix"
      ;;
    35|51|53|54|58|59|60|77|80|82|83|90|91)
      crit "From this computer, the certificate of ${base} is refused: ${message:-curl could not set up HTTPS}"
      add_finding "CRIT" "HTTPS" \
        "From this computer, the certificate of ${base} is refused (${message:-curl could not set up HTTPS}), so browsers here warn about it." \
        "With cert-manager, kubectl describe certificate -A shows why it was not issued or renewed. With ssl.provision, the worker and app pod logs say why: look for CoreSSL."
      ;;
    *)
      warn "From this computer, ${base} could not be opened (${message:-curl exit ${status}})."
      add_finding "WARN" "Address" "From this computer, ${base} could not be opened (${message:-curl exit ${status}})." "$reach_fix"
      ;;
  esac
}

check_external_address() {
  section "The address people open"
  local pod
  pod=$(first_ready_pod "app=${RELEASE}-app")
  if [ -z "$pod" ]; then
    info "No running app pod, so the address people open was not checked."
    return
  fi

  local output
  output=$(kc_exec "$pod" node -e "$EXTERNAL_ADDRESS_SCRIPT" "$SERVER_ADDRESS_PROOF")
  if [ -z "$output" ]; then
    info "Could not run node in $pod; skipping the address check."
    return
  fi

  EXTERNAL_HOST=""
  EXTERNAL_PROTOCOL=""
  report_external_address "$output"

  # Only a host name, or an address in brackets, with a port: nothing else reaches curl.
  case "$EXTERNAL_PROTOCOL" in
    http|https) ;;
    *) return ;;
  esac
  if printf '%s' "$EXTERNAL_HOST" | grep -Eq '^(\[[0-9A-Fa-f:.]+\]|[A-Za-z0-9.-]+)(:[0-9]{1,5})?$'; then
    check_address_from_here "$EXTERNAL_HOST" "$EXTERNAL_PROTOCOL" "$SERVER_ADDRESS_PROOF"
  fi
}

# ---------------------------------------------------------------------------
# Summary
# ---------------------------------------------------------------------------

print_summary() {
  echo
  echo "${C_BOLD}========================================================================${C_RST}"
  echo "${C_BOLD}  SUMMARY${C_RST}"
  echo "${C_BOLD}========================================================================${C_RST}"

  local n_crit=0 n_warn=0 n_info=0
  local idx
  for idx in "${FINDINGS[@]}"; do
    case "$idx" in
      CRIT\|*) n_crit=$((n_crit+1)) ;;
      WARN\|*) n_warn=$((n_warn+1)) ;;
      INFO\|*) n_info=$((n_info+1)) ;;
    esac
  done

  printf "  ${C_RED}critical${C_RST} : %d\n" "$n_crit"
  printf "  ${C_YEL}warning${C_RST}  : %d\n" "$n_warn"
  printf "  ${C_DIM}info${C_RST}     : %d\n" "$n_info"

  if [ ${#FINDINGS[@]} -eq 0 ]; then
    echo
    echo "${C_GRN}No issues detected by automated checks.${C_RST}"
    echo
    echo "If the customer is still seeing performance problems, gather:"
    echo "  - the specific page/API that's slow + timestamp"
    echo "  - browser DevTools Network tab waterfall"
    echo "  - this report file ($REPORT_FILE)"
    return
  fi

  local sev_order="CRIT WARN INFO"
  local sev_label
  for sev in $sev_order; do
    case "$sev" in
      CRIT) sev_label="${C_RED}CRITICAL${C_RST}" ;;
      WARN) sev_label="${C_YEL}WARNING${C_RST}"  ;;
      INFO) sev_label="${C_DIM}INFO${C_RST}"     ;;
    esac
    local n=0
    for f in "${FINDINGS[@]}"; do
      [ "${f%%|*}" = "$sev" ] && n=$((n+1))
    done
    [ "$n" -eq 0 ] && continue
    echo
    echo "${C_BOLD}-- ${sev_label} (${n}) --${C_RST}"
    local i=1
    for f in "${FINDINGS[@]}"; do
      [ "${f%%|*}" = "$sev" ] || continue
      # Split: SEV|COMP|MSG|ACTION
      local rest="${f#*|}"
      local comp="${rest%%|*}"
      rest="${rest#*|}"
      local msg="${rest%%|*}"
      local action="${rest#*|}"
      printf "\n  ${C_BOLD}%d. [%s]${C_RST} %s\n" "$i" "$comp" "$msg"
      printf "     ${C_DIM}action:${C_RST} %s\n" "$action"
      i=$((i+1))
    done
  done

  echo
  echo "${C_BOLD}========================================================================${C_RST}"
  echo "${C_BOLD}  NEXT STEPS${C_RST}"
  echo "${C_BOLD}========================================================================${C_RST}"
  echo
  echo "1. Address ${C_RED}CRITICAL${C_RST} findings first — they cause data loss or outages."
  echo "2. Most changes are made in your helm values.yaml, then:"
  echo "     helm upgrade ${RELEASE} oneuptime/oneuptime -n ${NAMESPACE} -f values.yaml"
  echo "3. After each change, re-run this script to confirm the issue is gone:"
  echo "     ./diagnose.sh -n ${NAMESPACE} -r ${RELEASE}"
  echo "4. If issues persist, attach ${REPORT_FILE}"
  echo "   to a support ticket at https://oneuptime.com/support"
}

# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

# Sourced by its tests (Tests/Ops/DiagnoseServerFindings.test.js): the functions only.
if [ "${DIAGNOSE_SOURCE_ONLY:-}" = "1" ]; then
  return 0 2>/dev/null || exit 0
fi

discover
check_pod_health
check_encryption_secret_logs
check_chart_findings
check_server_findings
check_external_address
check_resources
check_postgres
check_clickhouse
check_valkey
check_storage
check_logs
check_autoscaling
check_gateway_address
check_routing
check_gateway_routes
check_ingress
print_summary
