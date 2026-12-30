#!/usr/bin/env bash
#
# OneUptime Proxmox Agent — Diagnostic ("doctor")
# ------------------------------------------------
# Run this on the machine where the agent is installed (docker compose,
# optionally wrapped by the systemd unit). It explains the #1 confusing
# failure mode: the cluster shows "Disconnected" in OneUptime and no metrics
# are ingested, yet the containers look healthy.
#
# Why that happens: the agent ships telemetry to `<url>/otlp/v1/*` with the
# ingestion key in the `x-oneuptime-token` header. If that key is missing,
# malformed, unknown or expired, the OTLP endpoints answer 401 (422 for a
# disabled key or a browser key). Neither is retryable, so the collector drops
# every batch and logs one "Exporting failed" line per batch, which is easy to
# miss while the container keeps running, and the cluster never flips to
# "connected" because connection status is driven purely by telemetry
# actually arriving. (Servers older than mid-2026 answered 200 instead and
# dropped the data without telling the collector at all.)
#
# How it gets a definitive answer: from inside the agent container's network
# namespace it calls `GET <url>/otlp/v1/validate`, a validation endpoint that
# judges the key alone (200 valid / 401 unknown, disabled or expired) and
# names its type, so a browser key, which validates but which ingest refuses
# from a collector, is caught too. On older servers that lack it, it falls
# back to `POST <url>/fluentd/v1/logs`, which runs the SAME auth but is NOT
# an /otlp path, so even a server that old answers a bad token with
# `400 Invalid service token` there (a current one answers 401/422).
#
# Usage:
#   ./troubleshoot.sh [-d INSTALL_DIR] [--skip-egress] [--curl-image IMG] [--no-color]
#
# Defaults: INSTALL_DIR=/opt/oneuptime-proxmox-agent
#
# Requires: docker (required). The collector image is distroless (no shell,
# no curl), so the network probes run a small curl image as a sibling
# container sharing the agent's network namespace — the exact path the
# collector itself uses.

set -uo pipefail

# ----------------------------------------------------------------------------
# Config / args
# ----------------------------------------------------------------------------
DIR="/opt/oneuptime-proxmox-agent"
SKIP_EGRESS=0
CURL_IMAGE="curlimages/curl:8.22.0@sha256:58adaa4e8dca9c988bae2aba4ab3434a0bb2da16bbe3f92dec39ec7785166777"
USE_COLOR=1
AGENT_CONTAINER="oneuptime-proxmox-agent"
EXPORTER_CONTAINER="oneuptime-pve-exporter"
# Picks the node the collector reads the cluster from (agent 0.161.2 and later).
FAILOVER_CONTAINER="oneuptime-pve-api-failover"
FAILOVER_TARGET_FILE="/run/oneuptime/pve-api/target.json"

while [ $# -gt 0 ]; do
  case "$1" in
    -d|--dir)      DIR="${2:-}"; shift 2 ;;
    --skip-egress) SKIP_EGRESS=1; shift ;;
    --curl-image)  CURL_IMAGE="${2:-}"; shift 2 ;;
    --no-color)    USE_COLOR=0; shift ;;
    -h|--help)
      grep '^#' "$0" | sed 's/^# \{0,1\}//' | sed -n '2,38p'
      exit 0 ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done

# ----------------------------------------------------------------------------
# Pretty printing
# ----------------------------------------------------------------------------
if [ "$USE_COLOR" = 1 ] && [ -t 1 ]; then
  C_RED=$'\033[31m'; C_GRN=$'\033[32m'; C_YEL=$'\033[33m'; C_BLU=$'\033[36m'
  C_BOLD=$'\033[1m'; C_DIM=$'\033[2m'; C_OFF=$'\033[0m'
else
  C_RED=""; C_GRN=""; C_YEL=""; C_BLU=""; C_BOLD=""; C_DIM=""; C_OFF=""
fi

FAIL_COUNT=0
WARN_COUNT=0
declare -a FINDINGS=()

section() { printf "\n%s── %s ──%s\n" "$C_BOLD" "$1" "$C_OFF"; }
pass()    { printf "  %s✔%s %s\n" "$C_GRN" "$C_OFF" "$1"; }
warn()    { printf "  %s▲%s %s\n" "$C_YEL" "$C_OFF" "$1"; WARN_COUNT=$((WARN_COUNT+1)); }
fail()    { printf "  %s✗%s %s\n" "$C_RED" "$C_OFF" "$1"; FAIL_COUNT=$((FAIL_COUNT+1)); }
info()    { printf "  %s•%s %s\n" "$C_BLU" "$C_OFF" "$1"; }
detail()  { printf "    %s%s%s\n" "$C_DIM" "$1" "$C_OFF"; }
add_finding() { FINDINGS+=("$1"); }

# ----------------------------------------------------------------------------
# Helpers
# ----------------------------------------------------------------------------
CONFIG_FILE="$DIR/otel-collector-config.yaml"
ENV_FILE="$DIR/.env"

# Read one variable from .env the way Docker Compose v2 does (the same rules
# install.sh writes by): the last assignment wins, single-quoted values are
# literal, double-quoted values undo \\ \" and $$, and an unquoted value
# stops at " #" and is trimmed. Without this a quoted URL or key would be
# probed with its quotes still on.
dotenv_get() {
  local name="$1" file="$2" raw="" value="" rest="" ch=""
  raw=$(grep "^[[:space:]]*$name=" "$file" 2>/dev/null | tail -1) || true
  [ -n "$raw" ] || return 0
  value="${raw#*=}"
  case "$value" in
    \'*\'*)
      value="${value#\'}"
      value="${value%%\'*}"
      ;;
    \"*\"*)
      value="${value#\"}"
      rest="$value"
      value=""
      while [ -n "$rest" ]; do
        ch="${rest:0:1}"
        if [ "$ch" = '\' ] && [ -n "${rest:1:1}" ] && [ "${rest:1:1}" != '$' ]; then
          value="$value${rest:1:1}"
          rest="${rest:2}"
        elif [ "$ch" = '$' ] && [ "${rest:1:1}" = '$' ]; then
          value="$value\$"
          rest="${rest:2}"
        elif [ "$ch" = '"' ]; then
          break
        else
          value="$value$ch"
          rest="${rest:1}"
        fi
      done
      ;;
    *)
      value="${value%% #*}"
      value="${value#"${value%%[![:space:]]*}"}"
      value="${value%"${value##*[![:space:]]}"}"
      value="${value//\$\$/\$}"
      ;;
  esac
  printf '%s' "$value"
}

# service_container <compose service> <.env variable> <default name>: the
# container that service of this directory runs as, whatever it is named: the
# one Compose says, else the name .env gives it (install.sh writes one for
# each), else the default.
service_container() {
  local name="" cid="" found=""
  name=$(dotenv_get "$2" "$ENV_FILE")
  cid=$(cd "$DIR" 2>/dev/null && docker compose ps -a -q "$1" 2>/dev/null | head -1)
  if [ -n "$cid" ]; then
    found=$(docker inspect -f '{{.Name}}' "$cid" 2>/dev/null | sed 's#^/##')
    [ -n "$found" ] && name="$found"
  fi
  printf '%s' "${name:-$3}"
}

# Read an env var as the running container actually sees it (compose defaults
# included). Falls back to the .env file when the container isn't running.
agent_env() {
  local v=""
  v=$(docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$AGENT_CONTAINER" 2>/dev/null \
        | sed -n "s/^$1=//p" | head -1)
  if [ -z "$v" ] && [ -f "$ENV_FILE" ]; then
    v=$(dotenv_get "$1" "$ENV_FILE")
  fi
  printf '%s' "$v"
}

# Globals populated by agent_netns_req()
RESP_CODE=""; RESP_EXIT=""; RESP_BODY=""

# Make an HTTP request ($1=GET|POST, $2=url, $3=token or "") from INSIDE the
# agent container's network namespace, so it follows the collector's real
# path: compose network, DNS, proxy, firewall, TLS. The collector image is
# distroless, so we run a sibling curl container with --network container:.
agent_netns_req() {
  local method="$1" url="$2" token="$3"
  RESP_CODE=""; RESP_EXIT=""; RESP_BODY=""
  local -a args=(-sS -m 15 -w $'\nOUSTATUS:%{http_code}' -X "$method")
  [ -n "$token" ] && args+=(-H @-)
  [ "$method" = "POST" ] && args+=(-H "Content-Type: application/json" --data '{}')
  args+=("$url")
  local raw=""
  if [ -n "$token" ]; then
    if [ "${AGENT_RUNNING:-0}" = 1 ]; then
      raw=$(set +o pipefail; printf 'x-oneuptime-token: %s\n' "$token" | docker run --rm -i --network "container:$AGENT_CONTAINER" "$CURL_IMAGE" "${args[@]}" 2>&1)
    else
      raw=$(set +o pipefail; printf 'x-oneuptime-token: %s\n' "$token" | docker run --rm -i "$CURL_IMAGE" "${args[@]}" 2>&1)
    fi
  else
    if [ "${AGENT_RUNNING:-0}" = 1 ]; then
      raw=$(docker run --rm --network "container:$AGENT_CONTAINER" "$CURL_IMAGE" "${args[@]}" 2>&1)
    else
      raw=$(docker run --rm "$CURL_IMAGE" "${args[@]}" 2>&1)
    fi
  fi
  RESP_EXIT=$?
  RESP_CODE=$(printf '%s\n' "$raw" | sed -n 's/^OUSTATUS:\([0-9]\{3\}\).*/\1/p' | head -1)
  RESP_BODY=$(printf '%s\n' "$raw" | sed '/^OUSTATUS:/,$d' | head -c 1000)
  [ -z "$RESP_CODE" ] && RESP_CODE="000"
}

# A hard connectivity failure (no HTTP response at all).
is_conn_fail() { [ "$RESP_CODE" = "000" ] || [ "${RESP_EXIT:-1}" != "0" ]; }

# ============================================================================
printf "%s%sOneUptime Proxmox Agent — Diagnostic%s\n" "$C_BOLD" "$C_BLU" "$C_OFF"
printf "%sInstall dir:%s %s\n" "$C_DIM" "$C_OFF" "$DIR"

# ----------------------------------------------------------------------------
section "1. Runtime"
# ----------------------------------------------------------------------------
if ! command -v docker >/dev/null 2>&1; then
  fail "docker not found on PATH. The agent runs in Docker — install it / run this on the agent machine."
  exit 1
fi
if ! docker info >/dev/null 2>&1; then
  fail "Docker daemon unreachable (permissions?). Try sudo, or add your user to the docker group."
  exit 1
fi
pass "Docker daemon reachable"

if [ -d "$DIR" ] && [ -f "$DIR/docker-compose.yml" ]; then
  pass "Install dir '$DIR' exists (compose install)"
  # A second agent on this machine has container names of its own
  # (README.md, "Monitoring several clusters"): the ones install.sh writes to .env, which
  # docker-compose.yml reads. Each is the one Compose says this directory
  # runs, else .env's, else the default.
  AGENT_CONTAINER=$(service_container oneuptime-proxmox-agent PROXMOX_AGENT_CONTAINER_NAME "$AGENT_CONTAINER")
  EXPORTER_CONTAINER=$(service_container pve-exporter PROXMOX_PVE_EXPORTER_CONTAINER_NAME "$EXPORTER_CONTAINER")
  FAILOVER_CONTAINER=$(service_container pve-api-failover PROXMOX_PVE_API_FAILOVER_CONTAINER_NAME "$FAILOVER_CONTAINER")
else
  warn "No compose install at '$DIR' — re-run with -d <dir> if you installed elsewhere."
fi

# systemd wrapper (optional — it only wraps docker compose).
if command -v systemctl >/dev/null 2>&1; then
  SYSD=$(systemctl is-active oneuptime-proxmox-agent 2>/dev/null || true)
  [ "$SYSD" = "active" ] && info "systemd unit oneuptime-proxmox-agent is active."
fi

AGENT_RUNNING=0
STATE=$(docker inspect -f '{{.State.Status}} restarting={{.State.Restarting}} restarts={{.RestartCount}}' "$AGENT_CONTAINER" 2>/dev/null)
if [ -z "$STATE" ]; then
  fail "Container '$AGENT_CONTAINER' does not exist."
  add_finding "The agent container isn't created. Start it: cd $DIR && docker compose up -d"
elif printf '%s' "$STATE" | grep -q '^running restarting=false'; then
  pass "Container '$AGENT_CONTAINER' is running ($STATE)"
  AGENT_RUNNING=1
else
  fail "Container '$AGENT_CONTAINER' is NOT healthy: $STATE"
  add_finding "The agent container is not running (state: $STATE). A restart loop usually means a config error — check: docker logs $AGENT_CONTAINER"
fi

# Bundled exporter (only when the pve-exporter compose profile is enabled).
EXPORTER_BUNDLED=0
EXP_STATE=$(docker inspect -f '{{.State.Status}}' "$EXPORTER_CONTAINER" 2>/dev/null)
if [ -n "$EXP_STATE" ]; then
  EXPORTER_BUNDLED=1
  if [ "$EXP_STATE" = "running" ]; then
    pass "Bundled exporter '$EXPORTER_CONTAINER' is running"
  else
    fail "Bundled exporter '$EXPORTER_CONTAINER' is NOT running (state: $EXP_STATE)"
    add_finding "The bundled pve-exporter container is down — the agent has nothing to scrape. Check: docker logs $EXPORTER_CONTAINER"
  fi
else
  info "No bundled exporter container — assuming an external pve-exporter (PVE_EXPORTER_URL)."
fi

# The node failover container: it checks PVE_HOST, then each node of
# PVE_NODES, and tells the collector which node to read the cluster from.
FAILOVER_RUNNING=0
FO_STATE=$(docker inspect -f '{{.State.Status}}' "$FAILOVER_CONTAINER" 2>/dev/null)
if [ -z "$FO_STATE" ]; then
  warn "No '$FAILOVER_CONTAINER' container — an agent from before 0.161.2 reads the cluster from PVE_HOST alone, and goes blind when that node goes down."
  add_finding "Upgrade the agent so it reads the cluster from another node of PVE_NODES when PVE_HOST's goes down: re-run install.sh (or download docker-compose.yml and otel-collector-config.yaml again and run docker compose up -d)."
elif [ "$FO_STATE" = "running" ]; then
  pass "Node failover '$FAILOVER_CONTAINER' is running"
  FAILOVER_RUNNING=1
else
  fail "Node failover '$FAILOVER_CONTAINER' is NOT running (state: $FO_STATE)"
  add_finding "The failover container is down, so the collector keeps the last node it was told to read the cluster from (none after a restart). Check: docker logs $FAILOVER_CONTAINER"
fi

# ----------------------------------------------------------------------------
section "2. pve-exporter reachability"
# ----------------------------------------------------------------------------
PVE_EXPORTER_URL=$(agent_env PVE_EXPORTER_URL)
[ -z "$PVE_EXPORTER_URL" ] && PVE_EXPORTER_URL="pve-exporter:9221"
PVE_HOST=$(agent_env PVE_HOST)
EXPORTER_OK=0

if [ -z "$PVE_HOST" ]; then
  fail "PVE_HOST is not set — the exporter doesn't know which Proxmox VE API host to query."
  add_finding "Set PVE_HOST in $ENV_FILE to any node of the cluster (e.g. 192.168.1.10) and restart: docker compose up -d"
else
  info "Exporter: $PVE_EXPORTER_URL  →  Proxmox VE API host: $PVE_HOST"
  # The localhost trap: inside the agent container, localhost is the agent
  # itself — it can never reach an exporter running on this machine.
  case "$PVE_EXPORTER_URL" in
    localhost:*|127.0.0.1:*)
      fail "PVE_EXPORTER_URL is '$PVE_EXPORTER_URL' — inside the agent container that is the agent itself, not this machine."
      add_finding "PVE_EXPORTER_URL must be reachable from a container: use the host's LAN IP or DNS name (or host.docker.internal on Docker Desktop), never localhost." ;;
  esac

  # The node the collector reads the cluster from: the failover container's
  # choice (PVE_HOST while its API answers), or PVE_HOST on an older agent.
  CLUSTER_TARGET="$PVE_HOST"
  if [ "$FAILOVER_RUNNING" = 1 ]; then
    CHOSEN=$(docker exec "$FAILOVER_CONTAINER" cat "$FAILOVER_TARGET_FILE" 2>/dev/null \
      | sed -n 's/.*"targets":\["\([^"]*\)"\].*/\1/p' | head -1)
    if [ -z "$CHOSEN" ]; then
      fail "The failover container has not chosen a node — the collector has no node to read the cluster from."
      detail "$(docker logs --tail 2 "$FAILOVER_CONTAINER" 2>&1 | tr '\n' ' ' | head -c 300)"
      add_finding "No node to read the cluster from yet. Check PVE_HOST and PVE_NODES in $ENV_FILE, and why the failover container chose none: docker logs $FAILOVER_CONTAINER"
    elif [ "$CHOSEN" = "$PVE_HOST" ]; then
      pass "The collector reads the cluster from PVE_HOST ($PVE_HOST)."
    else
      warn "The collector reads the cluster from $CHOSEN: PVE_HOST ($PVE_HOST) does not answer, or is not part of the quorate cluster."
      detail "$(docker logs --tail 1 "$FAILOVER_CONTAINER" 2>&1 | head -c 300)"
      add_finding "PVE_HOST ($PVE_HOST) does not answer the agent, so it reads the cluster from $CHOSEN instead and monitoring goes on. Check that node, or set PVE_HOST in $ENV_FILE to a node that is up and run docker compose up -d."
      CLUSTER_TARGET="$CHOSEN"
    fi
  fi

  # Scrape exactly what the collector scrapes, from the collector's netns:
  # the cluster collectors once, at the node it reads the cluster from.
  SCRAPE_URL="http://${PVE_EXPORTER_URL}/pve?target=${CLUSTER_TARGET}&cluster=1&node=0"
  if [ "$AGENT_RUNNING" = 1 ]; then
    SCRAPE_OUT=$(docker run --rm --network "container:$AGENT_CONTAINER" "$CURL_IMAGE" -sS -m 30 "$SCRAPE_URL" 2>&1)
  else
    SCRAPE_OUT=$(docker run --rm "$CURL_IMAGE" -sS -m 30 "$SCRAPE_URL" 2>&1)
  fi
  SCRAPE_EXIT=$?
  PVE_SERIES=$(printf '%s\n' "$SCRAPE_OUT" | grep -c '^pve_' 2>/dev/null || true)
  if [ "$SCRAPE_EXIT" != "0" ]; then
    fail "Cannot reach the exporter at $PVE_EXPORTER_URL from the agent's network."
    detail "curl: $(printf '%s' "$SCRAPE_OUT" | tr '\n' ' ' | head -c 200)"
    add_finding "The collector cannot scrape $PVE_EXPORTER_URL. If you run your own exporter, verify the address is container-reachable; if you meant the bundled one, set COMPOSE_PROFILES=pve-exporter and restart."
  elif printf '%s\n' "$SCRAPE_OUT" | grep -q '^pve_up'; then
    pass "Exporter scrape OK — $PVE_SERIES pve_* series (pve_up present)."
    EXPORTER_OK=1
  elif [ "${PVE_SERIES:-0}" -gt 0 ] 2>/dev/null; then
    warn "Exporter answered with $PVE_SERIES pve_* series but no pve_up — partial scrape; check the exporter logs."
    EXPORTER_OK=1
  else
    fail "Exporter answered but returned ZERO pve_* series — it cannot read the Proxmox VE API."
    detail "Response head: $(printf '%s' "$SCRAPE_OUT" | head -c 200)"
    add_finding "The exporter reaches no PVE data: the API token is wrong or under-privileged. Check PVE_API_TOKEN_ID (user@realm!tokenname) / PVE_API_TOKEN_SECRET, and that the PVEAuditor role is granted on path / to the token and to its user (a privilege-separated token only gets the permissions its user also has)."
    if [ "$EXPORTER_BUNDLED" = 1 ]; then
      AUTHERR=$(docker logs --tail 50 "$EXPORTER_CONTAINER" 2>&1 | grep -iE '401|595|auth|permission|denied' | tail -3)
      if [ -n "$AUTHERR" ]; then
        warn "Exporter log shows auth errors:"
        printf '%s\n' "$AUTHERR" | while read -r l; do detail "$(printf '%s' "$l" | head -c 160)"; done
      fi
    fi
  fi

  # The node collectors (start-on-boot, which Guest Down reads, replication
  # and the subscription), once per node in PVE_NODES: the exporter reads
  # them only for the node it queries. docker-compose.yml defaults the list
  # to PVE_HOST alone.
  PVE_NODES=$(agent_env PVE_NODES)
  [ -z "$PVE_NODES" ] && PVE_NODES="[$PVE_HOST]"
  case "$PVE_NODES" in
    \[*\])
      NODE_LIST=$(printf '%s' "$PVE_NODES" | sed 's/^\[//; s/\]$//' | tr ',' '\n' \
        | sed "s/^[[:space:]\"']*//; s/[[:space:]\"']*\$//" | grep -v '^$')
      NODES_LISTED=$(printf '%s\n' "$NODE_LIST" | grep -c . || true)
      for NODE in $NODE_LIST; do
        NODE_URL="http://${PVE_EXPORTER_URL}/pve?target=${NODE}&cluster=0&node=1"
        if [ "$AGENT_RUNNING" = 1 ]; then
          NODE_OUT=$(docker run --rm --network "container:$AGENT_CONTAINER" "$CURL_IMAGE" -sS -m 30 "$NODE_URL" 2>&1)
        else
          NODE_OUT=$(docker run --rm "$CURL_IMAGE" -sS -m 30 "$NODE_URL" 2>&1)
        fi
        NODE_EXIT=$?
        if [ "$NODE_EXIT" = 0 ] && printf '%s\n' "$NODE_OUT" | grep -q 'pve_'; then
          pass "Node $NODE answers the node collectors (start-on-boot, replication)."
        else
          warn "Node $NODE does not answer the node collectors — its guests' start-on-boot and its replication jobs are missing."
          detail "Response head: $(printf '%s' "$NODE_OUT" | tr '\n' ' ' | head -c 200)"
          add_finding "The exporter cannot read node $NODE (PVE_NODES). Use the node's own address, one the exporter can reach on port 8006, and check the token's PVEAuditor role on path /."
        fi
      done
      # The cluster scrape lists every node once (pve_node_info).
      NODES_IN_CLUSTER=$(printf '%s\n' "$SCRAPE_OUT" | grep -c '^pve_node_info{' || true)
      if [ "${NODES_IN_CLUSTER:-0}" -gt "${NODES_LISTED:-0}" ] 2>/dev/null; then
        warn "The cluster has $NODES_IN_CLUSTER nodes but PVE_NODES lists $NODES_LISTED — Guest Down and Replication Failing never see the guests and jobs of the others."
        add_finding "List every node's own address in PVE_NODES in $ENV_FILE, e.g. PVE_NODES=[192.168.1.10,192.168.1.11,192.168.1.12], and restart: docker compose up -d"
      fi
      ;;
    *)
      fail "PVE_NODES is '$PVE_NODES' — not a list in square brackets, so the collector refuses to start."
      add_finding "Write PVE_NODES in $ENV_FILE as a comma-separated list in square brackets, e.g. PVE_NODES=[192.168.1.10,192.168.1.11], and restart: docker compose up -d"
      ;;
  esac
fi

# ----------------------------------------------------------------------------
section "3. Cluster-name stamping"
# ----------------------------------------------------------------------------
# A missing proxmox.cluster.name is the exact analog of the Kubernetes agent's
# "no k8s.cluster.name ⇒ the cluster never connects" failure: discovery keys
# on that resource attribute, so without it metrics ingest into the project
# but no Proxmox cluster ever appears.
CLUSTER_NAME=$(agent_env PROXMOX_CLUSTER_NAME)
CLUSTER_NAME_OK=0
if [ -n "$CLUSTER_NAME" ]; then
  info "Reporting as cluster name: '${C_BOLD}${CLUSTER_NAME}${C_OFF}'  (this is the proxmox.cluster.name OneUptime keys on)"
  detail "If this differs from a previous install, OneUptime shows a NEW cluster entry; the old one stays 'Disconnected'."
  CLUSTER_NAME_OK=1
else
  fail "PROXMOX_CLUSTER_NAME is empty — without it no Proxmox cluster registers in OneUptime."
  add_finding "Set PROXMOX_CLUSTER_NAME in $ENV_FILE and restart the agent. Discovery keys on the proxmox.cluster.name resource attribute it feeds."
fi
if [ -f "$CONFIG_FILE" ]; then
  if grep -q 'proxmox.cluster.name' "$CONFIG_FILE"; then
    pass "Collector config stamps the proxmox.cluster.name resource attribute."
  else
    fail "Collector config has NO proxmox.cluster.name resource processor — metrics will not attribute to a cluster."
    add_finding "The resource processor stamping proxmox.cluster.name was removed from $CONFIG_FILE. Restore the shipped config."
  fi
else
  warn "Config file $CONFIG_FILE not found — skipping the config check (custom install dir? re-run with -d)."
fi

# ----------------------------------------------------------------------------
section "4. Ingestion token (shape)"
# ----------------------------------------------------------------------------
TOKEN=$(agent_env ONEUPTIME_INGESTION_KEY)
if [ -z "$TOKEN" ]; then
  TOKEN=$(agent_env ONEUPTIME_TELEMETRY_INGESTION_KEY)
fi
TOKEN_SHAPE_OK=0; TOKEN_HAS_WS=0
UUID_RE='^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$'
if [ -z "$TOKEN" ]; then
  fail "ONEUPTIME_INGESTION_KEY is not set."
  add_finding "Set ONEUPTIME_INGESTION_KEY in $ENV_FILE (Project Settings → Telemetry Ingestion Keys) and restart the agent."
else
  TRIMMED=$(printf '%s' "$TOKEN" | tr -d '[:space:]')
  MASK="${TRIMMED:0:8}…${TRIMMED: -4}"
  if [ "$TOKEN" != "$TRIMMED" ]; then
    fail "Token contains whitespace — the collector sends it literally, so OneUptime can't match it."
    add_finding "ONEUPTIME_INGESTION_KEY has stray whitespace in $ENV_FILE. Re-paste it cleanly and restart the agent."
    TOKEN_HAS_WS=1
  fi
  TOKEN="$TRIMMED"
  if [[ "$TRIMMED" =~ $UUID_RE ]]; then
    if [ "$TOKEN_HAS_WS" = 1 ]; then
      info "Underlying value (trimmed) IS a valid UUID ($MASK) — only the stray whitespace needs fixing."
    else
      pass "Token present and well-formed (UUID): $MASK"
      detail "Compare this against a *live* key under Project Settings → Telemetry Ingestion Keys."
      TOKEN_SHAPE_OK=1
    fi
  else
    fail "Token is not a valid UUID: '${MASK}' (len=${#TRIMMED})"
    add_finding "The ingestion key is not a UUID, so OneUptime can never resolve it (every export is refused with 401). Set a real Telemetry Ingestion Key."
  fi
fi

# ----------------------------------------------------------------------------
section "5. Collector health & self-metrics"
# ----------------------------------------------------------------------------
# The collector serves its own metrics on localhost:8888 inside the container
# (default internal telemetry) — reachable only from its network namespace.
SENT="?"; FAILED="?"; ACCEPTED="?"
if [ "$AGENT_RUNNING" = 1 ]; then
  SELF=$(docker run --rm --network "container:$AGENT_CONTAINER" "$CURL_IMAGE" -sS -m 5 "http://127.0.0.1:8888/metrics" 2>/dev/null)
  if [ -n "$SELF" ]; then
    ACCEPTED=$(printf '%s\n' "$SELF" | awk '/^otelcol_receiver_accepted_metric_points/{s+=$2} END{if(s=="")print "0"; else printf "%d", s}')
    SENT=$(printf '%s\n' "$SELF" | awk '/^otelcol_exporter_sent_metric_points/{s+=$2} END{if(s=="")print "0"; else printf "%d", s}')
    FAILED=$(printf '%s\n' "$SELF" | awk '/^otelcol_exporter_send_failed_/{s+=$2} END{if(s=="")print "0"; else printf "%d", s}')
    info "Collector self-metrics: accepted=$ACCEPTED  sent=$SENT  send_failed=$FAILED"
    if [ "${FAILED:-0}" -gt 0 ] 2>/dev/null; then
      fail "Collector reports send_failed > 0 → exports are failing (a refused key, or network/URL/TLS)."
      add_finding "Collector send_failed=$FAILED. The collector cannot deliver to OneUptime — the next section tells a refused ingestion key (401/422) apart from an egress/DNS/TLS/firewall problem."
    elif [ "${ACCEPTED:-0}" -eq 0 ] 2>/dev/null; then
      warn "No datapoints accepted yet — the scrape is failing (see Section 2) or the collector started <30s ago."
    elif [ "${SENT:-0}" -gt 0 ] 2>/dev/null; then
      pass "Bytes are leaving the collector and the server is returning 2xx."
      detail "NOTE: servers older than mid-2026 answered 2xx even for a bad key. The token probe below settles it."
    fi
  else
    warn "Couldn't scrape collector self-metrics (:8888) — skipping (telemetry address may be customized)."
  fi
else
  warn "Agent container not running — skipping self-metrics."
fi

# ----------------------------------------------------------------------------
section "6. Egress + DEFINITIVE token check"
# ----------------------------------------------------------------------------
# A refused key shows up agent-side only as "Exporting failed" log lines. From
# the agent's own network namespace we ask OneUptime's validation endpoint for
# the verdict:
#   GET /otlp/v1/validate  → 200 {valid:true, keyType} | 401 {valid:false}
#   (a Browser key validates, but ingest refuses it from a collector with 422)
# Older servers without that endpoint (404) fall back to:
#   POST /otlp/v1/metrics → 401/422 means the key is refused; any other answer
#                           proves reachability only, because servers that
#                           predate the endpoint answer 2xx whatever the key
#   POST /fluentd/v1/logs → a bad token gets 400 "Invalid service token" from
#                           a server that old (401/422 from a current one)
TOKEN_VERDICT="UNKNOWN"   # UNKNOWN | VALID | INVALID | INCONCLUSIVE
EGRESS="UNKNOWN"          # UNKNOWN | OK | FAIL | SKIPPED

BASE_URL=$(agent_env ONEUPTIME_URL)
BASE_URL="${BASE_URL%/}"

egress_fail_finding() {
  fail "Cannot reach $1 from the agent's network (curl exit ${RESP_EXIT:-?})."
  local e; e=$(printf '%s' "$RESP_BODY" | tr '\n' ' ' | head -c 200)
  [ -n "$e" ] && detail "curl: $e"
  EGRESS="FAIL"
  case "$RESP_BODY" in
    *"Could not resolve host"*|*"Name or service not known"*)
      add_finding "DNS resolution of the OneUptime host fails from the agent container. Check ONEUPTIME_URL and the machine's DNS/egress." ;;
    *"certificate"*|*"SSL"*|*"TLS"*|*"self-signed"*|*"self signed"*)
      add_finding "TLS verification to $BASE_URL fails (cert/CA). The collector image's trust store must accept the cert." ;;
    *"refused"*|*"timed out"*|*"Connection timed out"*|*"Failed to connect"*)
      add_finding "Connection to $BASE_URL is refused/times out — firewall/proxy is blocking egress from this machine." ;;
    *)
      add_finding "Egress to $BASE_URL failed from the agent container. Verify ONEUPTIME_URL and that this machine can reach it." ;;
  esac
}

token_invalid_finding() {
  add_finding "DEFINITIVE: OneUptime does not accept this ingestion key (unknown, revoked, disabled, expired, or a browser key). Every export is refused (401/422) and dropped, and the collector only logs 'Exporting failed', which is why the agent looks healthy while nothing ingests. FIX: create or copy a live server Telemetry Ingestion Key in OneUptime, update ONEUPTIME_INGESTION_KEY in $ENV_FILE, then: cd $DIR && docker compose up -d"
}

# Fallback token oracle for servers without /otlp/v1/validate, which answer
# a bad token here with 400 and one of the two bodies below. It also runs when
# /otlp/v1/validate gave an unexpected status, and a current server refuses a
# key with 401 or 422 and different wording, so those codes count as a refusal
# rather than falling through to "accepted".
fluentd_token_probe() {
  agent_netns_req POST "$BASE_URL/fluentd/v1/logs" "$TOKEN"
  case "$RESP_BODY" in
    *"Invalid service token"*)
      fail "OneUptime REJECTED this token: \"Invalid service token\" (HTTP $RESP_CODE)."
      TOKEN_VERDICT="INVALID"; token_invalid_finding ;;
    *"Missing header"*|*"Missing ingestion token"*)
      fail "Server says the token header is missing (HTTP $RESP_CODE) — a proxy may be stripping it."
      TOKEN_VERDICT="INVALID"
      add_finding "The x-oneuptime-token header isn't arriving at OneUptime — check any egress proxy that might strip headers." ;;
    *)
      if [ "$RESP_CODE" = "401" ] || [ "$RESP_CODE" = "422" ]; then
        fail "OneUptime REFUSED this token (/fluentd/v1/logs → HTTP $RESP_CODE)."
        TOKEN_VERDICT="INVALID"; token_invalid_finding
      elif [ "$RESP_CODE" = "404" ]; then
        warn "/fluentd/v1/logs returned 404 — token check inconclusive."
        TOKEN_VERDICT="INCONCLUSIVE"
      elif is_conn_fail; then
        warn "No HTTP answer from /fluentd/v1/logs (curl exit ${RESP_EXIT:-?}) — token check inconclusive."
        TOKEN_VERDICT="INCONCLUSIVE"
      else
        pass "Token ACCEPTED by OneUptime (auth passed; /fluentd returned HTTP $RESP_CODE)."
        TOKEN_VERDICT="VALID"
      fi ;;
  esac
}

if [ "$SKIP_EGRESS" = 1 ]; then
  warn "Egress test skipped (--skip-egress)."; EGRESS="SKIPPED"
elif [ -z "$BASE_URL" ]; then
  warn "ONEUPTIME_URL is not set; cannot run the egress/token probe."; EGRESS="SKIPPED"
  add_finding "Set ONEUPTIME_URL in $ENV_FILE (e.g. https://oneuptime.com) and restart the agent."
elif ! [[ "$TOKEN" =~ ^[A-Za-z0-9-]+$ ]]; then
  warn "Token unusable/missing; cannot run the authenticated probe (fix Section 4 first)."; EGRESS="SKIPPED"
else
  agent_netns_req GET "$BASE_URL/otlp/v1/validate" "$TOKEN"
  if [ "$RESP_CODE" = "200" ]; then
    EGRESS="OK"
    case "$RESP_BODY" in
      *'"keyType":"Browser"'*)
        fail "Reached OneUptime, but the token is a BROWSER ingestion key: it validates, yet ingest refuses it from a collector (422)."
        TOKEN_VERDICT="INVALID"; token_invalid_finding ;;
      *)
        pass "Reached OneUptime and the ingestion token is VALID (/otlp/v1/validate → 200)."
        TOKEN_VERDICT="VALID" ;;
    esac
  elif [ "$RESP_CODE" = "401" ] || [ "$RESP_CODE" = "403" ]; then
    fail "Reached OneUptime, but it REJECTED the token (/otlp/v1/validate → $RESP_CODE)."
    EGRESS="OK"; TOKEN_VERDICT="INVALID"; token_invalid_finding
  elif [ "$RESP_CODE" = "404" ]; then
    info "Validation endpoint not on this server version (404) — falling back to legacy probes."
    agent_netns_req POST "$BASE_URL/otlp/v1/metrics" "$TOKEN"
    if is_conn_fail; then
      egress_fail_finding "$BASE_URL/otlp/v1/metrics"
    elif [ "$RESP_CODE" = "401" ] || [ "$RESP_CODE" = "422" ]; then
      fail "Reached OneUptime, but /otlp/v1/metrics REFUSED the token (HTTP $RESP_CODE)."
      EGRESS="OK"; TOKEN_VERDICT="INVALID"; token_invalid_finding
    else
      pass "Reachable: $BASE_URL/otlp/v1/metrics returned HTTP $RESP_CODE."; EGRESS="OK"
      fluentd_token_probe
    fi
  elif is_conn_fail; then
    egress_fail_finding "$BASE_URL/otlp/v1/validate"
  else
    warn "Unexpected HTTP $RESP_CODE from /otlp/v1/validate; trying the legacy token probe."
    EGRESS="OK"; fluentd_token_probe
  fi
fi

# ----------------------------------------------------------------------------
section "7. Recent collector errors"
# ----------------------------------------------------------------------------
if [ "$AGENT_RUNNING" = 1 ] || [ -n "$STATE" ]; then
  LOGERR=$(docker logs --tail 500 "$AGENT_CONTAINER" 2>&1 \
    | grep -iE 'error|failed|denied|refused|x509|tls|deadline|429|throttl' | tail -50)
  if [ -n "$LOGERR" ]; then
    warn "Recent error-ish log lines from the collector (last 50):"
    printf '%s\n' "$LOGERR" | while read -r l; do detail "$(printf '%s' "$l" | head -c 160)"; done
  else
    pass "No export errors in recent collector logs."
    detail "(A refused ingestion key would show here as 'Exporting failed … HTTP Status Code 401/422'.)"
  fi
fi

# ============================================================================
section "8. VERDICT"
# ============================================================================
if [ "$AGENT_RUNNING" != 1 ]; then
  printf "%s%sROOT CAUSE: the agent container isn't running.%s\n" "$C_BOLD" "$C_RED" "$C_OFF"
  printf "Fix the container (see Section 1) — until it runs, nothing is scraped or shipped.\n"
elif [ "$TOKEN_VERDICT" = "INVALID" ]; then
  printf "%s%sROOT CAUSE: the ingestion token is rejected by OneUptime.%s\n" "$C_BOLD" "$C_RED" "$C_OFF"
  printf "This is the classic trap: /otlp refuses every batch (401/422) and the collector\n"
  printf "drops it, yet the agent looks healthy while the cluster stays Disconnected.\n"
elif [ "$EGRESS" = "FAIL" ]; then
  printf "%s%sROOT CAUSE: the agent can't deliver telemetry to OneUptime (network/URL/TLS).%s\n" "$C_BOLD" "$C_RED" "$C_OFF"
elif [ "$EXPORTER_OK" != 1 ]; then
  printf "%s%sROOT CAUSE: the collector has no pve metrics to ship (exporter scrape failing).%s\n" "$C_BOLD" "$C_RED" "$C_OFF"
  printf "Fix the exporter (see Section 2) — usually the PVE API token or PVE_EXPORTER_URL.\n"
elif [ "$CLUSTER_NAME_OK" != 1 ]; then
  printf "%s%sROOT CAUSE: PROXMOX_CLUSTER_NAME is missing — no cluster can register.%s\n" "$C_BOLD" "$C_RED" "$C_OFF"
elif [ "$TOKEN_HAS_WS" = 1 ]; then
  printf "%s%sROOT CAUSE: the ingestion key has stray whitespace.%s\n" "$C_BOLD" "$C_RED" "$C_OFF"
  printf "The collector sends the key with that whitespace, so OneUptime can't match it and\n"
  printf "refuses every export. Fix %s and restart.\n" "$ENV_FILE"
elif [ "$TOKEN_SHAPE_OK" != 1 ]; then
  printf "%s%sROOT CAUSE: the ingestion key is empty/malformed.%s\n" "$C_BOLD" "$C_RED" "$C_OFF"
elif [ "$TOKEN_VERDICT" = "VALID" ]; then
  printf "%s%sThe agent looks healthy and OneUptime accepts the token.%s\n" "$C_BOLD" "$C_GRN" "$C_OFF"
  printf "If the dashboard still says Disconnected:\n"
  printf "  1. Give it ~2-5 min — status flips to Connected on the next telemetry batch,\n"
  printf "     and the disconnect cron runs on a 5-minute cycle.\n"
  printf "  2. Look for a %sNEW%s cluster entry named '%s' — if you changed the cluster name,\n" "$C_BOLD" "$C_OFF" "${CLUSTER_NAME:-?}"
  printf "     the OLD entry stays Disconnected (that's expected; it's stale).\n"
else
  printf "%sInconclusive from this machine.%s Next steps:\n" "$C_BOLD" "$C_OFF"
  printf "  • On the OneUptime server, search ingest logs for: \"Invalid service token\".\n"
  printf "  • Confirm the key under Project Settings → Telemetry Ingestion Keys still exists.\n"
  if [ -n "$BASE_URL" ]; then
    printf "  • Run the definitive token check by hand (200 = valid, 401 = bad/revoked key):\n"
    printf "      %sdocker run --rm --network container:%s %s \\\\\n        -i -H \"x-oneuptime-token: <key>\" %s/otlp/v1/validate%s\n" \
      "$C_DIM" "$AGENT_CONTAINER" "$CURL_IMAGE" "$BASE_URL" "$C_OFF"
  fi
fi

if [ ${#FINDINGS[@]} -gt 0 ]; then
  printf "\n%sFindings:%s\n" "$C_BOLD" "$C_OFF"
  i=1
  for f in "${FINDINGS[@]}"; do printf "  %d. %s\n" "$i" "$f"; i=$((i+1)); done
fi

printf "\n%s%d failed check(s), %d warning(s).%s\n" "$C_DIM" "$FAIL_COUNT" "$WARN_COUNT" "$C_OFF"
[ "$FAIL_COUNT" -gt 0 ] && exit 1
exit 0
